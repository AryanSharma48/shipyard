use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, Request, StatusCode},
    routing::{get, post},
};
use chrono::Utc;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use shipyard_api::adapter::{EcsConfig, EcsFargateRuntimeAdapter, RuntimeAdapter};
use shipyard_api::aws::{AwsCredentials, AwsSigV4Client};
use shipyard_api::models::{Build, BuildStatus, DeploymentStatus, Project};
use shipyard_api::store::{MemoryProjectStore, ProjectStore};
use shipyard_api::{AppState, create_app, orchestrator};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Clone)]
struct MockEcsServiceRecord {
    service_name: String,
    service_arn: String,
    task_def_arn: String,
    desired_count: u64,
    status: String,
}

#[derive(Clone)]
struct MockEcrImage {
    digest: String,
    tags: Vec<String>,
    pushed_at: f64,
    manifest: String,
}

impl MockEcrImage {
    fn new(digest: impl Into<String>, tags: Vec<String>, pushed_at: f64) -> Self {
        let digest = digest.into();
        let manifest = json!({ "schemaVersion": 2, "digest": digest }).to_string();
        Self {
            digest,
            tags,
            pushed_at,
            manifest,
        }
    }
}

#[derive(Clone)]
struct MockEcsState {
    health_ok: Arc<AtomicBool>,
    task_defs: Arc<Mutex<Vec<Value>>>,
    services: Arc<Mutex<HashMap<String, MockEcsServiceRecord>>>,
    create_calls: Arc<Mutex<Vec<Value>>>,
    update_calls: Arc<Mutex<Vec<Value>>>,
    ecr_images: Arc<Mutex<HashMap<String, MockEcrImage>>>,
    ecr_deleted_digests: Arc<Mutex<Vec<String>>>,
}

impl MockEcsState {
    fn new() -> Self {
        Self {
            health_ok: Arc::new(AtomicBool::new(true)),
            task_defs: Arc::new(Mutex::new(Vec::new())),
            services: Arc::new(Mutex::new(HashMap::new())),
            create_calls: Arc::new(Mutex::new(Vec::new())),
            update_calls: Arc::new(Mutex::new(Vec::new())),
            ecr_images: Arc::new(Mutex::new(HashMap::new())),
            ecr_deleted_digests: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

async fn mock_health_endpoint(State(state): State<MockEcsState>) -> StatusCode {
    if state.health_ok.load(Ordering::SeqCst) {
        StatusCode::OK
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    }
}

async fn mock_hello_endpoint() -> &'static str {
    "hello-from-fargate-spot"
}

async fn mock_ec2_query() -> (StatusCode, &'static str) {
    (
        StatusCode::OK,
        "<DescribeNetworkInterfacesResponse><networkInterfaceSet><item><association><publicIp>127.0.0.1</publicIp></association></item></networkInterfaceSet></DescribeNetworkInterfacesResponse>",
    )
}

async fn mock_ecs_rpc(
    State(state): State<MockEcsState>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> (StatusCode, Json<Value>) {
    let body: Value = match serde_json::from_slice(&raw_body) {
        Ok(val) => val,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "message": format!("Invalid JSON body: {err}") })),
            );
        }
    };

    let target = headers
        .get("x-amz-target")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    match target {
        "AmazonEC2ContainerServiceV20141113.RegisterTaskDefinition" => {
            let mut defs = state.task_defs.lock().await;
            let rev = defs.len() + 1;
            let family = body
                .get("family")
                .and_then(|v| v.as_str())
                .unwrap_or("shipyard-task");
            let arn =
                format!("arn:aws:ecs:ap-southeast-2:123456789012:task-definition/{family}:{rev}");
            defs.push(body);
            (
                StatusCode::OK,
                Json(json!({ "taskDefinition": { "taskDefinitionArn": arn } })),
            )
        }
        "AmazonEC2ContainerServiceV20141113.ListServices" => {
            let services = state.services.lock().await;
            let arns: Vec<Value> = services
                .values()
                .map(|svc| Value::String(svc.service_arn.clone()))
                .collect();
            (StatusCode::OK, Json(json!({ "serviceArns": arns })))
        }
        "AmazonEC2ContainerServiceV20141113.DescribeServices" => {
            let services = state.services.lock().await;
            let requested = body
                .get("services")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let list: Vec<Value> = requested
                .iter()
                .filter_map(|id| id.as_str())
                .filter_map(|id| {
                    services
                        .values()
                        .find(|svc| svc.service_name == id || svc.service_arn == id)
                })
                .map(|svc| {
                    json!({
                        "serviceName": svc.service_name,
                        "serviceArn": svc.service_arn,
                        "taskDefinition": svc.task_def_arn,
                        "desiredCount": svc.desired_count,
                        "status": svc.status,
                    })
                })
                .collect();
            (StatusCode::OK, Json(json!({ "services": list })))
        }
        "AmazonEC2ContainerServiceV20141113.CreateService" => {
            state.create_calls.lock().await.push(body.clone());
            let service_name = body
                .get("serviceName")
                .and_then(|v| v.as_str())
                .unwrap_or("shipyard-svc")
                .to_string();
            let service_arn = format!(
                "arn:aws:ecs:ap-southeast-2:123456789012:service/shipyard-cluster/{service_name}"
            );
            let task_def_arn = body
                .get("taskDefinition")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let desired_count = body
                .get("desiredCount")
                .and_then(|v| v.as_u64())
                .unwrap_or(1);

            let record = MockEcsServiceRecord {
                service_name: service_name.clone(),
                service_arn: service_arn.clone(),
                task_def_arn: task_def_arn.clone(),
                desired_count,
                status: "ACTIVE".to_string(),
            };
            state
                .services
                .lock()
                .await
                .insert(service_name.clone(), record);
            (
                StatusCode::OK,
                Json(json!({
                    "service": {
                        "serviceName": service_name,
                        "serviceArn": service_arn,
                        "taskDefinition": task_def_arn,
                        "desiredCount": desired_count,
                        "status": "ACTIVE",
                    }
                })),
            )
        }
        "AmazonEC2ContainerServiceV20141113.UpdateService" => {
            state.update_calls.lock().await.push(body.clone());
            let service_name = body
                .get("service")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let mut services = state.services.lock().await;
            let Some(svc) = services.get_mut(&service_name) else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "message": "Service not found" })),
                );
            };
            if let Some(td) = body.get("taskDefinition").and_then(|v| v.as_str()) {
                svc.task_def_arn = td.to_string();
            }
            if let Some(desired) = body.get("desiredCount").and_then(|v| v.as_u64()) {
                svc.desired_count = desired;
            }
            (
                StatusCode::OK,
                Json(json!({
                    "service": {
                        "serviceName": svc.service_name,
                        "serviceArn": svc.service_arn,
                        "taskDefinition": svc.task_def_arn,
                        "desiredCount": svc.desired_count,
                        "status": svc.status,
                    }
                })),
            )
        }
        "AmazonEC2ContainerServiceV20141113.ListTasks" => {
            let service_name = body
                .get("serviceName")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let services = state.services.lock().await;
            let arns = match services.get(service_name) {
                Some(svc) if svc.desired_count > 0 => {
                    vec![json!(format!(
                        "arn:aws:ecs:ap-southeast-2:123456789012:task/shipyard-cluster/{service_name}"
                    ))]
                }
                _ => Vec::new(),
            };
            (StatusCode::OK, Json(json!({ "taskArns": arns })))
        }
        "AmazonEC2ContainerServiceV20141113.DescribeTasks" => {
            let services = state.services.lock().await;
            let req_task_arn = body
                .get("tasks")
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let svc_name = req_task_arn.rsplit('/').next().unwrap_or("");
            let task_def = services
                .get(svc_name)
                .map(|s| s.task_def_arn.clone())
                .unwrap_or_default();
            (
                StatusCode::OK,
                Json(json!({
                    "tasks": [{
                        "taskArn": req_task_arn,
                        "taskDefinitionArn": task_def,
                        "lastStatus": "RUNNING",
                        "attachments": [{
                            "details": [{
                                "name": "networkInterfaceId",
                                "value": "eni-0abc1234",
                            }]
                        }]
                    }]
                })),
            )
        }
        other => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "message": format!("Unsupported target '{other}'") })),
        ),
    }
}

async fn mock_ecr_rpc(
    State(state): State<MockEcsState>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> (StatusCode, Json<Value>) {
    let body: Value = match serde_json::from_slice(&raw_body) {
        Ok(val) => val,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "message": format!("Invalid JSON body: {err}") })),
            );
        }
    };

    let target = headers
        .get("x-amz-target")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    match target {
        "AmazonEC2ContainerRegistry_V20150921.BatchGetImage" => {
            let digest = body
                .pointer("/imageIds/0/imageDigest")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if digest.is_empty() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "message": "Missing imageDigest" })),
                );
            }
            let mut images = state.ecr_images.lock().await;
            let entry = images
                .entry(digest.clone())
                .or_insert_with(|| MockEcrImage::new(digest.clone(), Vec::new(), 1000.0))
                .clone();
            (
                StatusCode::OK,
                Json(json!({
                    "images": [{
                        "imageId": { "imageDigest": entry.digest },
                        "imageManifest": entry.manifest,
                        "imageManifestMediaType": "application/vnd.docker.distribution.manifest.v2+json",
                    }],
                    "failures": []
                })),
            )
        }
        "AmazonEC2ContainerRegistry_V20150921.PutImage" => {
            let manifest = body
                .get("imageManifest")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let tag = body
                .get("imageTag")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let parsed_digest = serde_json::from_str::<Value>(manifest)
                .ok()
                .and_then(|v| v.get("digest").and_then(|d| d.as_str()).map(str::to_string));

            let mut images = state.ecr_images.lock().await;
            let target_digest = parsed_digest.or_else(|| {
                images
                    .values()
                    .find(|img| img.manifest == manifest)
                    .map(|img| img.digest.clone())
            });
            let Some(digest) = target_digest else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "message": "Unknown manifest in PutImage" })),
                );
            };

            if images
                .get(&digest)
                .is_some_and(|img| img.tags.iter().any(|t| t == &tag))
            {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "__type": "ImageAlreadyExistsException",
                        "message": "The image with the specified tag already exists"
                    })),
                );
            }

            for img in images.values_mut() {
                img.tags.retain(|t| t != &tag);
            }
            if let Some(img) = images.get_mut(&digest) {
                img.tags.push(tag.clone());
            }

            (
                StatusCode::OK,
                Json(json!({
                    "image": {
                        "imageId": {
                            "imageDigest": digest,
                            "imageTag": tag,
                        }
                    }
                })),
            )
        }
        "AmazonEC2ContainerRegistry_V20150921.DescribeImages" => {
            let images = state.ecr_images.lock().await;
            let details: Vec<Value> = images
                .values()
                .map(|img| {
                    json!({
                        "imageDigest": img.digest,
                        "imageTags": img.tags,
                        "imagePushedAt": img.pushed_at,
                    })
                })
                .collect();
            (StatusCode::OK, Json(json!({ "imageDetails": details })))
        }
        "AmazonEC2ContainerRegistry_V20150921.BatchDeleteImage" => {
            let requested = body
                .get("imageIds")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let mut images = state.ecr_images.lock().await;
            let mut deleted_log = state.ecr_deleted_digests.lock().await;
            let mut deleted_ids = Vec::new();
            for item in requested {
                if let Some(digest) = item.get("imageDigest").and_then(|v| v.as_str())
                    && images.remove(digest).is_some()
                {
                    deleted_log.push(digest.to_string());
                    deleted_ids.push(json!({ "imageDigest": digest }));
                }
            }
            (
                StatusCode::OK,
                Json(json!({ "imageIds": deleted_ids, "failures": [] })),
            )
        }
        other => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "message": format!("Unsupported ECR target '{other}'") })),
        ),
    }
}

async fn start_mock_ecs_server() -> (u16, String, MockEcsState) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    let state = MockEcsState::new();

    let app = Router::new()
        .route("/health", get(mock_health_endpoint))
        .route("/hello", get(mock_hello_endpoint))
        .route("/ec2/", post(mock_ec2_query))
        .route("/ecr/", post(mock_ecr_rpc))
        .route("/", post(mock_ecs_rpc))
        .with_state(state.clone());

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    (addr.port(), base_url, state)
}

fn build_adapter(
    store: Arc<dyn ProjectStore>,
    port: u16,
    mock_endpoint: &str,
    idle_timeout: Duration,
) -> Arc<dyn RuntimeAdapter> {
    let aws = AwsSigV4Client::new(AwsCredentials::new(
        "ap-southeast-2",
        "AKIAIOSFODNN7EXAMPLE",
        "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        None,
    ));
    let config = EcsConfig {
        cluster_name: "shipyard-cluster".to_string(),
        ecr_repository_url: "123456789012.dkr.ecr.ap-southeast-2.amazonaws.com/shipyard-apps"
            .to_string(),
        task_execution_role_arn: "arn:aws:iam::123456789012:role/shipyard-ecs-exec".to_string(),
        subnets: vec!["subnet-111".to_string(), "subnet-222".to_string()],
        security_group_id: "sg-12345".to_string(),
        log_group_name: "/ecs/shipyard-apps".to_string(),
        public_base_url: "https://shipyard-api.ddns.net".to_string(),
        app_domain: None,
        ecs_endpoint: format!("{mock_endpoint}/"),
        ec2_endpoint: format!("{mock_endpoint}/ec2/"),
        ecr_endpoint: format!("{mock_endpoint}/ecr/"),
        port,
        health_check_path: "/health".to_string(),
        poll_interval: Duration::from_millis(10),
        deploy_timeout: Duration::from_secs(5),
        health_check_retries: 2,
        health_check_retry_delay: Duration::from_millis(10),
        idle_timeout,
    };
    Arc::new(EcsFargateRuntimeAdapter::new(aws, store, config).unwrap())
}

async fn seed_project_and_build(
    store: &Arc<dyn ProjectStore>,
    name: &str,
    commit_sha: &str,
    digest: Option<&str>,
) -> (Project, Build) {
    let now = Utc::now();
    let project = Project {
        id: Uuid::new_v4(),
        name: name.to_string(),
        repo_url: format!("https://github.com/acme/{name}"),
        default_branch: "main".to_string(),
        root_dir: None,
        project_mode: shipyard_api::models::ProjectMode::Backend,
        frontend_repo_url: None,
        frontend_root_dir: None,
        frontend_build_output: None,
        backend_root_dir: None,
        strip_api_prefix: false,
        edge_cache_enabled: true,
        eval_gate_enabled: true,
        subdomain: None,
        owner_github_id: None,
        owner_username: None,
        github_installation_id: None,
        created_at: now,
        updated_at: now,
    };
    store.create_project(project.clone()).await.unwrap();

    let build = Build {
        id: Uuid::new_v4(),
        project_id: project.id,
        commit_sha: commit_sha.to_string(),
        branch: "main".to_string(),
        status: BuildStatus::Succeeded,
        build_target: shipyard_api::models::BuildTarget::Backend,
        image_digest: digest.map(str::to_string),
        artifact_prefix: None,
        delivery_id: None,
        created_at: now,
        started_at: Some(now),
        finished_at: Some(now),
        failure_reason: None,
    };
    store.create_build(build.clone()).await.unwrap();

    (project, build)
}

#[tokio::test]
async fn test_ecs_first_deploy_registers_task_with_scoped_env_vars_and_passes_health() {
    let (port, mock_url, mock_state) = start_mock_ecs_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), port, &mock_url, Duration::from_secs(900));

    let (project_a, build_a) =
        seed_project_and_build(&store, "alpha", "sha-alpha-1", Some("sha256:aaa111")).await;
    let (project_b, _) =
        seed_project_and_build(&store, "beta", "sha-beta-1", Some("sha256:bbb222")).await;

    let mut prod_vars = BTreeMap::new();
    prod_vars.insert("APP_MODE".to_string(), "prod".to_string());
    prod_vars.insert("API_SECRET".to_string(), "alpha-secret".to_string());
    store
        .upsert_env_vars(project_a.id, "production", &prod_vars)
        .await
        .unwrap();

    let mut staging_vars = BTreeMap::new();
    staging_vars.insert("STAGING_ONLY".to_string(), "do-not-leak".to_string());
    store
        .upsert_env_vars(project_a.id, "staging", &staging_vars)
        .await
        .unwrap();

    let mut other_proj_vars = BTreeMap::new();
    other_proj_vars.insert("OTHER_SECRET".to_string(), "beta-secret".to_string());
    store
        .upsert_env_vars(project_b.id, "production", &other_proj_vars)
        .await
        .unwrap();

    let deployment = orchestrator::execute_deployment(
        &store,
        &adapter,
        project_a.id,
        &build_a.commit_sha,
        None,
        Some(build_a.id),
        Some("production"),
    )
    .await
    .unwrap();

    assert_eq!(deployment.status, DeploymentStatus::Healthy);
    assert_eq!(
        deployment.target_url.as_deref(),
        Some("https://shipyard-api.ddns.net/apps/alpha/")
    );

    let defs = mock_state.task_defs.lock().await;
    assert_eq!(defs.len(), 1);
    let container = &defs[0]["containerDefinitions"][0];
    assert_eq!(
        container["image"].as_str(),
        Some("123456789012.dkr.ecr.ap-southeast-2.amazonaws.com/shipyard-apps@sha256:aaa111")
    );
    let env_entries = container["environment"].as_array().unwrap();
    assert_eq!(env_entries.len(), 2);
    assert!(
        env_entries
            .iter()
            .any(|e| e["name"] == "APP_MODE" && e["value"] == "prod")
    );
    assert!(
        env_entries
            .iter()
            .any(|e| e["name"] == "API_SECRET" && e["value"] == "alpha-secret")
    );
    assert!(!env_entries.iter().any(|e| e["name"] == "STAGING_ONLY"));
    assert!(!env_entries.iter().any(|e| e["name"] == "OTHER_SECRET"));

    let creates = mock_state.create_calls.lock().await;
    assert_eq!(creates.len(), 1);
    assert_eq!(
        creates[0]["capacityProviderStrategy"][0]["capacityProvider"].as_str(),
        Some("FARGATE_SPOT")
    );
    assert!(mock_state.update_calls.lock().await.is_empty());
}

#[tokio::test]
async fn test_ecs_second_deploy_updates_existing_service() {
    let (port, mock_url, mock_state) = start_mock_ecs_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), port, &mock_url, Duration::from_secs(900));

    let (project, build_v1) =
        seed_project_and_build(&store, "web", "sha-v1", Some("sha256:111111")).await;
    let dep1 = orchestrator::execute_deployment(
        &store,
        &adapter,
        project.id,
        "sha-v1",
        None,
        Some(build_v1.id),
        Some("production"),
    )
    .await
    .unwrap();
    assert_eq!(dep1.status, DeploymentStatus::Healthy);

    let now = Utc::now();
    let build_v2 = Build {
        id: Uuid::new_v4(),
        project_id: project.id,
        commit_sha: "sha-v2".to_string(),
        branch: "main".to_string(),
        status: BuildStatus::Succeeded,
        build_target: shipyard_api::models::BuildTarget::Backend,
        image_digest: Some("sha256:222222".to_string()),
        artifact_prefix: None,
        delivery_id: None,
        created_at: now,
        started_at: Some(now),
        finished_at: Some(now),
        failure_reason: None,
    };
    store.create_build(build_v2.clone()).await.unwrap();

    let dep2 = orchestrator::execute_deployment(
        &store,
        &adapter,
        project.id,
        "sha-v2",
        None,
        Some(build_v2.id),
        Some("production"),
    )
    .await
    .unwrap();
    assert_eq!(dep2.status, DeploymentStatus::Healthy);

    assert_eq!(mock_state.create_calls.lock().await.len(), 1);
    let updates = mock_state.update_calls.lock().await;
    assert_eq!(updates.len(), 1);
    let defs = mock_state.task_defs.lock().await;
    assert_eq!(defs.len(), 2);
    assert_eq!(
        defs[1]["containerDefinitions"][0]["image"].as_str(),
        Some("123456789012.dkr.ecr.ap-southeast-2.amazonaws.com/shipyard-apps@sha256:222222")
    );
}

#[tokio::test]
async fn test_ecs_unhealthy_deploy_triggers_rollback_to_previous_digest() {
    let (port, mock_url, mock_state) = start_mock_ecs_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), port, &mock_url, Duration::from_secs(900));

    let (project, build_v1) =
        seed_project_and_build(&store, "api", "sha-good", Some("sha256:good111")).await;
    let dep1 = orchestrator::execute_deployment(
        &store,
        &adapter,
        project.id,
        "sha-good",
        None,
        Some(build_v1.id),
        Some("production"),
    )
    .await
    .unwrap();
    assert_eq!(dep1.status, DeploymentStatus::Healthy);

    let now = Utc::now();
    let build_v2 = Build {
        id: Uuid::new_v4(),
        project_id: project.id,
        commit_sha: "sha-bad".to_string(),
        branch: "main".to_string(),
        status: BuildStatus::Succeeded,
        build_target: shipyard_api::models::BuildTarget::Backend,
        image_digest: Some("sha256:bad222".to_string()),
        artifact_prefix: None,
        delivery_id: None,
        created_at: now,
        started_at: Some(now),
        finished_at: Some(now),
        failure_reason: None,
    };
    store.create_build(build_v2.clone()).await.unwrap();

    mock_state.health_ok.store(false, Ordering::SeqCst);

    let dep2 = orchestrator::execute_deployment(
        &store,
        &adapter,
        project.id,
        "sha-bad",
        None,
        Some(build_v2.id),
        Some("production"),
    )
    .await
    .unwrap();
    assert_eq!(dep2.status, DeploymentStatus::RolledBack);

    let defs = mock_state.task_defs.lock().await;
    assert_eq!(defs.len(), 3);
    assert_eq!(
        defs[1]["containerDefinitions"][0]["image"].as_str(),
        Some("123456789012.dkr.ecr.ap-southeast-2.amazonaws.com/shipyard-apps@sha256:bad222")
    );
    assert_eq!(
        defs[2]["containerDefinitions"][0]["image"].as_str(),
        Some("123456789012.dkr.ecr.ap-southeast-2.amazonaws.com/shipyard-apps@sha256:good111")
    );
    assert_eq!(mock_state.update_calls.lock().await.len(), 2);
}

#[tokio::test]
async fn test_ecs_idle_sleep_and_wake_on_request_proxy() {
    let (port, mock_url, mock_state) = start_mock_ecs_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), port, &mock_url, Duration::from_millis(20));

    let (project, build) =
        seed_project_and_build(&store, "sleepy", "sha-sleep", Some("sha256:sleep111")).await;

    let dep = orchestrator::execute_deployment(
        &store,
        &adapter,
        project.id,
        "sha-sleep",
        None,
        Some(build.id),
        Some("production"),
    )
    .await
    .unwrap();
    assert_eq!(dep.status, DeploymentStatus::Healthy);

    // Wait past the 20ms idle window and trigger the reaper.
    tokio::time::sleep(Duration::from_millis(40)).await;
    let slept = adapter.sleep_idle_services().await.unwrap();
    assert_eq!(slept, 1);

    {
        let updates = mock_state.update_calls.lock().await;
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0]["desiredCount"].as_u64(), Some(0));
    }

    // Send a request through the HTTP proxy; it should wake ECS desiredCount back to 1.
    let state = AppState::in_memory_with_adapter(adapter.clone())
        .with_api_key(Some("secret-admin-key".to_string()));
    // Replace store in state so proxy resolves project "sleepy".
    let state = AppState::new(store, adapter, state.queue, state.webhook_secret)
        .with_api_key(Some("secret-admin-key".to_string()));
    let app = create_app(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/apps/sleepy/hello")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&body[..], b"hello-from-fargate-spot");

    let updates = mock_state.update_calls.lock().await;
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[1]["desiredCount"].as_u64(), Some(1));
}

#[tokio::test]
async fn test_ecs_missing_digest_fails_without_calling_aws() {
    let (port, mock_url, mock_state) = start_mock_ecs_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), port, &mock_url, Duration::from_secs(900));

    let (project, build_no_digest) =
        seed_project_and_build(&store, "broken", "sha-nodigest", None).await;

    let dep = orchestrator::execute_deployment(
        &store,
        &adapter,
        project.id,
        "sha-nodigest",
        None,
        Some(build_no_digest.id),
        Some("production"),
    )
    .await
    .unwrap();

    assert_eq!(dep.status, DeploymentStatus::Failed);
    assert!(
        dep.failure_reason
            .as_deref()
            .unwrap_or("")
            .contains("ECR image digest")
    );
    assert!(mock_state.task_defs.lock().await.is_empty());
    assert!(mock_state.create_calls.lock().await.is_empty());
    assert!(mock_state.update_calls.lock().await.is_empty());
}

#[tokio::test]
async fn test_ecs_graceful_shutdown_sleeps_all_running_services_and_wakes_on_next_request() {
    let (port, mock_url, mock_state) = start_mock_ecs_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), port, &mock_url, Duration::from_secs(900));

    let (proj_one, build_one) =
        seed_project_and_build(&store, "app-one", "sha-one", Some("sha256:one111")).await;
    let (proj_two, build_two) =
        seed_project_and_build(&store, "app-two", "sha-two", Some("sha256:two222")).await;

    let dep_one = orchestrator::execute_deployment(
        &store,
        &adapter,
        proj_one.id,
        "sha-one",
        None,
        Some(build_one.id),
        Some("production"),
    )
    .await
    .unwrap();
    let dep_two = orchestrator::execute_deployment(
        &store,
        &adapter,
        proj_two.id,
        "sha-two",
        None,
        Some(build_two.id),
        Some("production"),
    )
    .await
    .unwrap();
    assert_eq!(dep_one.status, DeploymentStatus::Healthy);
    assert_eq!(dep_two.status, DeploymentStatus::Healthy);

    // Shutdown scales all active services to 0 even though the 15-min idle timeout hasn't elapsed.
    let slept = adapter.sleep_all_services().await.unwrap();
    assert_eq!(slept, 2);

    {
        let services = mock_state.services.lock().await;
        assert_eq!(services.len(), 2);
        assert!(services.values().all(|svc| svc.desired_count == 0));
    }

    // Boot a brand-new adapter (empty in-memory cache simulating fresh EC2 restart).
    let rebooted_adapter = build_adapter(store.clone(), port, &mock_url, Duration::from_secs(900));
    let app = create_app(AppState::new(
        store,
        rebooted_adapter,
        Arc::new(shipyard_api::queue::MemoryJobQueue::new()),
        "test-secret".to_string(),
    ));

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/apps/app-one/hello")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&body[..], b"hello-from-fargate-spot");

    // Only app-one woke up; app-two stays parked at desiredCount == 0.
    let services = mock_state.services.lock().await;
    let one_svc = services
        .values()
        .find(|s| {
            s.service_name
                .contains(&proj_one.id.simple().to_string()[..8])
        })
        .unwrap();
    let two_svc = services
        .values()
        .find(|s| {
            s.service_name
                .contains(&proj_two.id.simple().to_string()[..8])
        })
        .unwrap();
    assert_eq!(one_svc.desired_count, 1);
    assert_eq!(two_svc.desired_count, 0);
}

#[tokio::test]
async fn test_ecs_unhealthy_initial_deploy_scales_service_to_zero() {
    let (port, mock_url, mock_state) = start_mock_ecs_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), port, &mock_url, Duration::from_secs(900));

    let (project, build) = seed_project_and_build(
        &store,
        "broken-init",
        "sha-init-bad",
        Some("sha256:badinit"),
    )
    .await;

    mock_state.health_ok.store(false, Ordering::SeqCst);

    let dep = orchestrator::execute_deployment(
        &store,
        &adapter,
        project.id,
        "sha-init-bad",
        None,
        Some(build.id),
        Some("production"),
    )
    .await
    .unwrap();

    assert_eq!(dep.status, DeploymentStatus::Failed);

    let updates = mock_state.update_calls.lock().await;
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["desiredCount"].as_u64(), Some(0));

    let services = mock_state.services.lock().await;
    let svc = services.values().next().unwrap();
    assert_eq!(svc.desired_count, 0);
}

#[tokio::test]
async fn test_ecs_startup_sync_tracks_orphan_running_service_and_reaps_when_idle() {
    let (port, mock_url, mock_state) = start_mock_ecs_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), port, &mock_url, Duration::from_millis(20));

    let (project, build) =
        seed_project_and_build(&store, "orphan-app", "sha-orphan", Some("sha256:orphan1")).await;

    let dep = orchestrator::execute_deployment(
        &store,
        &adapter,
        project.id,
        "sha-orphan",
        None,
        Some(build.id),
        Some("production"),
    )
    .await
    .unwrap();
    assert_eq!(dep.status, DeploymentStatus::Healthy);
    assert!(mock_state.update_calls.lock().await.is_empty());

    // Simulate an unclean crash + restart: brand-new adapter with an empty in-memory cache.
    let restarted_adapter =
        build_adapter(store.clone(), port, &mock_url, Duration::from_millis(20));
    let synced = restarted_adapter.sync_running_services().await.unwrap();
    assert_eq!(synced, 1);

    // Incoming traffic should resolve the already-running task without calling UpdateService.
    let app = create_app(AppState::new(
        store,
        restarted_adapter.clone(),
        Arc::new(shipyard_api::queue::MemoryJobQueue::new()),
        "test-secret".to_string(),
    ));
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/apps/orphan-app/hello")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(mock_state.update_calls.lock().await.is_empty());

    // After the idle window elapses, the synced service should be scaled down to 0.
    tokio::time::sleep(Duration::from_millis(40)).await;
    let slept = restarted_adapter.sleep_idle_services().await.unwrap();
    assert_eq!(slept, 1);

    let updates = mock_state.update_calls.lock().await;
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["desiredCount"].as_u64(), Some(0));
}

async fn seed_build(
    store: &Arc<dyn ProjectStore>,
    project_id: Uuid,
    commit_sha: &str,
    digest: &str,
) -> Build {
    let now = Utc::now();
    let build = Build {
        id: Uuid::new_v4(),
        project_id,
        commit_sha: commit_sha.to_string(),
        branch: "main".to_string(),
        status: BuildStatus::Succeeded,
        build_target: shipyard_api::models::BuildTarget::Backend,
        image_digest: Some(digest.to_string()),
        artifact_prefix: None,
        delivery_id: None,
        created_at: now,
        started_at: Some(now),
        finished_at: Some(now),
        failure_reason: None,
    };
    store.create_build(build.clone()).await.unwrap();
    build
}

#[tokio::test]
async fn test_ecs_healthy_deploy_and_rollback_move_active_ecr_tag() {
    let (port, mock_url, mock_state) = start_mock_ecs_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), port, &mock_url, Duration::from_secs(900));

    let (project, build_v1) =
        seed_project_and_build(&store, "tagged-app", "sha-v1", Some("sha256:good1")).await;
    let active_tag = format!("active-{}", project.id.simple());
    let build_tag_prefix = project.id.simple().to_string();

    {
        let mut ecr = mock_state.ecr_images.lock().await;
        ecr.insert(
            "sha256:good1".to_string(),
            MockEcrImage::new("sha256:good1", vec![format!("{build_tag_prefix}-v1")], 10.0),
        );
        ecr.insert(
            "sha256:bad2".to_string(),
            MockEcrImage::new("sha256:bad2", vec![format!("{build_tag_prefix}-v2")], 20.0),
        );
        ecr.insert(
            "sha256:good3".to_string(),
            MockEcrImage::new("sha256:good3", vec![format!("{build_tag_prefix}-v3")], 30.0),
        );
    }

    // 1. Healthy v1 tags sha256:good1 as active-<project_id>.
    let dep1 = orchestrator::execute_deployment(
        &store,
        &adapter,
        project.id,
        "sha-v1",
        None,
        Some(build_v1.id),
        Some("production"),
    )
    .await
    .unwrap();
    assert_eq!(dep1.status, DeploymentStatus::Healthy);
    {
        let ecr = mock_state.ecr_images.lock().await;
        assert!(ecr["sha256:good1"].tags.contains(&active_tag));
        assert!(!ecr["sha256:bad2"].tags.contains(&active_tag));
    }

    // 2. Unhealthy v2 triggers automatic rollback; active tag must remain on sha256:good1.
    let build_v2 = seed_build(&store, project.id, "sha-v2", "sha256:bad2").await;
    mock_state.health_ok.store(false, Ordering::SeqCst);
    let dep2 = orchestrator::execute_deployment(
        &store,
        &adapter,
        project.id,
        "sha-v2",
        None,
        Some(build_v2.id),
        Some("production"),
    )
    .await
    .unwrap();
    assert_eq!(dep2.status, DeploymentStatus::RolledBack);
    {
        let ecr = mock_state.ecr_images.lock().await;
        assert!(ecr["sha256:good1"].tags.contains(&active_tag));
        assert!(!ecr["sha256:bad2"].tags.contains(&active_tag));
    }

    // 3. Healthy v3 moves active-<project_id> off sha256:good1 onto sha256:good3.
    mock_state.health_ok.store(true, Ordering::SeqCst);
    let build_v3 = seed_build(&store, project.id, "sha-v3", "sha256:good3").await;
    let dep3 = orchestrator::execute_deployment(
        &store,
        &adapter,
        project.id,
        "sha-v3",
        None,
        Some(build_v3.id),
        Some("production"),
    )
    .await
    .unwrap();
    assert_eq!(dep3.status, DeploymentStatus::Healthy);
    {
        let ecr = mock_state.ecr_images.lock().await;
        assert!(!ecr["sha256:good1"].tags.contains(&active_tag));
        assert!(ecr["sha256:good3"].tags.contains(&active_tag));
    }
}

#[tokio::test]
async fn test_ecs_ecr_pruner_caps_single_project_at_five_non_active_images() {
    let (port, mock_url, mock_state) = start_mock_ecs_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), port, &mock_url, Duration::from_secs(900));

    let (project, build_active) =
        seed_project_and_build(&store, "cap5-app", "sha-8", Some("sha256:active8")).await;
    let proj_prefix = project.id.simple().to_string();

    {
        let mut ecr = mock_state.ecr_images.lock().await;
        for i in 1..=7 {
            let digest = format!("sha256:old{i}");
            ecr.insert(
                digest.clone(),
                MockEcrImage::new(digest, vec![format!("{proj_prefix}-b{i}")], i as f64),
            );
        }
        ecr.insert(
            "sha256:active8".to_string(),
            MockEcrImage::new("sha256:active8", vec![format!("{proj_prefix}-b8")], 8.0),
        );
    }

    let dep = orchestrator::execute_deployment(
        &store,
        &adapter,
        project.id,
        "sha-8",
        None,
        Some(build_active.id),
        Some("production"),
    )
    .await
    .unwrap();
    assert_eq!(dep.status, DeploymentStatus::Healthy);

    let ecr = mock_state.ecr_images.lock().await;
    assert_eq!(ecr.len(), 6); // 1 active + 5 newest non-active
    assert!(ecr.contains_key("sha256:active8"));
    for i in 3..=7 {
        assert!(ecr.contains_key(&format!("sha256:old{i}")));
    }
    assert!(!ecr.contains_key("sha256:old1"));
    assert!(!ecr.contains_key("sha256:old2"));

    let deleted = mock_state.ecr_deleted_digests.lock().await;
    assert_eq!(deleted.len(), 2);
}

#[tokio::test]
async fn test_ecs_ecr_pruner_enforces_25_global_cap_evicting_oldest_non_active_bottom_up() {
    let (port, mock_url, mock_state) = start_mock_ecs_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), port, &mock_url, Duration::from_secs(900));

    let (project_23, build_23) =
        seed_project_and_build(&store, "proj-23", "sha-23", Some("sha256:active23")).await;

    {
        let mut ecr = mock_state.ecr_images.lock().await;
        // Seed 22 older active images (pushed_at 1.0..=22.0) from 22 distinct projects.
        for i in 1..=22 {
            let pid = Uuid::new_v4().simple().to_string();
            let digest = format!("sha256:act{i}");
            ecr.insert(
                digest.clone(),
                MockEcrImage::new(digest, vec![format!("active-{pid}")], i as f64),
            );
        }
        // Seed 5 newer non-active images (pushed_at 101.0..=105.0) across distinct projects.
        for i in 1..=5 {
            let pid = Uuid::new_v4().simple().to_string();
            let digest = format!("sha256:hist{i}");
            ecr.insert(
                digest.clone(),
                MockEcrImage::new(digest, vec![format!("{pid}-b1")], 100.0 + i as f64),
            );
        }
        ecr.insert(
            "sha256:active23".to_string(),
            MockEcrImage::new(
                "sha256:active23",
                vec![format!("{}-b1", project_23.id.simple())],
                200.0,
            ),
        );
    }

    let dep = orchestrator::execute_deployment(
        &store,
        &adapter,
        project_23.id,
        "sha-23",
        None,
        Some(build_23.id),
        Some("production"),
    )
    .await
    .unwrap();
    assert_eq!(dep.status, DeploymentStatus::Healthy);

    // Total active = 23, remaining slots = 25 - 23 = 2 -> only hist4 & hist5 survive.
    let ecr = mock_state.ecr_images.lock().await;
    assert_eq!(ecr.len(), 25);
    for i in 1..=23 {
        let key = if i == 23 {
            "sha256:active23".to_string()
        } else {
            format!("sha256:act{i}")
        };
        assert!(ecr.contains_key(&key), "active image {key} must survive");
    }
    assert!(ecr.contains_key("sha256:hist4"));
    assert!(ecr.contains_key("sha256:hist5"));
    assert!(!ecr.contains_key("sha256:hist1"));
    assert!(!ecr.contains_key("sha256:hist2"));
    assert!(!ecr.contains_key("sha256:hist3"));
}

#[tokio::test]
async fn test_ecs_health_check_falls_back_to_root_on_4xx_only() {
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let cases = [
        (StatusCode::NOT_FOUND, StatusCode::OK, true),
        (StatusCode::UNAUTHORIZED, StatusCode::UNAUTHORIZED, true),
        (
            StatusCode::NOT_FOUND,
            StatusCode::INTERNAL_SERVER_ERROR,
            false,
        ),
        (StatusCode::INTERNAL_SERVER_ERROR, StatusCode::OK, false),
    ];

    for (health_status, root_status, expected) in cases {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/health", get(move || async move { health_status }))
            .route("/", get(move || async move { root_status }));
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let adapter = build_adapter(
            store.clone(),
            addr.port(),
            &format!("http://{addr}"),
            Duration::from_secs(900),
        );
        let deployment = shipyard_api::models::Deployment {
            id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            build_id: None,
            environment: "production".to_string(),
            commit_sha: "sha-fallback".to_string(),
            target_type: Default::default(),
            status: DeploymentStatus::Verifying,
            target_url: Some(format!("http://{addr}")),
            frontend_deploy_prefix: None,
            created_at: Utc::now(),
            started_at: None,
            finished_at: None,
            failure_reason: None,
            eval_status: None,
            eval_pass_rate: None,
            eval_summary: None,
        };

        let healthy = adapter.check_health(&deployment).await.unwrap();
        assert_eq!(
            healthy, expected,
            "health={health_status}, root={root_status}"
        );
        server.abort();
    }
}

#[tokio::test]
async fn test_ecs_is_awake_returns_true_after_sync_running_services() {
    let (port, mock_url, _mock_state) = start_mock_ecs_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), port, &mock_url, Duration::from_secs(900));

    let (project, build) =
        seed_project_and_build(&store, "synced-app", "sha-sync", Some("sha256:sync111")).await;

    let dep = orchestrator::execute_deployment(
        &store,
        &adapter,
        project.id,
        "sha-sync",
        None,
        Some(build.id),
        Some("production"),
    )
    .await
    .unwrap();
    assert_eq!(dep.status, DeploymentStatus::Healthy);

    // Simulate a control-plane restart with an empty in-memory route table.
    let rebooted = build_adapter(store.clone(), port, &mock_url, Duration::from_secs(900));
    assert!(!rebooted.is_awake(project.id, "production").await);

    let synced = rebooted.sync_running_services().await.unwrap();
    assert_eq!(synced, 1);
    assert!(rebooted.is_awake(project.id, "production").await);
}
