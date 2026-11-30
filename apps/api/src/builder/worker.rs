use crate::adapter::RuntimeAdapter;
use crate::builder::docker::{BuildFailure, ContainerRunner, MockContainerRunner};
use crate::error::ApiError;
use crate::models::{Build, BuildStatus, Deployment};
use crate::queue::{BuildJob, JobQueue};
use crate::store::ProjectStore;
use std::sync::Arc;

pub struct BuildWorker {
    pub store: Arc<dyn ProjectStore>,
    pub queue: Arc<dyn JobQueue>,
    pub adapter: Option<Arc<dyn RuntimeAdapter>>,
    pub runner: Arc<dyn ContainerRunner>,
}

impl BuildWorker {
    pub fn new(store: Arc<dyn ProjectStore>, queue: Arc<dyn JobQueue>) -> Self {
        Self {
            store,
            queue,
            adapter: None,
            runner: Arc::new(MockContainerRunner::new()),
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
        }
    }

    /// Pulls and processes a single build job from the queue.
    /// If an adapter is configured, automatically triggers a deployment when build succeeds.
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
                let deployment = if let Some(adapter) = &self.adapter {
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

        // Fallback to the project's configured root_dir if the queued job omitted it
        let mut effective_job = job.clone();
        if effective_job.root_dir.is_none()
            && let Ok(Some(project)) = self.store.get_project(effective_job.project_id).await
            && project.root_dir.is_some()
        {
            effective_job.root_dir = project.root_dir;
        }

        // Build container image via ContainerRunner
        let result = self.runner.build_job(&effective_job).await?;

        self.store
            .save_build_logs(job.build_id, &result.logs)
            .await
            .map_err(|reason| BuildFailure {
                logs: result.logs.clone(),
                reason,
            })?;

        // Transition: Building -> Succeeded with real container image digest
        let finished = self
            .store
            .update_build_status(
                job.build_id,
                BuildStatus::Succeeded,
                Some(result.image_digest),
                None,
            )
            .await
            .map_err(|reason| BuildFailure {
                logs: result.logs,
                reason,
            })?;

        Ok(finished)
    }
}
