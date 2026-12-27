pub mod postgres;

use crate::adapter::ecs::slugify_project_name;
use crate::auth::AuthUser;
use crate::error::ApiError;
use crate::models::{
    AccessRequest, AccessRequestStatus, Build, BuildLog, BuildStatus, ComputeUsageEvent,
    Deployment, DeploymentStatus, EdgeTelemetryRollup, MAX_BUILD_LOG_BYTES, MonthlyComputeTotals,
    Project, ProjectEnvVar, ProjectUpdate, UserLimit, format_bounded_logs,
};
use chrono::{DateTime, Utc};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::RwLock;
use uuid::Uuid;

pub use postgres::PgProjectStore;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
type EnvVarScopeMap = HashMap<(Uuid, String), BTreeMap<String, ProjectEnvVar>>;
type EdgeTelemetryMap = HashMap<(Uuid, DateTime<Utc>), EdgeTelemetryRollup>;

/// Canonical `owner/repo` key: strips scheme/host, `git@`, `.git`, and trailing slashes.
pub fn normalize_repo_full_name(raw: &str) -> String {
    let mut s = raw.trim().trim_end_matches('/');
    if let Some((_, rest)) = s.split_once("://") {
        s = rest.split_once('/').map(|(_, path)| path).unwrap_or("");
    } else if let Some(path) = s.strip_prefix("git@").and_then(|r| r.split_once(':')) {
        s = path.1;
    }
    let s = s.trim_end_matches('/');
    let s = s.strip_suffix(".git").unwrap_or(s);
    s.to_ascii_lowercase()
}

pub trait ProjectStore: Send + Sync {
    fn create_project(&self, project: Project) -> BoxFuture<'_, Result<Project, ApiError>>;
    fn get_project(&self, id: Uuid) -> BoxFuture<'_, Result<Option<Project>, ApiError>>;
    fn get_project_by_slug(&self, slug: &str) -> BoxFuture<'_, Result<Option<Project>, ApiError>>;
    fn list_projects(&self) -> BoxFuture<'_, Result<Vec<Project>, ApiError>>;
    fn list_projects_by_owner(
        &self,
        owner_github_id: i64,
    ) -> BoxFuture<'_, Result<Vec<Project>, ApiError>>;
    fn slug_exists(
        &self,
        slug: &str,
        exclude_id: Option<Uuid>,
    ) -> BoxFuture<'_, Result<bool, ApiError>>;
    fn subdomain_exists(
        &self,
        subdomain: &str,
        exclude_id: Option<Uuid>,
    ) -> BoxFuture<'_, Result<bool, ApiError>>;
    /// Returns true if `identifier` matches any project's slug OR custom subdomain.
    fn public_name_exists(
        &self,
        identifier: &str,
        exclude_id: Option<Uuid>,
    ) -> BoxFuture<'_, Result<bool, ApiError>>;
    fn find_project_by_repo(
        &self,
        repo_identifier: &str,
    ) -> BoxFuture<'_, Result<Option<Project>, ApiError>>;
    fn update_project(
        &self,
        id: Uuid,
        patch: ProjectUpdate,
    ) -> BoxFuture<'_, Result<Project, ApiError>>;
    fn set_project_github_installation(
        &self,
        id: Uuid,
        installation_id: Option<i64>,
    ) -> BoxFuture<'_, Result<(), ApiError>>;
    fn clear_github_installation(
        &self,
        installation_id: i64,
    ) -> BoxFuture<'_, Result<u64, ApiError>>;
    fn delete_project(&self, id: Uuid) -> BoxFuture<'_, Result<bool, ApiError>>;
    fn upsert_user(&self, user: &AuthUser) -> BoxFuture<'_, Result<(), ApiError>>;

    fn create_deployment(
        &self,
        deployment: Deployment,
    ) -> BoxFuture<'_, Result<Deployment, ApiError>>;
    fn get_deployment(&self, id: Uuid) -> BoxFuture<'_, Result<Option<Deployment>, ApiError>>;
    fn list_deployments_by_project(
        &self,
        project_id: Uuid,
        limit: i64,
    ) -> BoxFuture<'_, Result<Vec<Deployment>, ApiError>>;
    fn find_healthy_deployment(
        &self,
        project_id: Uuid,
        environment: &str,
    ) -> BoxFuture<'_, Result<Option<Deployment>, ApiError>>;
    fn update_deployment_status(
        &self,
        id: Uuid,
        status: DeploymentStatus,
        failure_reason: Option<String>,
    ) -> BoxFuture<'_, Result<Deployment, ApiError>>;
    fn set_deployment_target_url(
        &self,
        id: Uuid,
        target_url: String,
    ) -> BoxFuture<'_, Result<Deployment, ApiError>>;
    fn fail_stale_active_deployments(&self, reason: &str) -> BoxFuture<'_, Result<u64, ApiError>>;

    fn create_build(&self, build: Build) -> BoxFuture<'_, Result<Build, ApiError>>;
    fn get_build(&self, id: Uuid) -> BoxFuture<'_, Result<Option<Build>, ApiError>>;
    fn list_builds_by_project(
        &self,
        project_id: Uuid,
        limit: i64,
    ) -> BoxFuture<'_, Result<Vec<Build>, ApiError>>;
    fn find_build_for_commit(
        &self,
        project_id: Uuid,
        commit_sha: &str,
    ) -> BoxFuture<'_, Result<Option<Build>, ApiError>>;
    fn find_build_by_delivery_target(
        &self,
        project_id: Uuid,
        delivery_id: &str,
        target: crate::models::BuildTarget,
    ) -> BoxFuture<'_, Result<Option<Build>, ApiError>>;
    fn update_build_status(
        &self,
        id: Uuid,
        status: BuildStatus,
        image_digest: Option<String>,
        failure_reason: Option<String>,
    ) -> BoxFuture<'_, Result<Build, ApiError>>;
    fn set_build_artifact_prefix(
        &self,
        id: Uuid,
        artifact_prefix: String,
    ) -> BoxFuture<'_, Result<Build, ApiError>>;
    fn save_build_logs(
        &self,
        build_id: Uuid,
        lines: &[String],
    ) -> BoxFuture<'_, Result<BuildLog, ApiError>>;
    fn get_build_logs(&self, build_id: Uuid) -> BoxFuture<'_, Result<Option<BuildLog>, ApiError>>;
    fn set_build_log_stream(
        &self,
        build_id: Uuid,
        log_group: String,
        log_stream: String,
    ) -> BoxFuture<'_, Result<(), ApiError>>;
    fn get_build_log_stream(
        &self,
        build_id: Uuid,
    ) -> BoxFuture<'_, Result<Option<(String, String)>, ApiError>>;

    /// Atomically claim a webhook delivery. Returns `false` when it was already claimed.
    fn claim_delivery(&self, delivery_id: &str) -> BoxFuture<'_, Result<bool, ApiError>>;
    fn release_delivery(&self, delivery_id: &str) -> BoxFuture<'_, Result<(), ApiError>>;

    fn upsert_env_vars(
        &self,
        project_id: Uuid,
        environment: &str,
        vars: &BTreeMap<String, String>,
    ) -> BoxFuture<'_, Result<Vec<ProjectEnvVar>, ApiError>>;
    fn list_env_vars(
        &self,
        project_id: Uuid,
        environment: &str,
    ) -> BoxFuture<'_, Result<Vec<ProjectEnvVar>, ApiError>>;
    fn delete_env_var(
        &self,
        project_id: Uuid,
        environment: &str,
        key: &str,
    ) -> BoxFuture<'_, Result<bool, ApiError>>;

    fn upsert_access_request(
        &self,
        user: &AuthUser,
        note: Option<String>,
    ) -> BoxFuture<'_, Result<AccessRequest, ApiError>>;
    fn get_access_request(
        &self,
        github_id: i64,
    ) -> BoxFuture<'_, Result<Option<AccessRequest>, ApiError>>;
    fn list_access_requests(&self) -> BoxFuture<'_, Result<Vec<AccessRequest>, ApiError>>;
    fn update_access_request_status(
        &self,
        github_id: i64,
        status: AccessRequestStatus,
    ) -> BoxFuture<'_, Result<Option<AccessRequest>, ApiError>>;

    fn record_compute_start(
        &self,
        user_github_id: Option<i64>,
        project_id: Uuid,
        environment: &str,
        deployment_id: Option<Uuid>,
        reason: &str,
    ) -> BoxFuture<'_, Result<ComputeUsageEvent, ApiError>>;
    fn record_compute_stop(
        &self,
        project_id: Uuid,
        environment: &str,
        reason: &str,
    ) -> BoxFuture<'_, Result<u64, ApiError>>;
    fn get_user_monthly_compute_usage(
        &self,
        user_github_id: i64,
        month_start: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> BoxFuture<'_, Result<MonthlyComputeTotals, ApiError>>;
    fn get_user_limit(
        &self,
        user_github_id: i64,
    ) -> BoxFuture<'_, Result<Option<UserLimit>, ApiError>>;
    fn set_user_limit(
        &self,
        user_github_id: i64,
        monthly_fargate_seconds_limit: Option<i64>,
    ) -> BoxFuture<'_, Result<UserLimit, ApiError>>;

    fn upsert_edge_telemetry(
        &self,
        rollups: &[EdgeTelemetryRollup],
    ) -> BoxFuture<'_, Result<u64, ApiError>>;
    fn list_edge_telemetry(
        &self,
        project_id: Uuid,
        since: DateTime<Utc>,
    ) -> BoxFuture<'_, Result<Vec<EdgeTelemetryRollup>, ApiError>>;
}

#[derive(Clone, Default)]
pub struct MemoryProjectStore {
    projects: Arc<RwLock<HashMap<Uuid, Project>>>,
    deployments: Arc<RwLock<HashMap<Uuid, Deployment>>>,
    builds: Arc<RwLock<HashMap<Uuid, Build>>>,
    build_logs: Arc<RwLock<HashMap<Uuid, BuildLog>>>,
    build_log_streams: Arc<RwLock<HashMap<Uuid, (String, String)>>>,
    processed_deliveries: Arc<RwLock<HashSet<String>>>,
    env_vars: Arc<RwLock<EnvVarScopeMap>>,
    access_requests: Arc<RwLock<HashMap<i64, AccessRequest>>>,
    compute_usage_events: Arc<RwLock<Vec<ComputeUsageEvent>>>,
    edge_telemetry: Arc<RwLock<EdgeTelemetryMap>>,
    user_limits: Arc<RwLock<HashMap<i64, UserLimit>>>,
}

impl MemoryProjectStore {
    pub fn new() -> Self {
        Self {
            projects: Arc::new(RwLock::new(HashMap::new())),
            deployments: Arc::new(RwLock::new(HashMap::new())),
            builds: Arc::new(RwLock::new(HashMap::new())),
            build_logs: Arc::new(RwLock::new(HashMap::new())),
            build_log_streams: Arc::new(RwLock::new(HashMap::new())),
            processed_deliveries: Arc::new(RwLock::new(HashSet::new())),
            env_vars: Arc::new(RwLock::new(HashMap::new())),
            access_requests: Arc::new(RwLock::new(HashMap::new())),
            compute_usage_events: Arc::new(RwLock::new(Vec::new())),
            edge_telemetry: Arc::new(RwLock::new(HashMap::new())),
            user_limits: Arc::new(RwLock::new(HashMap::new())),
        }
    }
}

impl ProjectStore for MemoryProjectStore {
    fn create_project(&self, project: Project) -> BoxFuture<'_, Result<Project, ApiError>> {
        Box::pin(async move {
            let target = normalize_repo_full_name(&project.repo_url);
            let frontend_target = project
                .frontend_repo_url
                .as_deref()
                .map(normalize_repo_full_name);
            let slug = slugify_project_name(&project.name);
            let mut lock = self.projects.write().await;
            let repo_matches = |p: &Project, key: &str| {
                normalize_repo_full_name(&p.repo_url) == key
                    || p.frontend_repo_url
                        .as_deref()
                        .is_some_and(|f| normalize_repo_full_name(f) == key)
            };
            if lock.values().any(|p| repo_matches(p, &target))
                || frontend_target
                    .as_deref()
                    .is_some_and(|ft| lock.values().any(|p| repo_matches(p, ft)))
            {
                return Err(ApiError::Conflict(
                    "Repository is already connected to a project".to_string(),
                ));
            }
            let name_taken = |p: &Project, key: &str| {
                slugify_project_name(&p.name).eq_ignore_ascii_case(key)
                    || p.subdomain
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(key))
            };
            if lock.values().any(|p| name_taken(p, &slug)) {
                return Err(ApiError::Conflict(format!(
                    "Project identifier '{slug}' is already in use"
                )));
            }
            if let Some(sub) = project.subdomain.as_deref()
                && lock.values().any(|p| name_taken(p, sub))
            {
                return Err(ApiError::Conflict(format!(
                    "Subdomain '{sub}' is already in use"
                )));
            }
            lock.insert(project.id, project.clone());
            Ok(project)
        })
    }

    fn get_project(&self, id: Uuid) -> BoxFuture<'_, Result<Option<Project>, ApiError>> {
        Box::pin(async move {
            let lock = self.projects.read().await;
            Ok(lock.get(&id).cloned())
        })
    }

    fn get_project_by_slug(&self, slug: &str) -> BoxFuture<'_, Result<Option<Project>, ApiError>> {
        let slug = slug.to_ascii_lowercase();
        Box::pin(async move {
            let lock = self.projects.read().await;
            // Deterministic precedence: custom subdomain match wins over derived slug match.
            let by_subdomain = lock.values().find(|p| {
                p.subdomain
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(&slug))
            });
            if let Some(project) = by_subdomain {
                return Ok(Some(project.clone()));
            }
            Ok(lock
                .values()
                .find(|p| slugify_project_name(&p.name) == slug)
                .cloned())
        })
    }

    fn list_projects(&self) -> BoxFuture<'_, Result<Vec<Project>, ApiError>> {
        Box::pin(async move {
            let lock = self.projects.read().await;
            let mut list: Vec<Project> = lock.values().cloned().collect();
            list.sort_by(|a, b| b.created_at.cmp(&a.created_at));
            Ok(list)
        })
    }

    fn list_projects_by_owner(
        &self,
        owner_github_id: i64,
    ) -> BoxFuture<'_, Result<Vec<Project>, ApiError>> {
        Box::pin(async move {
            let lock = self.projects.read().await;
            let mut list: Vec<Project> = lock
                .values()
                .filter(|p| p.owner_github_id == Some(owner_github_id))
                .cloned()
                .collect();
            list.sort_by(|a, b| b.created_at.cmp(&a.created_at));
            Ok(list)
        })
    }

    fn slug_exists(
        &self,
        slug: &str,
        exclude_id: Option<Uuid>,
    ) -> BoxFuture<'_, Result<bool, ApiError>> {
        let slug = slug.to_string();
        Box::pin(async move {
            let lock = self.projects.read().await;
            Ok(lock
                .values()
                .any(|p| Some(p.id) != exclude_id && slugify_project_name(&p.name) == slug))
        })
    }

    fn subdomain_exists(
        &self,
        subdomain: &str,
        exclude_id: Option<Uuid>,
    ) -> BoxFuture<'_, Result<bool, ApiError>> {
        let subdomain = subdomain.to_ascii_lowercase();
        Box::pin(async move {
            let lock = self.projects.read().await;
            Ok(lock.values().any(|p| {
                Some(p.id) != exclude_id
                    && p.subdomain
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(&subdomain))
            }))
        })
    }

    fn public_name_exists(
        &self,
        identifier: &str,
        exclude_id: Option<Uuid>,
    ) -> BoxFuture<'_, Result<bool, ApiError>> {
        let key = identifier.to_ascii_lowercase();
        Box::pin(async move {
            let lock = self.projects.read().await;
            Ok(lock.values().any(|p| {
                Some(p.id) != exclude_id
                    && (slugify_project_name(&p.name).eq_ignore_ascii_case(&key)
                        || p.subdomain
                            .as_deref()
                            .is_some_and(|s| s.eq_ignore_ascii_case(&key)))
            }))
        })
    }

    fn find_project_by_repo(
        &self,
        repo_identifier: &str,
    ) -> BoxFuture<'_, Result<Option<Project>, ApiError>> {
        let target = normalize_repo_full_name(repo_identifier);
        Box::pin(async move {
            let lock = self.projects.read().await;
            Ok(lock
                .values()
                .find(|p| {
                    normalize_repo_full_name(&p.repo_url) == target
                        || p.frontend_repo_url
                            .as_deref()
                            .is_some_and(|f| normalize_repo_full_name(f) == target)
                })
                .cloned())
        })
    }

    fn update_project(
        &self,
        id: Uuid,
        patch: ProjectUpdate,
    ) -> BoxFuture<'_, Result<Project, ApiError>> {
        Box::pin(async move {
            let (updated, renamed) = {
                let mut lock = self.projects.write().await;
                let project = lock.get_mut(&id).ok_or_else(|| {
                    ApiError::NotFound(format!("Project with ID '{id}' not found"))
                })?;

                let old_slug = slugify_project_name(&project.name);
                if let Some(new_name) = patch.name {
                    project.name = new_name;
                }
                if let Some(branch) = patch.default_branch {
                    project.default_branch = branch;
                }
                if let Some(new_root) = patch.root_dir {
                    project.root_dir = new_root;
                }
                if let Some(mode) = patch.project_mode {
                    project.project_mode = mode;
                }
                if let Some(frontend_repo_url) = patch.frontend_repo_url {
                    project.frontend_repo_url = frontend_repo_url;
                }
                if let Some(frontend_root_dir) = patch.frontend_root_dir {
                    project.frontend_root_dir = frontend_root_dir;
                }
                if let Some(frontend_build_output) = patch.frontend_build_output {
                    project.frontend_build_output = frontend_build_output;
                }
                if let Some(backend_root_dir) = patch.backend_root_dir {
                    project.backend_root_dir = backend_root_dir;
                }
                if let Some(strip_api_prefix) = patch.strip_api_prefix {
                    project.strip_api_prefix = strip_api_prefix;
                }
                if let Some(edge_cache_enabled) = patch.edge_cache_enabled {
                    project.edge_cache_enabled = edge_cache_enabled;
                }
                if let Some(subdomain) = patch.subdomain {
                    project.subdomain = subdomain;
                }
                project.updated_at = Utc::now();

                let new_slug = slugify_project_name(&project.name);
                let renamed = (old_slug != new_slug).then_some((old_slug, new_slug));
                (project.clone(), renamed)
            };

            if let Some((old_slug, new_slug)) = renamed {
                let mut deployments = self.deployments.write().await;
                for deployment in deployments.values_mut() {
                    if deployment.project_id != id {
                        continue;
                    }
                    if let Some(url) = deployment.target_url.as_mut() {
                        *url = url
                            .replace(&format!("/apps/{old_slug}/"), &format!("/apps/{new_slug}/"))
                            .replace(
                                &format!("https://{old_slug}."),
                                &format!("https://{new_slug}."),
                            );
                    }
                }
            }

            Ok(updated)
        })
    }

    fn set_project_github_installation(
        &self,
        id: Uuid,
        installation_id: Option<i64>,
    ) -> BoxFuture<'_, Result<(), ApiError>> {
        Box::pin(async move {
            let mut lock = self.projects.write().await;
            if let Some(project) = lock.get_mut(&id) {
                project.github_installation_id = installation_id;
                project.updated_at = Utc::now();
            }
            Ok(())
        })
    }

    fn clear_github_installation(
        &self,
        installation_id: i64,
    ) -> BoxFuture<'_, Result<u64, ApiError>> {
        Box::pin(async move {
            let mut lock = self.projects.write().await;
            let now = Utc::now();
            let mut count = 0u64;
            for project in lock.values_mut() {
                if project.github_installation_id == Some(installation_id) {
                    project.github_installation_id = None;
                    project.updated_at = now;
                    count += 1;
                }
            }
            Ok(count)
        })
    }

    fn delete_project(&self, id: Uuid) -> BoxFuture<'_, Result<bool, ApiError>> {
        Box::pin(async move {
            let removed = {
                let mut lock = self.projects.write().await;
                lock.remove(&id).is_some()
            };
            if removed {
                self.deployments
                    .write()
                    .await
                    .retain(|_, d| d.project_id != id);
                let removed_build_ids: Vec<Uuid> = {
                    let mut builds = self.builds.write().await;
                    let ids: Vec<Uuid> = builds
                        .iter()
                        .filter(|(_, b)| b.project_id == id)
                        .map(|(bid, _)| *bid)
                        .collect();
                    builds.retain(|_, b| b.project_id != id);
                    ids
                };
                if !removed_build_ids.is_empty() {
                    let mut logs = self.build_logs.write().await;
                    for bid in removed_build_ids {
                        logs.remove(&bid);
                    }
                }
                self.env_vars.write().await.retain(|(pid, _), _| *pid != id);
            }
            Ok(removed)
        })
    }

    fn upsert_user(&self, _user: &AuthUser) -> BoxFuture<'_, Result<(), ApiError>> {
        Box::pin(async move { Ok(()) })
    }

    fn create_deployment(
        &self,
        deployment: Deployment,
    ) -> BoxFuture<'_, Result<Deployment, ApiError>> {
        Box::pin(async move {
            if !self
                .projects
                .read()
                .await
                .contains_key(&deployment.project_id)
            {
                return Err(ApiError::NotFound(format!(
                    "Project with ID '{}' not found",
                    deployment.project_id
                )));
            }
            let mut lock = self.deployments.write().await;
            if lock.values().any(|d| {
                d.project_id == deployment.project_id
                    && d.environment == deployment.environment
                    && d.status.is_active()
            }) {
                return Err(ApiError::Conflict(format!(
                    "Project '{}' already has an active deployment in progress in environment '{}'",
                    deployment.project_id, deployment.environment
                )));
            }
            lock.insert(deployment.id, deployment.clone());
            Ok(deployment)
        })
    }

    fn get_deployment(&self, id: Uuid) -> BoxFuture<'_, Result<Option<Deployment>, ApiError>> {
        Box::pin(async move {
            let lock = self.deployments.read().await;
            Ok(lock.get(&id).cloned())
        })
    }

    fn list_deployments_by_project(
        &self,
        project_id: Uuid,
        limit: i64,
    ) -> BoxFuture<'_, Result<Vec<Deployment>, ApiError>> {
        Box::pin(async move {
            let lock = self.deployments.read().await;
            let mut list: Vec<Deployment> = lock
                .values()
                .filter(|d| d.project_id == project_id)
                .cloned()
                .collect();
            list.sort_by(|a, b| b.created_at.cmp(&a.created_at));
            list.truncate(limit.max(0) as usize);
            Ok(list)
        })
    }

    fn find_healthy_deployment(
        &self,
        project_id: Uuid,
        environment: &str,
    ) -> BoxFuture<'_, Result<Option<Deployment>, ApiError>> {
        let environment = environment.to_string();
        Box::pin(async move {
            let lock = self.deployments.read().await;
            Ok(lock
                .values()
                .filter(|d| {
                    d.project_id == project_id
                        && d.environment == environment
                        && d.status == DeploymentStatus::Healthy
                })
                .max_by_key(|d| d.created_at)
                .cloned())
        })
    }

    fn update_deployment_status(
        &self,
        id: Uuid,
        new_status: DeploymentStatus,
        failure_reason: Option<String>,
    ) -> BoxFuture<'_, Result<Deployment, ApiError>> {
        Box::pin(async move {
            let mut lock = self.deployments.write().await;
            let deployment = lock.get_mut(&id).ok_or_else(|| {
                ApiError::NotFound(format!("Deployment with ID '{id}' not found"))
            })?;

            if !deployment.status.can_transition_to(&new_status) {
                return Err(ApiError::Conflict(format!(
                    "Cannot transition deployment '{id}' from '{:?}' to '{:?}'",
                    deployment.status, new_status
                )));
            }

            let now = Utc::now();
            deployment.status = new_status;

            if new_status == DeploymentStatus::Deploying && deployment.started_at.is_none() {
                deployment.started_at = Some(now);
            }

            if matches!(
                new_status,
                DeploymentStatus::Healthy | DeploymentStatus::Failed | DeploymentStatus::RolledBack
            ) {
                deployment.finished_at = Some(now);
            }

            if failure_reason.is_some() {
                deployment.failure_reason = failure_reason;
            }

            let updated = deployment.clone();
            let project_id = updated.project_id;
            let environment = updated.environment.clone();

            if new_status == DeploymentStatus::Healthy {
                for other in lock.values_mut() {
                    if other.project_id == project_id
                        && other.environment == environment
                        && other.id != id
                        && other.status == DeploymentStatus::Healthy
                    {
                        other.status = DeploymentStatus::Superseded;
                    }
                }
            }

            Ok(updated)
        })
    }

    fn set_deployment_target_url(
        &self,
        id: Uuid,
        target_url: String,
    ) -> BoxFuture<'_, Result<Deployment, ApiError>> {
        Box::pin(async move {
            let mut lock = self.deployments.write().await;
            let deployment = lock.get_mut(&id).ok_or_else(|| {
                ApiError::NotFound(format!("Deployment with ID '{id}' not found"))
            })?;
            deployment.target_url = Some(target_url);
            Ok(deployment.clone())
        })
    }

    fn fail_stale_active_deployments(&self, reason: &str) -> BoxFuture<'_, Result<u64, ApiError>> {
        let reason = reason.to_string();
        Box::pin(async move {
            let mut lock = self.deployments.write().await;
            let now = Utc::now();
            let mut recovered = 0u64;
            for deployment in lock.values_mut() {
                if matches!(
                    deployment.status,
                    DeploymentStatus::Queued
                        | DeploymentStatus::Deploying
                        | DeploymentStatus::Verifying
                        | DeploymentStatus::RollingBack
                ) {
                    deployment.status = DeploymentStatus::Failed;
                    deployment.finished_at = Some(now);
                    if deployment.failure_reason.is_none() {
                        deployment.failure_reason = Some(reason.clone());
                    }
                    recovered += 1;
                }
            }
            Ok(recovered)
        })
    }

    fn create_build(&self, build: Build) -> BoxFuture<'_, Result<Build, ApiError>> {
        Box::pin(async move {
            let mut lock = self.builds.write().await;
            lock.insert(build.id, build.clone());
            Ok(build)
        })
    }

    fn get_build(&self, id: Uuid) -> BoxFuture<'_, Result<Option<Build>, ApiError>> {
        Box::pin(async move {
            let lock = self.builds.read().await;
            Ok(lock.get(&id).cloned())
        })
    }

    fn list_builds_by_project(
        &self,
        project_id: Uuid,
        limit: i64,
    ) -> BoxFuture<'_, Result<Vec<Build>, ApiError>> {
        Box::pin(async move {
            let lock = self.builds.read().await;
            let mut list: Vec<Build> = lock
                .values()
                .filter(|b| b.project_id == project_id)
                .cloned()
                .collect();
            list.sort_by(|a, b| b.created_at.cmp(&a.created_at));
            list.truncate(limit.max(0) as usize);
            Ok(list)
        })
    }

    fn find_build_for_commit(
        &self,
        project_id: Uuid,
        commit_sha: &str,
    ) -> BoxFuture<'_, Result<Option<Build>, ApiError>> {
        let commit_sha = commit_sha.to_string();
        Box::pin(async move {
            let lock = self.builds.read().await;
            Ok(lock
                .values()
                .filter(|b| {
                    b.project_id == project_id
                        && b.commit_sha == commit_sha
                        && b.status == BuildStatus::Succeeded
                        && b.image_digest.is_some()
                })
                .max_by_key(|b| b.created_at)
                .cloned())
        })
    }

    fn find_build_by_delivery_target(
        &self,
        project_id: Uuid,
        delivery_id: &str,
        target: crate::models::BuildTarget,
    ) -> BoxFuture<'_, Result<Option<Build>, ApiError>> {
        let delivery_id = delivery_id.to_string();
        Box::pin(async move {
            let lock = self.builds.read().await;
            Ok(lock
                .values()
                .find(|b| {
                    b.project_id == project_id
                        && b.delivery_id.as_deref() == Some(delivery_id.as_str())
                        && b.build_target == target
                        && b.status != BuildStatus::Cancelled
                })
                .cloned())
        })
    }

    fn update_build_status(
        &self,
        id: Uuid,
        new_status: BuildStatus,
        image_digest: Option<String>,
        failure_reason: Option<String>,
    ) -> BoxFuture<'_, Result<Build, ApiError>> {
        Box::pin(async move {
            let mut lock = self.builds.write().await;
            let build = lock
                .get_mut(&id)
                .ok_or_else(|| ApiError::NotFound(format!("Build with ID '{id}' not found")))?;

            if !build.status.can_transition_to(&new_status) {
                return Err(ApiError::Conflict(format!(
                    "Cannot transition build '{id}' from '{:?}' to '{:?}'",
                    build.status, new_status
                )));
            }

            let now = Utc::now();
            build.status = new_status;

            if new_status == BuildStatus::Building && build.started_at.is_none() {
                build.started_at = Some(now);
            }

            if matches!(
                new_status,
                BuildStatus::Succeeded | BuildStatus::Failed | BuildStatus::Cancelled
            ) {
                build.finished_at = Some(now);
            }

            if image_digest.is_some() {
                build.image_digest = image_digest;
            }

            if failure_reason.is_some() {
                build.failure_reason = failure_reason;
            }

            Ok(build.clone())
        })
    }

    fn set_build_artifact_prefix(
        &self,
        id: Uuid,
        artifact_prefix: String,
    ) -> BoxFuture<'_, Result<Build, ApiError>> {
        Box::pin(async move {
            let mut lock = self.builds.write().await;
            let build = lock
                .get_mut(&id)
                .ok_or_else(|| ApiError::NotFound(format!("Build with ID '{id}' not found")))?;
            build.artifact_prefix = Some(artifact_prefix);
            Ok(build.clone())
        })
    }

    fn save_build_logs(
        &self,
        build_id: Uuid,
        lines: &[String],
    ) -> BoxFuture<'_, Result<BuildLog, ApiError>> {
        let (content, truncated) = format_bounded_logs(lines, MAX_BUILD_LOG_BYTES);
        Box::pin(async move {
            let entry = BuildLog {
                build_id,
                content,
                truncated,
                updated_at: Utc::now(),
            };
            let mut lock = self.build_logs.write().await;
            lock.insert(build_id, entry.clone());
            Ok(entry)
        })
    }

    fn get_build_logs(&self, build_id: Uuid) -> BoxFuture<'_, Result<Option<BuildLog>, ApiError>> {
        Box::pin(async move {
            let lock = self.build_logs.read().await;
            Ok(lock.get(&build_id).cloned())
        })
    }

    fn set_build_log_stream(
        &self,
        build_id: Uuid,
        log_group: String,
        log_stream: String,
    ) -> BoxFuture<'_, Result<(), ApiError>> {
        Box::pin(async move {
            let mut lock = self.build_log_streams.write().await;
            lock.insert(build_id, (log_group, log_stream));
            Ok(())
        })
    }

    fn get_build_log_stream(
        &self,
        build_id: Uuid,
    ) -> BoxFuture<'_, Result<Option<(String, String)>, ApiError>> {
        Box::pin(async move {
            let lock = self.build_log_streams.read().await;
            Ok(lock.get(&build_id).cloned())
        })
    }

    fn claim_delivery(&self, delivery_id: &str) -> BoxFuture<'_, Result<bool, ApiError>> {
        let key = delivery_id.to_string();
        Box::pin(async move {
            let mut lock = self.processed_deliveries.write().await;
            Ok(lock.insert(key))
        })
    }

    fn release_delivery(&self, delivery_id: &str) -> BoxFuture<'_, Result<(), ApiError>> {
        let key = delivery_id.to_string();
        Box::pin(async move {
            let mut lock = self.processed_deliveries.write().await;
            lock.remove(&key);
            Ok(())
        })
    }

    fn upsert_env_vars(
        &self,
        project_id: Uuid,
        environment: &str,
        vars: &BTreeMap<String, String>,
    ) -> BoxFuture<'_, Result<Vec<ProjectEnvVar>, ApiError>> {
        let env_name = environment.to_string();
        let entries: Vec<(String, String)> =
            vars.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        Box::pin(async move {
            let mut lock = self.env_vars.write().await;
            let scope = lock.entry((project_id, env_name.clone())).or_default();
            let now = Utc::now();

            for (key, value) in entries {
                if let Some(existing) = scope.get_mut(&key) {
                    existing.value = value;
                    existing.updated_at = now;
                } else {
                    scope.insert(
                        key.clone(),
                        ProjectEnvVar {
                            project_id,
                            environment: env_name.clone(),
                            key,
                            value,
                            created_at: now,
                            updated_at: now,
                        },
                    );
                }
            }

            Ok(scope.values().cloned().collect())
        })
    }

    fn list_env_vars(
        &self,
        project_id: Uuid,
        environment: &str,
    ) -> BoxFuture<'_, Result<Vec<ProjectEnvVar>, ApiError>> {
        let key = (project_id, environment.to_string());
        Box::pin(async move {
            let lock = self.env_vars.read().await;
            Ok(lock
                .get(&key)
                .map(|m| m.values().cloned().collect())
                .unwrap_or_default())
        })
    }

    fn delete_env_var(
        &self,
        project_id: Uuid,
        environment: &str,
        key: &str,
    ) -> BoxFuture<'_, Result<bool, ApiError>> {
        let scope_key = (project_id, environment.to_string());
        let var_key = key.to_string();
        Box::pin(async move {
            let mut lock = self.env_vars.write().await;
            let removed = lock
                .get_mut(&scope_key)
                .and_then(|m| m.remove(&var_key))
                .is_some();
            Ok(removed)
        })
    }

    fn upsert_access_request(
        &self,
        user: &AuthUser,
        note: Option<String>,
    ) -> BoxFuture<'_, Result<AccessRequest, ApiError>> {
        let user = user.clone();
        Box::pin(async move {
            let mut lock = self.access_requests.write().await;
            let now = Utc::now();
            let entry = lock
                .entry(user.github_id)
                .and_modify(|existing| {
                    existing.username = user.username.clone();
                    existing.avatar_url = user.avatar_url.clone();
                    existing.email = user.email.clone();
                    if note.is_some() {
                        existing.note = note.clone();
                    }
                    if existing.status != AccessRequestStatus::Approved {
                        existing.status = AccessRequestStatus::Pending;
                        existing.reviewed_at = None;
                    }
                })
                .or_insert_with(|| AccessRequest {
                    github_id: user.github_id,
                    username: user.username.clone(),
                    avatar_url: user.avatar_url.clone(),
                    email: user.email.clone(),
                    note: note.clone(),
                    status: AccessRequestStatus::Pending,
                    created_at: now,
                    reviewed_at: None,
                })
                .clone();
            Ok(entry)
        })
    }

    fn get_access_request(
        &self,
        github_id: i64,
    ) -> BoxFuture<'_, Result<Option<AccessRequest>, ApiError>> {
        Box::pin(async move {
            let lock = self.access_requests.read().await;
            Ok(lock.get(&github_id).cloned())
        })
    }

    fn list_access_requests(&self) -> BoxFuture<'_, Result<Vec<AccessRequest>, ApiError>> {
        Box::pin(async move {
            let lock = self.access_requests.read().await;
            let mut items: Vec<AccessRequest> = lock.values().cloned().collect();
            items.sort_by(|a, b| {
                let rank = |s: AccessRequestStatus| match s {
                    AccessRequestStatus::Pending => 0,
                    AccessRequestStatus::Approved => 1,
                    AccessRequestStatus::Rejected => 2,
                };
                rank(a.status)
                    .cmp(&rank(b.status))
                    .then_with(|| b.created_at.cmp(&a.created_at))
            });
            Ok(items)
        })
    }

    fn update_access_request_status(
        &self,
        github_id: i64,
        status: AccessRequestStatus,
    ) -> BoxFuture<'_, Result<Option<AccessRequest>, ApiError>> {
        Box::pin(async move {
            let mut lock = self.access_requests.write().await;
            let Some(existing) = lock.get_mut(&github_id) else {
                return Ok(None);
            };
            existing.status = status;
            existing.reviewed_at = Some(Utc::now());
            Ok(Some(existing.clone()))
        })
    }

    fn record_compute_start(
        &self,
        user_github_id: Option<i64>,
        project_id: Uuid,
        environment: &str,
        deployment_id: Option<Uuid>,
        reason: &str,
    ) -> BoxFuture<'_, Result<ComputeUsageEvent, ApiError>> {
        let environment = environment.to_string();
        let reason = reason.to_string();
        Box::pin(async move {
            let now = Utc::now();
            let mut lock = self.compute_usage_events.write().await;
            for ev in lock.iter_mut() {
                if ev.project_id == project_id
                    && ev.environment == environment
                    && ev.stopped_at.is_none()
                {
                    ev.stopped_at = Some(now);
                    ev.duration_seconds = Some((now - ev.started_at).num_seconds().max(0));
                    ev.stop_reason = Some("superseded".to_string());
                }
            }
            let event = ComputeUsageEvent {
                id: Uuid::new_v4(),
                user_github_id,
                project_id,
                environment,
                deployment_id,
                started_at: now,
                stopped_at: None,
                duration_seconds: None,
                start_reason: reason,
                stop_reason: None,
            };
            lock.push(event.clone());
            Ok(event)
        })
    }

    fn record_compute_stop(
        &self,
        project_id: Uuid,
        environment: &str,
        reason: &str,
    ) -> BoxFuture<'_, Result<u64, ApiError>> {
        let environment = environment.to_string();
        let reason = reason.to_string();
        Box::pin(async move {
            let now = Utc::now();
            let mut lock = self.compute_usage_events.write().await;
            let mut closed = 0u64;
            for ev in lock.iter_mut() {
                if ev.project_id == project_id
                    && ev.environment == environment
                    && ev.stopped_at.is_none()
                {
                    ev.stopped_at = Some(now);
                    ev.duration_seconds = Some((now - ev.started_at).num_seconds().max(0));
                    ev.stop_reason = Some(reason.clone());
                    closed += 1;
                }
            }
            Ok(closed)
        })
    }

    fn get_user_monthly_compute_usage(
        &self,
        user_github_id: i64,
        month_start: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> BoxFuture<'_, Result<MonthlyComputeTotals, ApiError>> {
        Box::pin(async move {
            let lock = self.compute_usage_events.read().await;
            let mut totals = MonthlyComputeTotals::default();
            for ev in lock.iter() {
                if ev.user_github_id != Some(user_github_id) {
                    continue;
                }
                if ev.stopped_at.is_none() {
                    totals.active_tasks += 1;
                }
                if ev.started_at >= month_start && ev.started_at <= now {
                    totals.wake_count += 1;
                }
                let effective_end = ev.stopped_at.unwrap_or(now).min(now);
                let effective_start = ev.started_at.max(month_start);
                if effective_end > effective_start {
                    totals.fargate_seconds_used = totals
                        .fargate_seconds_used
                        .saturating_add((effective_end - effective_start).num_seconds().max(0));
                }
            }
            Ok(totals)
        })
    }

    fn get_user_limit(
        &self,
        user_github_id: i64,
    ) -> BoxFuture<'_, Result<Option<UserLimit>, ApiError>> {
        Box::pin(async move {
            let lock = self.user_limits.read().await;
            Ok(lock.get(&user_github_id).cloned())
        })
    }

    fn set_user_limit(
        &self,
        user_github_id: i64,
        monthly_fargate_seconds_limit: Option<i64>,
    ) -> BoxFuture<'_, Result<UserLimit, ApiError>> {
        Box::pin(async move {
            let limit = UserLimit {
                user_github_id,
                monthly_fargate_seconds_limit,
                updated_at: Utc::now(),
            };
            self.user_limits
                .write()
                .await
                .insert(user_github_id, limit.clone());
            Ok(limit)
        })
    }

    fn upsert_edge_telemetry(
        &self,
        rollups: &[EdgeTelemetryRollup],
    ) -> BoxFuture<'_, Result<u64, ApiError>> {
        let rollups = rollups.to_vec();
        Box::pin(async move {
            let projects = self.projects.read().await;
            let mut lock = self.edge_telemetry.write().await;
            let mut accepted = 0u64;
            for item in rollups {
                if !projects.contains_key(&item.project_id) {
                    continue;
                }
                let key = (item.project_id, item.bucket_hour);
                lock.entry(key)
                    .and_modify(|existing| {
                        existing.request_count =
                            existing.request_count.saturating_add(item.request_count);
                        existing.cache_hit_count = existing
                            .cache_hit_count
                            .saturating_add(item.cache_hit_count);
                        existing.status_2xx = existing.status_2xx.saturating_add(item.status_2xx);
                        existing.status_4xx = existing.status_4xx.saturating_add(item.status_4xx);
                        existing.status_5xx = existing.status_5xx.saturating_add(item.status_5xx);
                        existing.latency_sum_ms =
                            existing.latency_sum_ms.saturating_add(item.latency_sum_ms);
                        existing.latency_max_ms = existing.latency_max_ms.max(item.latency_max_ms);
                    })
                    .or_insert(item);
                accepted += 1;
            }
            Ok(accepted)
        })
    }

    fn list_edge_telemetry(
        &self,
        project_id: Uuid,
        since: DateTime<Utc>,
    ) -> BoxFuture<'_, Result<Vec<EdgeTelemetryRollup>, ApiError>> {
        Box::pin(async move {
            let lock = self.edge_telemetry.read().await;
            let mut items: Vec<EdgeTelemetryRollup> = lock
                .values()
                .filter(|r| r.project_id == project_id && r.bucket_hour >= since)
                .cloned()
                .collect();
            items.sort_by_key(|r| r.bucket_hour);
            Ok(items)
        })
    }

    fn record_compute_start(
        &self,
        user_github_id: Option<i64>,
        project_id: Uuid,
        environment: &str,
        deployment_id: Option<Uuid>,
        reason: &str,
    ) -> BoxFuture<'_, Result<ComputeUsageEvent, ApiError>> {
        let environment = environment.to_string();
        let reason = reason.to_string();
        Box::pin(async move {
            let now = Utc::now();
            let mut lock = self.compute_usage_events.write().await;
            for ev in lock.iter_mut() {
                if ev.project_id == project_id
                    && ev.environment == environment
                    && ev.stopped_at.is_none()
                {
                    ev.stopped_at = Some(now);
                    ev.duration_seconds = Some((now - ev.started_at).num_seconds().max(0));
                    ev.stop_reason = Some(reason.clone());
                }
            }
            let event = ComputeUsageEvent {
                id: Uuid::new_v4(),
                user_github_id,
                project_id,
                environment,
                deployment_id,
                started_at: now,
                stopped_at: None,
                duration_seconds: None,
                start_reason: reason,
                stop_reason: None,
            };
            lock.push(event.clone());
            Ok(event)
        })
    }

    fn record_compute_stop(
        &self,
        project_id: Uuid,
        environment: &str,
        reason: &str,
    ) -> BoxFuture<'_, Result<u64, ApiError>> {
        let environment = environment.to_string();
        let reason = reason.to_string();
        Box::pin(async move {
            let now = Utc::now();
            let mut lock = self.compute_usage_events.write().await;
            let mut closed = 0u64;
            for ev in lock.iter_mut() {
                if ev.project_id == project_id
                    && ev.environment == environment
                    && ev.stopped_at.is_none()
                {
                    ev.stopped_at = Some(now);
                    ev.duration_seconds = Some((now - ev.started_at).num_seconds().max(0));
                    ev.stop_reason = Some(reason.clone());
                    closed += 1;
                }
            }
            Ok(closed)
        })
    }

    fn get_user_monthly_compute_usage(
        &self,
        user_github_id: i64,
        month_start: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> BoxFuture<'_, Result<MonthlyComputeTotals, ApiError>> {
        Box::pin(async move {
            let lock = self.compute_usage_events.read().await;
            let mut totals = MonthlyComputeTotals::default();
            for ev in lock.iter() {
                if ev.user_github_id != Some(user_github_id) {
                    continue;
                }
                if ev.stopped_at.is_none() {
                    totals.active_tasks += 1;
                }
                if ev.started_at >= month_start && ev.started_at <= now {
                    totals.wake_count += 1;
                }
                let effective_end = ev.stopped_at.unwrap_or(now).min(now);
                let effective_start = ev.started_at.max(month_start);
                if effective_end > effective_start {
                    totals.fargate_seconds_used = totals
                        .fargate_seconds_used
                        .saturating_add((effective_end - effective_start).num_seconds().max(0));
                }
            }
            Ok(totals)
        })
    }

    fn get_user_limit(
        &self,
        user_github_id: i64,
    ) -> BoxFuture<'_, Result<Option<UserLimit>, ApiError>> {
        Box::pin(async move {
            let lock = self.user_limits.read().await;
            Ok(lock.get(&user_github_id).cloned())
        })
    }

    fn set_user_limit(
        &self,
        user_github_id: i64,
        monthly_fargate_seconds_limit: Option<i64>,
    ) -> BoxFuture<'_, Result<UserLimit, ApiError>> {
        Box::pin(async move {
            let limit = UserLimit {
                user_github_id,
                monthly_fargate_seconds_limit,
                updated_at: Utc::now(),
            };
            self.user_limits
                .write()
                .await
                .insert(user_github_id, limit.clone());
            Ok(limit)
        })
    }

    fn upsert_edge_telemetry(
        &self,
        rollups: &[EdgeTelemetryRollup],
    ) -> BoxFuture<'_, Result<u64, ApiError>> {
        let rollups = rollups.to_vec();
        Box::pin(async move {
            let projects = self.projects.read().await;
            let mut lock = self.edge_telemetry.write().await;
            let mut accepted = 0u64;
            for item in rollups {
                if !projects.contains_key(&item.project_id) {
                    continue;
                }
                let key = (item.project_id, item.bucket_hour);
                lock.entry(key)
                    .and_modify(|existing| {
                        existing.request_count =
                            existing.request_count.saturating_add(item.request_count);
                        existing.cache_hit_count = existing
                            .cache_hit_count
                            .saturating_add(item.cache_hit_count);
                        existing.status_2xx = existing.status_2xx.saturating_add(item.status_2xx);
                        existing.status_4xx = existing.status_4xx.saturating_add(item.status_4xx);
                        existing.status_5xx = existing.status_5xx.saturating_add(item.status_5xx);
                        existing.latency_sum_ms =
                            existing.latency_sum_ms.saturating_add(item.latency_sum_ms);
                        existing.latency_max_ms = existing.latency_max_ms.max(item.latency_max_ms);
                    })
                    .or_insert(item);
                accepted += 1;
            }
            Ok(accepted)
        })
    }

    fn list_edge_telemetry(
        &self,
        project_id: Uuid,
        since: DateTime<Utc>,
    ) -> BoxFuture<'_, Result<Vec<EdgeTelemetryRollup>, ApiError>> {
        Box::pin(async move {
            let lock = self.edge_telemetry.read().await;
            let mut items: Vec<EdgeTelemetryRollup> = lock
                .values()
                .filter(|r| r.project_id == project_id && r.bucket_hour >= since)
                .cloned()
                .collect();
            items.sort_by_key(|r| r.bucket_hour);
            Ok(items)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_repo_full_name;

    #[test]
    fn normalizes_repo_identifiers() {
        for input in [
            "owner/repo",
            "https://github.com/Owner/Repo.git",
            "http://github.com/owner/repo/",
            "git@github.com:owner/repo.git",
            "ssh://git@github.com/owner/repo",
        ] {
            assert_eq!(normalize_repo_full_name(input), "owner/repo", "{input}");
        }
    }
}
