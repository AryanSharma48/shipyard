use crate::adapter::RuntimeAdapter;
use crate::builder::docker::{BuildFailure, ContainerRunner, MockContainerRunner};
use crate::error::ApiError;
use crate::models::{Build, BuildStatus, BuildTarget, Deployment};
use crate::queue::{BuildJob, JobQueue};
use crate::r2::{DEFAULT_R2_KEEP_DEPLOYS, R2Client, R2Config};
use crate::store::ProjectStore;
use std::sync::Arc;

pub struct BuildWorker {
    pub store: Arc<dyn ProjectStore>,
    pub queue: Arc<dyn JobQueue>,
    pub adapter: Option<Arc<dyn RuntimeAdapter>>,
    pub runner: Arc<dyn ContainerRunner>,
    pub r2: Option<R2Client>,
}

impl BuildWorker {
    pub fn new(store: Arc<dyn ProjectStore>, queue: Arc<dyn JobQueue>) -> Self {
        Self {
            store,
            queue,
            adapter: None,
            runner: Arc::new(MockContainerRunner::new()),
            r2: R2Config::from_env().map(R2Client::new),
        }
    }

    pub fn with_adapter(
        store: Arc<dyn ProjectStore>,
        queue: Arc<dyn JobQueue>,
        adapter: Arc<dyn RuntimeAdapter>,
    ) -> Self {
        Self {
            store,
            queue,
            adapter: Some(adapter),
            runner: Arc::new(MockContainerRunner::new()),
            r2: R2Config::from_env().map(R2Client::new),
        }
    }

    pub fn with_runner(
        store: Arc<dyn ProjectStore>,
        queue: Arc<dyn JobQueue>,
        adapter: Option<Arc<dyn RuntimeAdapter>>,
        runner: Arc<dyn ContainerRunner>,
    ) -> Self {
        Self {
            store,
            queue,
            adapter,
            runner,
            r2: R2Config::from_env().map(R2Client::new),
        }
    }

    pub fn with_r2(mut self, r2: Option<R2Client>) -> Self {
        self.r2 = r2;
        self
    }

    /// Pulls and processes a single build job from the queue.
    /// If an adapter is configured, automatically triggers a deployment when a backend build succeeds.
    /// Returns Ok(Some(build)) if a job was processed, Ok(None) if queue was empty.
    pub async fn process_one_job(&self) -> Result<Option<Build>, ApiError> {
        self.process_one_job_with_deployment()
            .await
            .map(|opt| opt.map(|(build, _)| build))
    }

    /// Pulls and processes a single build job from the queue, returning the build and any triggered deployment.
    pub async fn process_one_job_with_deployment(
        &self,
    ) -> Result<Option<(Build, Option<Deployment>)>, ApiError> {
        let job = match self.queue.dequeue().await? {
            Some(j) => j,
            None => return Ok(None),
        };

        let result = self.execute_build(&job).await;
        let outcome = match result {
            Ok(build) => {
                // Static frontend builds upload directly to R2 and do not launch ECS Fargate tasks.
                let deployment = if job.target == BuildTarget::Backend
                    && build.build_target == BuildTarget::Backend
                    && let Some(adapter) = &self.adapter
                {
                    match crate::orchestrator::execute_deployment(
                        &self.store,
                        adapter,
                        job.project_id,
                        &job.commit_sha,
                        None,
                        Some(build.id),
                        None,
                    )
                    .await
                    {
                        Ok(dep) => Some(dep),
                        Err(err) => {
                            eprintln!("Automated deployment skipped or failed: {err}");
                            None
                        }
                    }
                } else {
                    None
                };

                Some((build, deployment))
            }
            Err(BuildFailure { reason, logs }) => {
                let reason_text = reason.to_string();
                let persisted_logs = if logs.is_empty() {
                    vec![format!("Build failed: {reason_text}")]
                } else {
                    logs
                };
                let _ = self
                    .store
                    .save_build_logs(job.build_id, &persisted_logs)
                    .await;
                let failed_build = self
                    .store
                    .update_build_status(job.build_id, BuildStatus::Failed, None, Some(reason_text))
                    .await?;
                Some((failed_build, None))
            }
        };

        // Acknowledge SQS message only after durable state persistence.
        self.queue.ack(&job).await?;

        Ok(outcome)
    }

    async fn execute_build(&self, job: &BuildJob) -> Result<Build, BuildFailure> {
        // Transition: Queued -> Building
        self.store
            .update_build_status(job.build_id, BuildStatus::Building, None, None)
            .await
            .map_err(|reason| BuildFailure {
                logs: vec![format!("Build failed: {reason}")],
                reason,
            })?;

        // Fallback to the project's configured root_dir / build output and re-verify target matrix
        let mut effective_job = job.clone();
        if let Ok(Some(project)) = self.store.get_project(effective_job.project_id).await {
            if !project.project_mode.allows_target(effective_job.target) {
                let err = ApiError::BadRequest(format!(
                    "Refusing queued job: build target '{}' is not allowed for project mode '{}'",
                    effective_job.target.as_str(),
                    project.project_mode.as_str()
                ));
                return Err(BuildFailure {
                    logs: vec![format!("[shipyard] {err}")],
                    reason: err,
                });
            }
            if effective_job.root_dir.is_none() {
                effective_job.root_dir = match effective_job.target {
                    BuildTarget::Frontend => {
                        project.effective_frontend_root_dir().map(str::to_string)
                    }
                    BuildTarget::Backend => {
                        project.effective_backend_root_dir().map(str::to_string)
                    }
                };
            }
            if effective_job.target == BuildTarget::Frontend
                && effective_job.build_output_dir.is_none()
            {
                effective_job.build_output_dir = project.frontend_build_output.clone();
            }
        }

        // Build container image or static R2 bundle via ContainerRunner
        let result = self.runner.build_job(&effective_job).await?;

        self.store
            .save_build_logs(job.build_id, &result.logs)
            .await
            .map_err(|reason| BuildFailure {
                logs: result.logs.clone(),
                reason,
            })?;

        if let Some(prefix) = &result.artifact_prefix {
            self.store
                .set_build_artifact_prefix(job.build_id, prefix.clone())
                .await
                .map_err(|reason| BuildFailure {
                    logs: result.logs.clone(),
                    reason,
                })?;

            if let Some(r2) = &self.r2
                && let Err(err) = r2
                    .prune_old_deploys(job.project_id, &[prefix.as_str()], DEFAULT_R2_KEEP_DEPLOYS)
                    .await
            {
                eprintln!(
                    "Warning: failed to prune stale R2 deploys for project {}: {err}",
                    job.project_id
                );
            }
        }

        let image_digest = if result.image_digest.trim().is_empty() {
            None
        } else {
            Some(result.image_digest)
        };

        // Transition: Building -> Succeeded
        let finished = self
            .store
            .update_build_status(job.build_id, BuildStatus::Succeeded, image_digest, None)
            .await
            .map_err(|reason| BuildFailure {
                logs: result.logs,
                reason,
            })?;

        Ok(finished)
    }
}
