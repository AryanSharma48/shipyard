use crate::adapter::RuntimeAdapter;
use crate::builder::docker::{BuildFailure, ContainerRunner, MockContainerRunner};
use crate::cloudflare::{CloudflareKvClient, CloudflareKvConfig};
use crate::error::ApiError;
use crate::github_app::GitHubAppClient;
use crate::models::{Build, BuildStatus, BuildTarget, Deployment, ProjectMode};
use crate::orchestrator::{DeployOptions, execute_deployment_with_options};
use crate::queue::{BuildJob, JobQueue};
use crate::r2::{DEFAULT_R2_KEEP_DEPLOYS, R2Client, R2Config};
use crate::store::ProjectStore;
use std::sync::Arc;
use uuid::Uuid;

pub struct BuildWorker {
    pub store: Arc<dyn ProjectStore>,
    pub queue: Arc<dyn JobQueue>,
    pub adapter: Option<Arc<dyn RuntimeAdapter>>,
    pub runner: Arc<dyn ContainerRunner>,
    pub r2: Option<R2Client>,
    pub cf_kv: Option<CloudflareKvClient>,
    pub github_api_base: Option<String>,
    pub github_app: Option<Arc<GitHubAppClient>>,
}

impl BuildWorker {
    pub fn new(store: Arc<dyn ProjectStore>, queue: Arc<dyn JobQueue>) -> Self {
        Self {
            store,
            queue,
            adapter: None,
            runner: Arc::new(MockContainerRunner::new()),
            r2: R2Config::from_env().map(R2Client::new),
            cf_kv: CloudflareKvConfig::from_env().map(CloudflareKvClient::new),
            github_api_base: None,
            github_app: None,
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
            cf_kv: CloudflareKvConfig::from_env().map(CloudflareKvClient::new),
            github_api_base: None,
            github_app: None,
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
            cf_kv: CloudflareKvConfig::from_env().map(CloudflareKvClient::new),
            github_api_base: None,
            github_app: None,
        }
    }

    pub fn with_r2(mut self, r2: Option<R2Client>) -> Self {
        self.r2 = r2;
        self
    }

    pub fn with_cf_kv(mut self, cf_kv: Option<CloudflareKvClient>) -> Self {
        self.cf_kv = cf_kv;
        self
    }

    pub fn with_github_config(mut self, github_api_base: impl Into<String>) -> Self {
        let base = github_api_base
            .into()
            .trim()
            .trim_end_matches('/')
            .to_string();
        self.github_api_base = (!base.is_empty()).then_some(base);
        self
    }

    pub fn with_github_app(mut self, github_app: Option<Arc<GitHubAppClient>>) -> Self {
        self.github_app = github_app;
        self
    }

    /// Pulls and processes a single build job from the queue.
    /// If an adapter is configured, automatically triggers a deployment when a build succeeds.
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
                    self.maybe_deploy_after_build(&job, &build, adapter).await
                } else {
                    None
                };

                if let Some(prefix) = build.artifact_prefix.as_deref() {
                    self.prune_stale_r2(job.project_id, prefix).await;
                }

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

    async fn maybe_deploy_after_build(
        &self,
        job: &BuildJob,
        build: &Build,
        adapter: &Arc<dyn RuntimeAdapter>,
    ) -> Option<Deployment> {
        let project = match self.store.get_project(job.project_id).await {
            Ok(Some(p)) => p,
            Ok(None) => return None,
            Err(err) => {
                eprintln!("Automated deployment skipped: failed to load project: {err}");
                return None;
            }
        };

        let mut deploy_opts = match (project.project_mode, build.build_target) {
            (ProjectMode::Static, BuildTarget::Frontend) => DeployOptions {
                build_id: Some(build.id),
                frontend_deploy_prefix: build.artifact_prefix.clone(),
                skip_backend_deploy: true,
                cf_kv: self.cf_kv.as_ref(),
                ..Default::default()
            },
            (ProjectMode::Backend, BuildTarget::Backend) => DeployOptions {
                build_id: Some(build.id),
                cf_kv: self.cf_kv.as_ref(),
                ..Default::default()
            },
            (ProjectMode::Fullstack, target) => {
                let backend_repo = crate::store::normalize_repo_full_name(&project.repo_url);
                let has_separate_frontend_repo = project
                    .frontend_repo_url
                    .as_deref()
                    .map(crate::store::normalize_repo_full_name)
                    .is_some_and(|f| f != backend_repo);
                let expects_sibling = build.delivery_id.is_some() && !has_separate_frontend_repo;

                let sibling_target = match target {
                    BuildTarget::Frontend => BuildTarget::Backend,
                    BuildTarget::Backend => BuildTarget::Frontend,
                };
                let sibling = if let Some(delivery_id) = build.delivery_id.as_deref() {
                    match self
                        .store
                        .find_build_by_delivery_target(job.project_id, delivery_id, sibling_target)
                        .await
                    {
                        Ok(sib) => sib,
                        Err(err) => {
                            eprintln!(
                                "Automated deployment skipped: sibling build lookup failed: {err}"
                            );
                            return None;
                        }
                    }
                } else {
                    None
                };

                match (target, sibling) {
                    // Coordinated monorepo push: wait until both builds succeed before touching live traffic.
                    (BuildTarget::Frontend, Some(backend)) => {
                        if backend.status != BuildStatus::Succeeded {
                            return None;
                        }
                        let Some(prefix) = build.artifact_prefix.clone() else {
                            eprintln!(
                                "Automated deployment skipped: frontend build '{}' has no artifact_prefix",
                                build.id
                            );
                            return None;
                        };
                        DeployOptions {
                            build_id: Some(backend.id),
                            frontend_deploy_prefix: Some(prefix),
                            skip_backend_deploy: false,
                            cf_kv: self.cf_kv.as_ref(),
                            ..Default::default()
                        }
                    }
                    (BuildTarget::Backend, Some(frontend)) => {
                        if frontend.status != BuildStatus::Succeeded {
                            return None;
                        }
                        let Some(prefix) = frontend.artifact_prefix.clone() else {
                            eprintln!(
                                "Automated deployment skipped: sibling frontend build '{}' has no artifact_prefix",
                                frontend.id
                            );
                            return None;
                        };
                        DeployOptions {
                            build_id: Some(build.id),
                            frontend_deploy_prefix: Some(prefix),
                            skip_backend_deploy: false,
                            cf_kv: self.cf_kv.as_ref(),
                            ..Default::default()
                        }
                    }
                    // Monorepo push whose sibling build is missing or cancelled must wait rather than flip half-deployed.
                    (_, None) if expects_sibling => return None,
                    // Separate-repo frontend-only push (or manual frontend build): reuse live backend without restarting Fargate.
                    (BuildTarget::Frontend, None) => {
                        let Some(prefix) = build.artifact_prefix.clone() else {
                            eprintln!(
                                "Automated deployment skipped: frontend build '{}' has no artifact_prefix",
                                build.id
                            );
                            return None;
                        };
                        DeployOptions {
                            frontend_deploy_prefix: Some(prefix),
                            skip_backend_deploy: true,
                            cf_kv: self.cf_kv.as_ref(),
                            ..Default::default()
                        }
                    }
                    // Separate-repo backend-only push (or manual backend build): preserve live frontend prefix.
                    (BuildTarget::Backend, None) => DeployOptions {
                        build_id: Some(build.id),
                        skip_backend_deploy: false,
                        cf_kv: self.cf_kv.as_ref(),
                        ..Default::default()
                    },
                }
            }
            _ => return None,
        };

        deploy_opts.github_api_base = self.github_api_base.as_deref();
        deploy_opts.github_app = self.github_app.as_deref();

        match execute_deployment_with_options(
            &self.store,
            adapter,
            job.project_id,
            &job.commit_sha,
            deploy_opts,
        )
        .await
        {
            Ok(dep) => Some(dep),
            Err(err) => {
                eprintln!("Automated deployment skipped or failed: {err}");
                None
            }
        }
    }

    /// Prunes stale R2 folders while protecting the newly uploaded prefix, the live KV
    /// `active_deploy`, and the current healthy deployment's frontend prefix.
    async fn prune_stale_r2(&self, project_id: Uuid, newest_prefix: &str) {
        let Some(r2) = &self.r2 else {
            return;
        };

        let mut protected = vec![newest_prefix.to_string()];

        if let Ok(Some(project)) = self.store.get_project(project_id).await
            && let (Some(kv), Some(subdomain)) = (&self.cf_kv, project.effective_subdomain())
        {
            match kv.get_route(&subdomain).await {
                Ok(Some(route)) => {
                    if let Some(live) = route.active_deploy
                        && !live.trim().is_empty()
                    {
                        protected.push(live);
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    // Fail-safe: never prune if we cannot verify which R2 folder KV is serving.
                    eprintln!(
                        "Warning: skipping R2 prune for project {project_id}; could not read live KV route: {err}"
                    );
                    return;
                }
            }
        }

        if let Ok(Some(healthy)) = self
            .store
            .find_healthy_deployment(project_id, "production")
            .await
            && let Some(live_prefix) = healthy.frontend_deploy_prefix
            && !live_prefix.trim().is_empty()
        {
            protected.push(live_prefix);
        }

        let keep_refs: Vec<&str> = protected.iter().map(String::as_str).collect();
        if let Err(err) = r2
            .prune_old_deploys(project_id, &keep_refs, DEFAULT_R2_KEEP_DEPLOYS)
            .await
        {
            eprintln!("Warning: failed to prune stale R2 deploys for project {project_id}: {err}");
        }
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
