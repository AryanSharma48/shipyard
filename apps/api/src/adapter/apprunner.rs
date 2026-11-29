use crate::adapter::RuntimeAdapter;
use crate::aws::{AwsCredentials, AwsSigV4Client, non_empty_env};
use crate::error::ApiError;
use crate::models::{BuildStatus, Deployment};
use crate::store::{BoxFuture, ProjectStore};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct AppRunnerConfig {
    pub ecr_repository_url: String,
    pub ecr_access_role_arn: String,
    pub auto_scaling_configuration_arn: Option<String>,
    pub apprunner_endpoint: String,
    pub port: String,
    pub health_check_path: String,
    pub poll_interval: Duration,
    pub deploy_timeout: Duration,
    pub health_check_retries: u32,
    pub health_check_retry_delay: Duration,
}

impl AppRunnerConfig {
    pub fn for_region(
        region: &str,
        ecr_repository_url: impl Into<String>,
        ecr_access_role_arn: impl Into<String>,
    ) -> Self {
        Self {
            ecr_repository_url: ecr_repository_url.into(),
            ecr_access_role_arn: ecr_access_role_arn.into(),
            auto_scaling_configuration_arn: None,
            apprunner_endpoint: format!("https://apprunner.{region}.amazonaws.com/"),
            port: "3000".to_string(),
            health_check_path: "/health".to_string(),
            poll_interval: Duration::from_secs(5),
            deploy_timeout: Duration::from_secs(600),
            health_check_retries: 3,
            health_check_retry_delay: Duration::from_secs(2),
        }
    }
}

/// Deterministic App Runner service name (<= 40 chars) scoped to `(project_id, environment)`.
pub fn apprunner_service_name(project_id: Uuid, environment: &str) -> String {
    let hex = project_id.simple().to_string();
    let short_id = &hex[..8];

    let sanitized_env: String = environment
        .trim()
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");

    let env_part = if sanitized_env.is_empty() {
        "production"
    } else {
        sanitized_env.as_str()
    };

    let mut name = format!("shipyard-{short_id}-{env_part}");
    if name.len() > 40 {
        name.truncate(40);
        while name.ends_with('-') {
            name.pop();
        }
    }
    name
}

/// AWS App Runner deployment adapter (`PRD.md § 2.2`, `PRD.md § 6 Milestone 4`).
#[derive(Clone)]
pub struct AppRunnerRuntimeAdapter {
    aws: AwsSigV4Client,
    http: reqwest::Client,
    store: Arc<dyn ProjectStore>,
    config: AppRunnerConfig,
}

impl AppRunnerRuntimeAdapter {
    pub fn new(
        aws: AwsSigV4Client,
        store: Arc<dyn ProjectStore>,
        mut config: AppRunnerConfig,
    ) -> Result<Self, ApiError> {
        config.ecr_repository_url = config
            .ecr_repository_url
            .trim()
            .trim_end_matches('/')
            .to_string();
        if config.ecr_repository_url.is_empty() {
            return Err(ApiError::Internal(
                "ECR_REPOSITORY_URL cannot be empty for AppRunnerRuntimeAdapter".to_string(),
            ));
        }

        config.ecr_access_role_arn = config.ecr_access_role_arn.trim().to_string();
        if config.ecr_access_role_arn.is_empty() {
            return Err(ApiError::Internal(
                "APPRUNNER_ECR_ACCESS_ROLE_ARN cannot be empty".to_string(),
            ));
        }

        config.port = config.port.trim().to_string();
        if config.port.is_empty() {
            return Err(ApiError::Internal(
                "APPRUNNER_PORT cannot be empty".to_string(),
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
        config.auto_scaling_configuration_arn = config
            .auto_scaling_configuration_arn
            .map(|arn| arn.trim().to_string())
            .filter(|arn| !arn.is_empty());

        Ok(Self {
            aws,
            http: reqwest::Client::new(),
            store,
            config,
        })
    }

    pub fn from_env(
        store: Arc<dyn ProjectStore>,
        ecr_repository_url: impl Into<String>,
        ecr_access_role_arn: impl Into<String>,
    ) -> Result<Self, ApiError> {
        let ecr_url = ecr_repository_url.into();
        let credentials = AwsCredentials::from_env(parse_region_from_ecr_url(&ecr_url).as_deref());
        let mut config =
            AppRunnerConfig::for_region(&credentials.region, ecr_url, ecr_access_role_arn);
        if let Some(port) = non_empty_env("APPRUNNER_PORT") {
            config.port = port;
        }
        if let Some(path) = non_empty_env("APPRUNNER_HEALTH_CHECK_PATH") {
            config.health_check_path = path;
        }
        config.auto_scaling_configuration_arn =
            non_empty_env("APPRUNNER_AUTO_SCALING_CONFIGURATION_ARN");
        Self::new(AwsSigV4Client::new(credentials), store, config)
    }

    async fn apprunner_rpc(&self, action: &str, body: &Value) -> Result<Value, ApiError> {
        let target = format!("AppRunner.{action}");
        self.aws
            .post_json_rpc(
                &self.config.apprunner_endpoint,
                "apprunner",
                "application/x-amz-json-1.0",
                &target,
                body,
            )
            .await
    }

    async fn resolve_image_identifier(&self, deployment: &Deployment) -> Result<String, ApiError> {
        let build = if let Some(build_id) = deployment.build_id {
            self.store
                .get_build(build_id)
                .await?
                .ok_or_else(|| ApiError::NotFound(format!("Build '{build_id}' not found")))?
        } else {
            self.store
                .list_builds_by_project(deployment.project_id)
                .await?
                .into_iter()
                .find(|b| {
                    b.status == BuildStatus::Succeeded
                        && b.commit_sha == deployment.commit_sha
                        && b.image_digest.is_some()
                })
                .ok_or_else(|| {
                    ApiError::BadRequest(format!(
                        "No succeeded build with ECR image digest found for commit '{}'",
                        deployment.commit_sha
                    ))
                })?
        };

        if build.project_id != deployment.project_id {
            return Err(ApiError::BadRequest(format!(
                "Build '{}' does not belong to project '{}'",
                build.id, deployment.project_id
            )));
        }

        let digest = build
            .image_digest
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .ok_or_else(|| {
                ApiError::BadRequest(format!(
                    "Build '{}' does not have a published ECR image digest",
                    build.id
                ))
            })?;

        if digest.starts_with("sha256:") {
            Ok(format!("{}@{digest}", self.config.ecr_repository_url))
        } else if digest.contains("@sha256:") {
            Ok(digest.to_string())
        } else {
            Err(ApiError::BadRequest(format!(
                "Build '{}' image digest '{}' is not an immutable sha256 digest",
                build.id, digest
            )))
        }
    }

    async fn load_env_map(
        &self,
        project_id: Uuid,
        environment: &str,
    ) -> Result<BTreeMap<String, String>, ApiError> {
        let vars = self.store.list_env_vars(project_id, environment).await?;
        Ok(vars.into_iter().map(|v| (v.key, v.value)).collect())
    }

    fn build_source_configuration(
        &self,
        image_identifier: &str,
        env_vars: &BTreeMap<String, String>,
    ) -> Value {
        json!({
            "AuthenticationConfiguration": {
                "AccessRoleArn": self.config.ecr_access_role_arn,
            },
            "AutoDeploymentsEnabled": false,
            "ImageRepository": {
                "ImageIdentifier": image_identifier,
                "ImageRepositoryType": "ECR",
                "ImageConfiguration": {
                    "Port": self.config.port,
                    "RuntimeEnvironmentVariables": env_vars,
                }
            }
        })
    }

    async fn find_service_by_name(&self, service_name: &str) -> Result<Option<String>, ApiError> {
        let mut next_token: Option<String> = None;

        for _ in 0..20 {
            let payload = match &next_token {
                Some(token) => json!({ "NextToken": token }),
                None => json!({}),
            };
            let resp = self.apprunner_rpc("ListServices", &payload).await?;

            if let Some(list) = resp.get("ServiceSummaryList").and_then(|v| v.as_array()) {
                for svc in list {
                    let name = svc.get("ServiceName").and_then(|v| v.as_str());
                    let arn = svc.get("ServiceArn").and_then(|v| v.as_str());
                    let status = svc.get("Status").and_then(|v| v.as_str()).unwrap_or("");
                    if name == Some(service_name)
                        && status != "DELETED"
                        && let Some(arn) = arn
                    {
                        return Ok(Some(arn.to_string()));
                    }
                }
            }

            next_token = resp
                .get("NextToken")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string);
            if next_token.is_none() {
                break;
            }
        }

        Ok(None)
    }

    async fn wait_for_service_running(&self, service_arn: &str) -> Result<String, ApiError> {
        let deadline = Instant::now() + self.config.deploy_timeout;

        loop {
            let resp = self
                .apprunner_rpc("DescribeService", &json!({ "ServiceArn": service_arn }))
                .await?;
            let service = resp.get("Service").ok_or_else(|| {
                ApiError::Internal(format!(
                    "App Runner DescribeService response missing 'Service' for '{service_arn}'"
                ))
            })?;

            let status = service
                .get("Status")
                .and_then(|v| v.as_str())
                .unwrap_or("UNKNOWN");

            match status {
                "RUNNING" => {
                    let raw_url = service
                        .get("ServiceUrl")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            ApiError::Internal(format!(
                                "App Runner service '{service_arn}' is RUNNING without ServiceUrl"
                            ))
                        })?;
                    return Ok(normalize_service_url(raw_url));
                }
                "CREATE_FAILED" | "DELETE_FAILED" | "DELETED" => {
                    return Err(ApiError::Internal(format!(
                        "App Runner service '{service_arn}' entered terminal status '{status}'"
                    )));
                }
                _ => {}
            }

            if Instant::now() >= deadline {
                return Err(ApiError::Internal(format!(
                    "Timed out waiting for App Runner service '{service_arn}' to reach RUNNING (last status: {status})"
                )));
            }

            tokio::time::sleep(self.config.poll_interval).await;
        }
    }
}

impl RuntimeAdapter for AppRunnerRuntimeAdapter {
    fn deploy(&self, deployment: &Deployment) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
        let adapter = self.clone();
        let deployment = deployment.clone();
        Box::pin(async move {
            let image_identifier = adapter.resolve_image_identifier(&deployment).await?;
            let env_vars = adapter
                .load_env_map(deployment.project_id, &deployment.environment)
                .await?;
            let service_name =
                apprunner_service_name(deployment.project_id, &deployment.environment);
            let source_config = adapter.build_source_configuration(&image_identifier, &env_vars);

            let resp =
                if let Some(service_arn) = adapter.find_service_by_name(&service_name).await? {
                    let mut payload = json!({
                        "ServiceArn": service_arn,
                        "SourceConfiguration": source_config,
                    });
                    if let Some(scaling_arn) = &adapter.config.auto_scaling_configuration_arn {
                        payload["AutoScalingConfigurationArn"] = Value::String(scaling_arn.clone());
                    }
                    adapter.apprunner_rpc("UpdateService", &payload).await?
                } else {
                    let mut payload = json!({
                        "ServiceName": service_name,
                        "SourceConfiguration": source_config,
                        "InstanceConfiguration": {
                            "Cpu": "256",
                            "Memory": "512",
                        },
                        "HealthCheckConfiguration": {
                            "Protocol": "HTTP",
                            "Path": adapter.config.health_check_path,
                        },
                    });
                    if let Some(scaling_arn) = &adapter.config.auto_scaling_configuration_arn {
                        payload["AutoScalingConfigurationArn"] = Value::String(scaling_arn.clone());
                    }
                    adapter.apprunner_rpc("CreateService", &payload).await?
                };

            let service_arn = resp
                .get("Service")
                .and_then(|s| s.get("ServiceArn"))
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    ApiError::Internal("App Runner response missing Service.ServiceArn".to_string())
                })?
                .to_string();

            let live_url = adapter.wait_for_service_running(&service_arn).await?;
            Ok(Some(live_url))
        })
    }

    fn check_health(&self, deployment: &Deployment) -> BoxFuture<'_, Result<bool, ApiError>> {
        let adapter = self.clone();
        let target_url = deployment.target_url.clone();
        Box::pin(async move {
            let Some(base_url) = target_url else {
                return Ok(false);
            };
            let health_url = format!(
                "{}{}",
                base_url.trim_end_matches('/'),
                adapter.config.health_check_path
            );

            let attempts = adapter.config.health_check_retries.max(1);
            for attempt in 0..attempts {
                if let Ok(resp) = adapter
                    .http
                    .get(&health_url)
                    .timeout(Duration::from_secs(10))
                    .send()
                    .await
                    && resp.status().is_success()
                {
                    return Ok(true);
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
                return Ok(());
            };

            let image_identifier = adapter.resolve_image_identifier(&prev).await?;
            let env_vars = adapter
                .load_env_map(prev.project_id, &prev.environment)
                .await?;
            let service_name = apprunner_service_name(failed.project_id, &failed.environment);
            let service_arn = adapter
                .find_service_by_name(&service_name)
                .await?
                .ok_or_else(|| {
                    ApiError::Internal(format!(
                        "Cannot rollback: App Runner service '{service_name}' not found"
                    ))
                })?;

            let source_config = adapter.build_source_configuration(&image_identifier, &env_vars);
            adapter
                .apprunner_rpc(
                    "UpdateService",
                    &json!({
                        "ServiceArn": service_arn,
                        "SourceConfiguration": source_config,
                    }),
                )
                .await?;

            adapter.wait_for_service_running(&service_arn).await?;
            Ok(())
        })
    }
}

fn normalize_service_url(raw: &str) -> String {
    if raw.starts_with("http://") || raw.starts_with("https://") {
        raw.trim_end_matches('/').to_string()
    } else {
        format!("https://{}", raw.trim_end_matches('/'))
    }
}

fn parse_region_from_ecr_url(url: &str) -> Option<String> {
    let parts: Vec<&str> = url.trim().split('/').next()?.split('.').collect();
    (parts.len() >= 5 && parts[1] == "dkr" && parts[2] == "ecr").then(|| parts[3].to_string())
}
