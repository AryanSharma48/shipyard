mod config;
mod images;
mod naming;
mod rpc;
mod tasks;

use crate::adapter::RuntimeAdapter;
use crate::aws::{AwsCredentials, AwsSigV4Client, non_empty_env};
use crate::error::ApiError;
use crate::models::{Deployment, ProjectMode};
use crate::store::{BoxFuture, ProjectStore};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, RwLock};
use uuid::Uuid;

pub use config::EcsConfig;
use naming::parse_region_from_ecr_url;
pub use naming::{
    ecs_service_name, format_app_url, is_reserved_project_slug, normalize_app_domain,
    slugify_project_name,
};

#[derive(Debug, Clone)]
struct ActiveRoute {
    upstream_url: Option<String>,
    last_request_at: Instant,
    sleeping: bool,
    active_connections: usize,
}

type WakeLockMap = HashMap<(Uuid, String), Arc<Mutex<()>>>;

/// Amazon ECS on Fargate Spot deployment adapter with 15-min scale-to-zero.
#[derive(Clone)]
pub struct EcsFargateRuntimeAdapter {
    aws: AwsSigV4Client,
    http: reqwest::Client,
    store: Arc<dyn ProjectStore>,
    config: EcsConfig,
    routes: Arc<RwLock<HashMap<(Uuid, String), ActiveRoute>>>,
    wake_locks: Arc<Mutex<WakeLockMap>>,
}

impl EcsFargateRuntimeAdapter {
    pub fn new(
        aws: AwsSigV4Client,
        store: Arc<dyn ProjectStore>,
        mut config: EcsConfig,
    ) -> Result<Self, ApiError> {
        config.cluster_name = config.cluster_name.trim().to_string();
        if config.cluster_name.is_empty() {
            return Err(ApiError::Internal(
                "ECS_CLUSTER_NAME cannot be empty".to_string(),
            ));
        }

        config.ecr_repository_url = config
            .ecr_repository_url
            .trim()
            .trim_end_matches('/')
            .to_string();
        if config.ecr_repository_url.is_empty() {
            return Err(ApiError::Internal(
                "ECR_REPOSITORY_URL cannot be empty for EcsFargateRuntimeAdapter".to_string(),
            ));
        }

        config.task_execution_role_arn = config.task_execution_role_arn.trim().to_string();
        if config.task_execution_role_arn.is_empty() {
            return Err(ApiError::Internal(
                "ECS_TASK_EXECUTION_ROLE_ARN cannot be empty".to_string(),
            ));
        }

        config.subnets = config
            .subnets
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if config.subnets.is_empty() {
            return Err(ApiError::Internal(
                "ECS_SUBNET_IDS must contain at least one subnet ID".to_string(),
            ));
        }

        config.security_group_id = config.security_group_id.trim().to_string();
        if config.security_group_id.is_empty() {
            return Err(ApiError::Internal(
                "ECS_SECURITY_GROUP_ID cannot be empty".to_string(),
            ));
        }

        config.log_group_name = config.log_group_name.trim().to_string();
        if config.log_group_name.is_empty() {
            config.log_group_name = "/ecs/shipyard-apps".to_string();
        }

        config.public_base_url = config
            .public_base_url
            .trim()
            .trim_end_matches('/')
            .to_string();
        if config.public_base_url.is_empty() {
            config.public_base_url = "http://127.0.0.1:3000".to_string();
        }
        config.app_domain = config.app_domain.as_deref().and_then(normalize_app_domain);

        config.ecr_endpoint = config.ecr_endpoint.trim().to_string();
        if config.ecr_endpoint.is_empty() {
            config.ecr_endpoint = format!("https://api.ecr.{}.amazonaws.com/", aws.region());
        }

        if config.port == 0 {
            return Err(ApiError::Internal(
                "ECS_PORT must be a valid TCP port (1-65535)".to_string(),
            ));
        }

        let trimmed_path = config.health_check_path.trim();
        config.health_check_path = if trimmed_path.is_empty() {
            "/health".to_string()
        } else if trimmed_path.starts_with('/') {
            trimmed_path.to_string()
        } else {
            format!("/{trimmed_path}")
        };

        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_else(|_| crate::aws::default_http_client());

        Ok(Self {
            aws,
            http,
            store,
            config,
            routes: Arc::new(RwLock::new(HashMap::new())),
            wake_locks: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub fn from_env(store: Arc<dyn ProjectStore>) -> Result<Self, ApiError> {
        let ecr_url = non_empty_env("ECR_REPOSITORY_URL")
            .ok_or_else(|| ApiError::Internal("ECR_REPOSITORY_URL is required".to_string()))?;
        let cluster_name = non_empty_env("ECS_CLUSTER_NAME")
            .ok_or_else(|| ApiError::Internal("ECS_CLUSTER_NAME is required".to_string()))?;
        let role_arn = non_empty_env("ECS_TASK_EXECUTION_ROLE_ARN").ok_or_else(|| {
            ApiError::Internal("ECS_TASK_EXECUTION_ROLE_ARN is required".to_string())
        })?;
        let subnets_raw = non_empty_env("ECS_SUBNET_IDS")
            .ok_or_else(|| ApiError::Internal("ECS_SUBNET_IDS is required".to_string()))?;
        let security_group_id = non_empty_env("ECS_SECURITY_GROUP_ID")
            .ok_or_else(|| ApiError::Internal("ECS_SECURITY_GROUP_ID is required".to_string()))?;

        let subnets = subnets_raw.split(',').map(str::to_string).collect();
        let credentials = AwsCredentials::from_env(parse_region_from_ecr_url(&ecr_url).as_deref());
        let mut config = EcsConfig::for_region(
            &credentials.region,
            cluster_name,
            ecr_url,
            role_arn,
            subnets,
            security_group_id,
        );

        if let Some(group) = non_empty_env("ECS_LOG_GROUP_NAME") {
            config.log_group_name = group;
        }
        if let Some(base_url) = non_empty_env("SHIPYARD_PUBLIC_BASE_URL") {
            config.public_base_url = base_url;
        }
        config.app_domain = non_empty_env("SHIPYARD_APP_DOMAIN");
        if let Some(port_str) = non_empty_env("ECS_PORT") {
            config.port = port_str
                .parse::<u16>()
                .map_err(|_| ApiError::Internal(format!("Invalid ECS_PORT value '{port_str}'")))?;
        }
        if let Some(path) = non_empty_env("ECS_HEALTH_CHECK_PATH") {
            config.health_check_path = path;
        }
        if let Some(idle_str) = non_empty_env("ECS_IDLE_TIMEOUT_SECS") {
            let secs = idle_str.parse::<u64>().map_err(|_| {
                ApiError::Internal(format!("Invalid ECS_IDLE_TIMEOUT_SECS value '{idle_str}'"))
            })?;
            config.idle_timeout = Duration::from_secs(secs.max(1));
        }

        Self::new(AwsSigV4Client::new(credentials), store, config)
    }

    async fn deploy_revision(
        &self,
        deployment: &Deployment,
        force_new_deployment: bool,
    ) -> Result<String, ApiError> {
        let image_identifier = self.resolve_image_identifier(deployment).await?;
        let vars = self
            .store
            .list_env_vars(deployment.project_id, &deployment.environment)
            .await?;
        let env_map: std::collections::BTreeMap<String, String> =
            vars.into_iter().map(|v| (v.key, v.value)).collect();

        let service_name = ecs_service_name(deployment.project_id, &deployment.environment);
        let task_def_arn = self
            .register_task_definition(&service_name, &image_identifier, &env_map)
            .await?;

        if self.describe_active_service(&service_name).await?.is_some() {
            self.ecs_rpc(
                "UpdateService",
                &json!({
                    "cluster": self.config.cluster_name,
                    "service": service_name,
                    "taskDefinition": task_def_arn,
                    "desiredCount": 1,
                    "forceNewDeployment": force_new_deployment,
                }),
            )
            .await?;
        } else {
            self.ecs_rpc(
                "CreateService",
                &json!({
                    "cluster": self.config.cluster_name,
                    "serviceName": service_name,
                    "taskDefinition": task_def_arn,
                    "desiredCount": 1,
                    "capacityProviderStrategy": [{
                        "capacityProvider": "FARGATE_SPOT",
                        "weight": 1,
                    }],
                    "networkConfiguration": {
                        "awsvpcConfiguration": {
                            "subnets": self.config.subnets,
                            "securityGroups": [self.config.security_group_id],
                            "assignPublicIp": "ENABLED",
                        }
                    }
                }),
            )
            .await?;
        }

        let public_ip = self
            .wait_for_service_public_ip(&service_name, Some(&task_def_arn))
            .await?;
        let upstream = format!("http://{public_ip}:{}", self.config.port);

        self.routes.write().await.insert(
            (deployment.project_id, deployment.environment.clone()),
            ActiveRoute {
                upstream_url: Some(upstream.clone()),
                last_request_at: Instant::now(),
                sleeping: false,
                active_connections: 0,
            },
        );

        let reason = if force_new_deployment {
            "deploy"
        } else {
            "rollback"
        };
        self.log_compute_start(
            deployment.project_id,
            &deployment.environment,
            Some(deployment.id),
            reason,
        )
        .await;

        Ok(upstream)
    }

    async fn log_compute_start(
        &self,
        project_id: Uuid,
        environment: &str,
        deployment_id: Option<Uuid>,
        reason: &str,
    ) {
        let project = match self.store.get_project(project_id).await {
            Ok(Some(p)) => p,
            Ok(None) => return,
            Err(err) => {
                eprintln!(
                    "Warning: failed to load project '{project_id}' for compute start telemetry: {err}"
                );
                return;
            }
        };
        if project.project_mode == ProjectMode::Static {
            return;
        }
        if let Err(err) = self
            .store
            .record_compute_start(
                project.owner_github_id,
                project_id,
                environment,
                deployment_id,
                reason,
            )
            .await
        {
            eprintln!("Warning: failed to record compute start for '{project_id}': {err}");
        }
    }

    async fn log_compute_stop(&self, project_id: Uuid, environment: &str, reason: &str) {
        if let Err(err) = self
            .store
            .record_compute_stop(project_id, environment, reason)
            .await
        {
            eprintln!("Warning: failed to record compute stop for '{project_id}': {err}");
        }
    }

    async fn wake_lock_for(&self, key: &(Uuid, String)) -> Arc<Mutex<()>> {
        let mut locks = self.wake_locks.lock().await;
        locks
            .entry(key.clone())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }
}

impl RuntimeAdapter for EcsFargateRuntimeAdapter {
    fn deploy(&self, deployment: &Deployment) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
        let adapter = self.clone();
        let deployment = deployment.clone();
        Box::pin(async move {
            adapter.deploy_revision(&deployment, true).await?;

            let project_slug = match adapter.store.get_project(deployment.project_id).await? {
                Some(project) => {
                    let slug = slugify_project_name(&project.name);
                    if slug.is_empty() {
                        deployment.project_id.to_string()
                    } else {
                        slug
                    }
                }
                None => deployment.project_id.to_string(),
            };

            Ok(Some(format_app_url(
                &adapter.config.public_base_url,
                adapter.config.app_domain.as_deref(),
                &project_slug,
            )))
        })
    }

    fn check_health(&self, deployment: &Deployment) -> BoxFuture<'_, Result<bool, ApiError>> {
        let adapter = self.clone();
        let key = (deployment.project_id, deployment.environment.clone());
        let fallback_url = deployment.target_url.clone();

        Box::pin(async move {
            let base_url = {
                let routes = adapter.routes.read().await;
                routes
                    .get(&key)
                    .and_then(|r| r.upstream_url.clone())
                    .or(fallback_url)
            };

            let Some(base) = base_url else {
                return Ok(false);
            };
            let base_trimmed = base.trim_end_matches('/');
            let health_url = format!("{base_trimmed}{}", adapter.config.health_check_path);
            let root_url =
                (adapter.config.health_check_path != "/").then(|| format!("{base_trimmed}/"));

            let attempts = adapter.config.health_check_retries.max(1);
            for attempt in 0..attempts {
                if let Ok(resp) = adapter
                    .http
                    .get(&health_url)
                    .timeout(Duration::from_secs(10))
                    .send()
                    .await
                {
                    if resp.status().is_success() {
                        return Ok(true);
                    }

                    // Apps without /health (or behind global auth) return 4xx; fall back to / and accept any non-5xx.
                    if resp.status().is_client_error()
                        && let Some(fallback) = &root_url
                        && let Ok(root_resp) = adapter
                            .http
                            .get(fallback)
                            .timeout(Duration::from_secs(10))
                            .send()
                            .await
                        && !root_resp.status().is_server_error()
                    {
                        return Ok(true);
                    }
                }

                if attempt + 1 < attempts {
                    tokio::time::sleep(adapter.config.health_check_retry_delay).await;
                }
            }

            Ok(false)
        })
    }

    fn rollback(
        &self,
        failed_deployment: &Deployment,
        previous_healthy: Option<&Deployment>,
    ) -> BoxFuture<'_, Result<(), ApiError>> {
        let adapter = self.clone();
        let failed = failed_deployment.clone();
        let previous = previous_healthy.cloned();

        Box::pin(async move {
            let Some(prev) = previous else {
                let service_name = ecs_service_name(failed.project_id, &failed.environment);
                if adapter
                    .describe_active_service(&service_name)
                    .await?
                    .is_some()
                {
                    adapter
                        .ecs_rpc(
                            "UpdateService",
                            &json!({
                                "cluster": adapter.config.cluster_name,
                                "service": service_name,
                                "desiredCount": 0,
                            }),
                        )
                        .await?;
                }
                adapter
                    .routes
                    .write()
                    .await
                    .remove(&(failed.project_id, failed.environment.clone()));
                adapter
                    .log_compute_stop(failed.project_id, &failed.environment, "rollback")
                    .await;
                if let Err(err) = adapter.prune_ecr_images().await {
                    eprintln!("Warning: ECR prune after failed initial deploy failed: {err}");
                }
                return Ok(());
            };
            adapter.deploy_revision(&prev, false).await?;
            if let Err(err) = adapter.promote_and_prune(&prev).await {
                eprintln!("Warning: ECR promote/prune during rollback failed: {err}");
            }
            Ok(())
        })
    }

    fn promote_release(&self, deployment: &Deployment) -> BoxFuture<'_, Result<(), ApiError>> {
        let adapter = self.clone();
        let deployment = deployment.clone();
        Box::pin(async move { adapter.promote_and_prune(&deployment).await })
    }

    fn is_awake(&self, project_id: Uuid, environment: &str) -> BoxFuture<'_, bool> {
        let routes = self.routes.clone();
        let key = (project_id, environment.to_string());
        Box::pin(async move { routes.read().await.get(&key).is_some_and(|r| !r.sleeping) })
    }

    fn resolve_upstream(
        &self,
        project_id: Uuid,
        environment: &str,
    ) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
        let adapter = self.clone();
        let key = (project_id, environment.to_string());

        Box::pin(async move {
            // Fast path: container is already awake and cached.
            {
                let mut routes = adapter.routes.write().await;
                if let Some(route) = routes.get_mut(&key)
                    && !route.sleeping
                    && let Some(url) = &route.upstream_url
                {
                    route.last_request_at = Instant::now();
                    return Ok(Some(url.clone()));
                }
            }

            // Serialized wake path: coalesce concurrent requests while Fargate boots.
            let wake_lock = adapter.wake_lock_for(&key).await;
            let _guard = wake_lock.lock().await;

            {
                let mut routes = adapter.routes.write().await;
                if let Some(route) = routes.get_mut(&key)
                    && !route.sleeping
                    && let Some(url) = &route.upstream_url
                {
                    route.last_request_at = Instant::now();
                    return Ok(Some(url.clone()));
                }
            }

            let service_name = ecs_service_name(project_id, &key.1);
            let Some(service) = adapter.describe_active_service(&service_name).await? else {
                return Ok(None);
            };

            let desired = service
                .get("desiredCount")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            if desired == 0 {
                adapter
                    .ecs_rpc(
                        "UpdateService",
                        &json!({
                            "cluster": adapter.config.cluster_name,
                            "service": service_name,
                            "desiredCount": 1,
                        }),
                    )
                    .await?;
            }

            let public_ip = adapter
                .wait_for_service_public_ip(&service_name, None)
                .await?;
            let upstream = format!("http://{public_ip}:{}", adapter.config.port);

            let env_name = key.1.clone();
            {
                let mut routes = adapter.routes.write().await;
                let preserved_conns = routes.get(&key).map_or(0, |r| r.active_connections);
                routes.insert(
                    key,
                    ActiveRoute {
                        upstream_url: Some(upstream.clone()),
                        last_request_at: Instant::now(),
                        sleeping: false,
                        active_connections: preserved_conns,
                    },
                );
            }

            if desired == 0 {
                adapter
                    .log_compute_start(project_id, &env_name, None, "wake")
                    .await;
            }

            Ok(Some(upstream))
        })
    }

    fn sleep_idle_services(&self) -> BoxFuture<'_, Result<usize, ApiError>> {
        let adapter = self.clone();

        Box::pin(async move {
            let idle_keys: Vec<(Uuid, String)> = {
                let routes = adapter.routes.read().await;
                routes
                    .iter()
                    .filter(|(_, route)| {
                        !route.sleeping
                            && route.active_connections == 0
                            && route.last_request_at.elapsed() >= adapter.config.idle_timeout
                    })
                    .map(|(k, _)| k.clone())
                    .collect()
            };

            let mut put_to_sleep = 0;
            for key in idle_keys {
                let service_name = ecs_service_name(key.0, &key.1);
                adapter
                    .ecs_rpc(
                        "UpdateService",
                        &json!({
                            "cluster": adapter.config.cluster_name,
                            "service": service_name,
                            "desiredCount": 0,
                        }),
                    )
                    .await?;

                if let Some(route) = adapter.routes.write().await.get_mut(&key) {
                    route.sleeping = true;
                    route.upstream_url = None;
                }
                adapter.log_compute_stop(key.0, &key.1, "idle_sleep").await;
                put_to_sleep += 1;
            }

            Ok(put_to_sleep)
        })
    }

    fn sleep_all_services(&self) -> BoxFuture<'_, Result<usize, ApiError>> {
        let adapter = self.clone();

        Box::pin(async move {
            let running = adapter.list_running_service_names().await?;
            let mut put_to_sleep = 0;

            let projects = adapter.store.list_projects().await.unwrap_or_default();
            let name_to_project: HashMap<String, Uuid> = projects
                .into_iter()
                .map(|p| (ecs_service_name(p.id, "production"), p.id))
                .collect();

            let mut stopped_keys: Vec<(Uuid, String)> = Vec::new();
            for service_name in running {
                match adapter
                    .ecs_rpc(
                        "UpdateService",
                        &json!({
                            "cluster": adapter.config.cluster_name,
                            "service": service_name,
                            "desiredCount": 0,
                        }),
                    )
                    .await
                {
                    Ok(_) => {
                        put_to_sleep += 1;
                        if let Some(&project_id) = name_to_project.get(&service_name) {
                            stopped_keys.push((project_id, "production".to_string()));
                        }
                    }
                    Err(err) => {
                        eprintln!(
                            "Failed to scale ECS service '{service_name}' to 0 during shutdown: {err}"
                        );
                    }
                }
            }

            let mut routes = adapter.routes.write().await;
            for (key, route) in routes.iter_mut() {
                if !route.sleeping && !stopped_keys.contains(key) {
                    stopped_keys.push(key.clone());
                }
                route.sleeping = true;
                route.upstream_url = None;
            }
            drop(routes);

            for (project_id, env_name) in stopped_keys {
                adapter
                    .log_compute_stop(project_id, &env_name, "shutdown")
                    .await;
            }

            Ok(put_to_sleep)
        })
    }

    fn sync_running_services(&self) -> BoxFuture<'_, Result<usize, ApiError>> {
        let adapter = self.clone();

        Box::pin(async move {
            let running = adapter.list_running_service_names().await?;
            if running.is_empty() {
                return Ok(0);
            }

            let projects = adapter.store.list_projects().await?;
            let name_to_project: HashMap<String, Uuid> = projects
                .into_iter()
                .map(|p| (ecs_service_name(p.id, "production"), p.id))
                .collect();

            let mut routes = adapter.routes.write().await;
            let mut synced = 0;
            for service_name in running {
                if let Some(&project_id) = name_to_project.get(&service_name) {
                    let key = (project_id, "production".to_string());
                    if routes.get(&key).is_none_or(|r| r.sleeping) {
                        routes.insert(
                            key,
                            ActiveRoute {
                                upstream_url: None,
                                last_request_at: Instant::now(),
                                sleeping: false,
                                active_connections: 0,
                            },
                        );
                        synced += 1;
                    }
                }
            }

            Ok(synced)
        })
    }

    fn on_connection_open(&self, project_id: Uuid, environment: &str) -> BoxFuture<'_, ()> {
        let routes = self.routes.clone();
        let key = (project_id, environment.to_string());
        Box::pin(async move {
            let mut lock = routes.write().await;
            if let Some(route) = lock.get_mut(&key) {
                route.active_connections = route.active_connections.saturating_add(1);
                route.last_request_at = Instant::now();
            }
        })
    }

    fn on_connection_close(&self, project_id: Uuid, environment: &str) -> BoxFuture<'_, ()> {
        let routes = self.routes.clone();
        let key = (project_id, environment.to_string());
        Box::pin(async move {
            let mut lock = routes.write().await;
            if let Some(route) = lock.get_mut(&key) {
                route.active_connections = route.active_connections.saturating_sub(1);
                route.last_request_at = Instant::now();
            }
        })
    }
}
