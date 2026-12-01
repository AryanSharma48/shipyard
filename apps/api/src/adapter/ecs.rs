use crate::adapter::RuntimeAdapter;
use crate::aws::{AwsCredentials, AwsSigV4Client, SigV4Request, non_empty_env};
use crate::error::ApiError;
use crate::models::{BuildStatus, Deployment};
use crate::store::{BoxFuture, ProjectStore};
use chrono::Utc;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, RwLock};
use uuid::Uuid;

const ECR_MAX_NON_ACTIVE_PER_PROJECT: usize = 5;
const ECR_MAX_TOTAL_IMAGES: usize = 25;

#[derive(Debug, Clone)]
pub struct EcsConfig {
    pub cluster_name: String,
    pub ecr_repository_url: String,
    pub task_execution_role_arn: String,
    pub subnets: Vec<String>,
    pub security_group_id: String,
    pub log_group_name: String,
    pub public_base_url: String,
    pub ecs_endpoint: String,
    pub ec2_endpoint: String,
    pub ecr_endpoint: String,
    pub port: u16,
    pub health_check_path: String,
    pub poll_interval: Duration,
    pub deploy_timeout: Duration,
    pub health_check_retries: u32,
    pub health_check_retry_delay: Duration,
    pub idle_timeout: Duration,
}

impl EcsConfig {
    pub fn for_region(
        region: &str,
        cluster_name: impl Into<String>,
        ecr_repository_url: impl Into<String>,
        task_execution_role_arn: impl Into<String>,
        subnets: Vec<String>,
        security_group_id: impl Into<String>,
    ) -> Self {
        Self {
            cluster_name: cluster_name.into(),
            ecr_repository_url: ecr_repository_url.into(),
            task_execution_role_arn: task_execution_role_arn.into(),
            subnets,
            security_group_id: security_group_id.into(),
            log_group_name: "/ecs/shipyard-apps".to_string(),
            public_base_url: "http://127.0.0.1:3000".to_string(),
            ecs_endpoint: format!("https://ecs.{region}.amazonaws.com/"),
            ec2_endpoint: format!("https://ec2.{region}.amazonaws.com/"),
            ecr_endpoint: format!("https://api.ecr.{region}.amazonaws.com/"),
            port: 3000,
            health_check_path: "/health".to_string(),
            poll_interval: Duration::from_secs(5),
            deploy_timeout: Duration::from_secs(300),
            health_check_retries: 5,
            health_check_retry_delay: Duration::from_secs(2),
            idle_timeout: Duration::from_secs(900),
        }
    }
}

/// Deterministic ECS service & task family name (<= 40 chars) scoped to `(project_id, environment)`.
pub fn ecs_service_name(project_id: Uuid, environment: &str) -> String {
    let hex = project_id.simple().to_string();
    let short_id = &hex[..8];
    let sanitized_env = slugify_part(environment);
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

pub fn slugify_project_name(name: &str) -> String {
    slugify_part(name)
}

fn slugify_part(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

#[derive(Debug, Clone)]
struct ActiveRoute {
    upstream_url: Option<String>,
    last_request_at: Instant,
    sleeping: bool,
}

type WakeLockMap = HashMap<(Uuid, String), Arc<Mutex<()>>>;

/// Amazon ECS on Fargate Spot deployment adapter with 15-min scale-to-zero (`PRD.md § 2.2`, `PRD.md § 6 Milestone 4`).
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

        Ok(Self {
            aws,
            http: reqwest::Client::new(),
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

    async fn ecs_rpc(&self, action: &str, body: &Value) -> Result<Value, ApiError> {
        let target = format!("AmazonEC2ContainerServiceV20141113.{action}");
        self.aws
            .post_json_rpc(
                &self.config.ecs_endpoint,
                "ecs",
                "application/x-amz-json-1.1",
                &target,
                body,
            )
            .await
    }

    fn ecr_repository_name(&self) -> &str {
        self.config
            .ecr_repository_url
            .rsplit('/')
            .next()
            .unwrap_or(&self.config.ecr_repository_url)
    }

    async fn ecr_rpc(&self, action: &str, body: &Value) -> Result<Value, ApiError> {
        let target = format!("AmazonEC2ContainerRegistry_V20150921.{action}");
        self.aws
            .post_json_rpc(
                &self.config.ecr_endpoint,
                "ecr",
                "application/x-amz-json-1.1",
                &target,
                body,
            )
            .await
    }

    async fn resolve_eni_public_ip(&self, eni_id: &str) -> Result<Option<String>, ApiError> {
        let form = format!(
            "Action=DescribeNetworkInterfaces&NetworkInterfaceId.1={eni_id}&Version=2016-11-15"
        );
        let sigv4_req = SigV4Request {
            method: "POST",
            url: &self.config.ec2_endpoint,
            service: "ec2",
            content_type: "application/x-www-form-urlencoded; charset=utf-8",
            target: None,
            body: form.as_bytes(),
        };
        let headers = self.aws.sign_headers(&sigv4_req, Utc::now())?;
        let resp = self
            .http
            .post(&self.config.ec2_endpoint)
            .headers(headers)
            .body(form)
            .send()
            .await
            .map_err(|err| ApiError::Internal(format!("AWS ec2 HTTP request failed: {err}")))?;

        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(ApiError::Internal(format!(
                "AWS ec2 DescribeNetworkInterfaces returned HTTP {status}: {text}"
            )));
        }

        Ok(extract_xml_tag(&text, "publicIp"))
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

    async fn register_task_definition(
        &self,
        service_name: &str,
        image_identifier: &str,
        env_vars: &BTreeMap<String, String>,
    ) -> Result<String, ApiError> {
        let env_list: Vec<Value> = env_vars
            .iter()
            .map(|(k, v)| json!({ "name": k, "value": v }))
            .collect();

        let resp = self
            .ecs_rpc(
                "RegisterTaskDefinition",
                &json!({
                    "family": service_name,
                    "networkMode": "awsvpc",
                    "requiresCompatibilities": ["FARGATE"],
                    "cpu": "256",
                    "memory": "512",
                    "executionRoleArn": self.config.task_execution_role_arn,
                    "containerDefinitions": [{
                        "name": "app",
                        "image": image_identifier,
                        "essential": true,
                        "portMappings": [{
                            "containerPort": self.config.port,
                            "hostPort": self.config.port,
                            "protocol": "tcp",
                        }],
                        "environment": env_list,
                        "logConfiguration": {
                            "logDriver": "awslogs",
                            "options": {
                                "awslogs-group": self.config.log_group_name,
                                "awslogs-region": self.aws.region(),
                                "awslogs-stream-prefix": service_name,
                            }
                        }
                    }]
                }),
            )
            .await?;

        resp.get("taskDefinition")
            .and_then(|td| td.get("taskDefinitionArn"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .ok_or_else(|| {
                ApiError::Internal(
                    "ECS RegisterTaskDefinition response missing taskDefinition.taskDefinitionArn"
                        .to_string(),
                )
            })
    }

    async fn describe_active_service(&self, service_name: &str) -> Result<Option<Value>, ApiError> {
        let resp = self
            .ecs_rpc(
                "DescribeServices",
                &json!({
                    "cluster": self.config.cluster_name,
                    "services": [service_name],
                }),
            )
            .await?;

        let service = resp
            .get("services")
            .and_then(|v| v.as_array())
            .and_then(|arr| {
                arr.iter().find(|svc| {
                    svc.get("serviceName").and_then(|n| n.as_str()) == Some(service_name)
                        && svc.get("status").and_then(|s| s.as_str()) == Some("ACTIVE")
                })
            })
            .cloned();

        Ok(service)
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
        let env_map: BTreeMap<String, String> =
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
            },
        );

        Ok(upstream)
    }

    async fn wait_for_service_public_ip(
        &self,
        service_name: &str,
        expected_task_def_arn: Option<&str>,
    ) -> Result<String, ApiError> {
        let deadline = Instant::now() + self.config.deploy_timeout;

        loop {
            let list_resp = self
                .ecs_rpc(
                    "ListTasks",
                    &json!({
                        "cluster": self.config.cluster_name,
                        "serviceName": service_name,
                        "desiredStatus": "RUNNING",
                    }),
                )
                .await?;

            let task_arns: Vec<Value> = list_resp
                .get("taskArns")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();

            if !task_arns.is_empty() {
                let desc_resp = self
                    .ecs_rpc(
                        "DescribeTasks",
                        &json!({
                            "cluster": self.config.cluster_name,
                            "tasks": task_arns,
                        }),
                    )
                    .await?;

                if let Some(tasks) = desc_resp.get("tasks").and_then(|v| v.as_array()) {
                    for task in tasks {
                        let status = task
                            .get("lastStatus")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let task_def = task.get("taskDefinitionArn").and_then(|v| v.as_str());
                        if status == "RUNNING"
                            && expected_task_def_arn.is_none_or(|exp| task_def == Some(exp))
                            && let Some(eni_id) = extract_task_eni_id(task)
                            && let Some(public_ip) = self.resolve_eni_public_ip(&eni_id).await?
                        {
                            return Ok(public_ip);
                        }
                    }
                }
            }

            if Instant::now() >= deadline {
                return Err(ApiError::Internal(format!(
                    "Timed out waiting for running Fargate task IP for ECS service '{service_name}'"
                )));
            }

            tokio::time::sleep(self.config.poll_interval).await;
        }
    }

    async fn list_running_service_names(&self) -> Result<Vec<String>, ApiError> {
        let mut service_arns = Vec::new();
        let mut next_token: Option<String> = None;

        for _ in 0..20 {
            let mut payload = json!({ "cluster": self.config.cluster_name });
            if let Some(token) = &next_token {
                payload["nextToken"] = Value::String(token.clone());
            }
            let list_resp = self.ecs_rpc("ListServices", &payload).await?;

            if let Some(arns) = list_resp.get("serviceArns").and_then(|v| v.as_array()) {
                for arn in arns.iter().filter_map(|v| v.as_str()) {
                    service_arns.push(arn.to_string());
                }
            }

            next_token = list_resp
                .get("nextToken")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string);
            if next_token.is_none() {
                break;
            }
        }

        let mut running = Vec::new();
        for chunk in service_arns.chunks(10) {
            let desc_resp = self
                .ecs_rpc(
                    "DescribeServices",
                    &json!({
                        "cluster": self.config.cluster_name,
                        "services": chunk,
                    }),
                )
                .await?;

            let Some(services) = desc_resp.get("services").and_then(|v| v.as_array()) else {
                continue;
            };

            for svc in services {
                let status = svc.get("status").and_then(|v| v.as_str()).unwrap_or("");
                let desired = svc
                    .get("desiredCount")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let service_name = svc.get("serviceName").and_then(|v| v.as_str()).or_else(|| {
                    svc.get("serviceArn")
                        .and_then(|v| v.as_str())
                        .and_then(|arn| arn.rsplit('/').next())
                });

                if status == "ACTIVE"
                    && desired > 0
                    && let Some(name) = service_name
                {
                    running.push(name.to_string());
                }
            }
        }

        Ok(running)
    }

    async fn tag_active_ecr_image(
        &self,
        project_id: Uuid,
        image_digest: &str,
    ) -> Result<(), ApiError> {
        let repo_name = self.ecr_repository_name();
        let active_tag = format!("active-{}", project_id.simple());

        let resp = self
            .ecr_rpc(
                "BatchGetImage",
                &json!({
                    "repositoryName": repo_name,
                    "imageIds": [{ "imageDigest": image_digest }],
                }),
            )
            .await?;

        let manifest = resp
            .pointer("/images/0/imageManifest")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                ApiError::Internal(format!(
                    "ECR BatchGetImage returned no manifest for '{repo_name}@{image_digest}'"
                ))
            })?;

        let mut put_payload = json!({
            "repositoryName": repo_name,
            "imageManifest": manifest,
            "imageTag": active_tag,
        });
        if let Some(media_type) = resp
            .pointer("/images/0/imageManifestMediaType")
            .and_then(|v| v.as_str())
        {
            put_payload["imageManifestMediaType"] = Value::String(media_type.to_string());
        }

        match self.ecr_rpc("PutImage", &put_payload).await {
            Ok(_) => Ok(()),
            // PutImage returns ImageAlreadyExistsException if this digest already holds the tag.
            Err(ApiError::Internal(msg)) if msg.contains("ImageAlreadyExistsException") => Ok(()),
            Err(err) => Err(err),
        }
    }

    async fn prune_ecr_images(&self) -> Result<usize, ApiError> {
        struct EcrImageEntry {
            digest: String,
            tags: Vec<String>,
            pushed_at: f64,
        }

        let repo_name = self.ecr_repository_name();
        let mut by_digest: HashMap<String, EcrImageEntry> = HashMap::new();
        let mut next_token: Option<String> = None;

        for _ in 0..20 {
            let mut payload = json!({ "repositoryName": repo_name });
            if let Some(token) = &next_token {
                payload["nextToken"] = Value::String(token.clone());
            }
            let resp = self.ecr_rpc("DescribeImages", &payload).await?;

            if let Some(details) = resp.get("imageDetails").and_then(|v| v.as_array()) {
                for item in details {
                    let Some(digest) = item
                        .get("imageDigest")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|d| !d.is_empty())
                    else {
                        continue;
                    };
                    let tags = item
                        .get("imageTags")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|t| t.as_str().map(str::to_string))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    let pushed_at = item
                        .get("imagePushedAt")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);

                    by_digest
                        .entry(digest.to_string())
                        .or_insert(EcrImageEntry {
                            digest: digest.to_string(),
                            tags,
                            pushed_at,
                        });
                }
            }

            next_token = resp
                .get("nextToken")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string);
            if next_token.is_none() {
                break;
            }
        }

        let mut active_count = 0usize;
        let mut per_project: HashMap<String, Vec<EcrImageEntry>> = HashMap::new();

        for entry in by_digest.into_values() {
            if entry.tags.iter().any(|t| t.starts_with("active-")) {
                active_count += 1;
                continue;
            }
            let project_key = entry
                .tags
                .iter()
                .find_map(|t| t.split_once('-').map(|(prefix, _)| prefix.to_string()))
                .unwrap_or_default();
            per_project.entry(project_key).or_default().push(entry);
        }

        let mut to_delete: Vec<String> = Vec::new();
        let mut surviving_non_active: Vec<EcrImageEntry> = Vec::new();

        // Pass 1: Keep at most 5 newest non-active images per project.
        for mut group in per_project.into_values() {
            group.sort_by(|a, b| {
                b.pushed_at
                    .total_cmp(&a.pushed_at)
                    .then_with(|| a.digest.cmp(&b.digest))
            });
            for (idx, entry) in group.into_iter().enumerate() {
                if idx < ECR_MAX_NON_ACTIVE_PER_PROJECT {
                    surviving_non_active.push(entry);
                } else {
                    to_delete.push(entry.digest);
                }
            }
        }

        // Pass 2: Enforce 25 total images by evicting oldest non-active images bottom-up.
        let remaining_slots = ECR_MAX_TOTAL_IMAGES.saturating_sub(active_count);
        surviving_non_active.sort_by(|a, b| {
            b.pushed_at
                .total_cmp(&a.pushed_at)
                .then_with(|| a.digest.cmp(&b.digest))
        });
        for entry in surviving_non_active.into_iter().skip(remaining_slots) {
            to_delete.push(entry.digest);
        }

        let deleted_count = to_delete.len();
        for chunk in to_delete.chunks(100) {
            let image_ids: Vec<Value> = chunk
                .iter()
                .map(|digest| json!({ "imageDigest": digest }))
                .collect();
            self.ecr_rpc(
                "BatchDeleteImage",
                &json!({
                    "repositoryName": repo_name,
                    "imageIds": image_ids,
                }),
            )
            .await?;
        }

        Ok(deleted_count)
    }

    async fn promote_and_prune(&self, deployment: &Deployment) -> Result<(), ApiError> {
        let image_identifier = self.resolve_image_identifier(deployment).await?;
        let digest = image_identifier
            .rsplit_once('@')
            .map(|(_, d)| d)
            .ok_or_else(|| {
                ApiError::BadRequest(format!(
                    "Resolved image identifier '{image_identifier}' is missing sha256 digest"
                ))
            })?;

        self.tag_active_ecr_image(deployment.project_id, digest)
            .await?;
        self.prune_ecr_images().await?;
        Ok(())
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

            Ok(Some(format!(
                "{}/apps/{project_slug}/",
                adapter.config.public_base_url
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
            let health_url = format!(
                "{}{}",
                base.trim_end_matches('/'),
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
                    .remove(&(failed.project_id, failed.environment));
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

            adapter.routes.write().await.insert(
                key,
                ActiveRoute {
                    upstream_url: Some(upstream.clone()),
                    last_request_at: Instant::now(),
                    sleeping: false,
                },
            );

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
                    Ok(_) => put_to_sleep += 1,
                    Err(err) => {
                        eprintln!(
                            "Failed to scale ECS service '{service_name}' to 0 during shutdown: {err}"
                        );
                    }
                }
            }

            let mut routes = adapter.routes.write().await;
            for route in routes.values_mut() {
                route.sleeping = true;
                route.upstream_url = None;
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
                            },
                        );
                        synced += 1;
                    }
                }
            }

            Ok(synced)
        })
    }
}

fn extract_task_eni_id(task: &Value) -> Option<String> {
    let attachments = task.get("attachments")?.as_array()?;
    for att in attachments {
        if let Some(details) = att.get("details").and_then(|v| v.as_array()) {
            for detail in details {
                if detail.get("name").and_then(|v| v.as_str()) == Some("networkInterfaceId")
                    && let Some(val) = detail.get("value").and_then(|v| v.as_str())
                {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    let val = xml[start..end].trim();
    (!val.is_empty()).then(|| val.to_string())
}

fn parse_region_from_ecr_url(url: &str) -> Option<String> {
    let parts: Vec<&str> = url.trim().split('/').next()?.split('.').collect();
    (parts.len() >= 5 && parts[1] == "dkr" && parts[2] == "ecr").then(|| parts[3].to_string())
}
