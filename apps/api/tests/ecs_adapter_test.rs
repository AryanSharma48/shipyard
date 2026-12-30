mod common;

use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use common::{get as http_get, make_build, make_deployment, make_project, spawn_router_with_port};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use shipyard_api::adapter::{EcsConfig, EcsFargateRuntimeAdapter, RuntimeAdapter};
use shipyard_api::aws::{AwsCredentials, AwsSigV4Client};
use shipyard_api::models::{Build, BuildStatus, Deployment, DeploymentStatus, Project};
use shipyard_api::store::{MemoryProjectStore, ProjectStore};
use shipyard_api::{AppState, create_app, orchestrator};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::Mutex;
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

async fn mock_ecs_rpc(
    State(state): State<MockEcsState>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> (StatusCode, Json<Value>) {
    let Ok(body) = serde_json::from_slice::<Value>(&raw_body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "message": "Invalid JSON body" })),
        );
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
            let arns: Vec<Value> = state
                .services
                .lock()
                .await
                .values()
                .map(|s| Value::String(s.service_arn.clone()))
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
                        .find(|s| s.service_name == id || s.service_arn == id)
                })
                .map(|s| {
                    json!({
                        "serviceName": s.service_name,
                        "serviceArn": s.service_arn,
                        "taskDefinition": s.task_def_arn,
                        "desiredCount": s.desired_count,
                        "status": s.status,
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
            state.services.lock().await.insert(
                service_name.clone(),
                MockEcsServiceRecord {
                    service_name: service_name.clone(),
                    service_arn: service_arn.clone(),
                    task_def_arn: task_def_arn.clone(),
                    desired_count,
                    status: "ACTIVE".to_string(),
                },
            );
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
            let service_name = body.get("service").and_then(|v| v.as_str()).unwrap_or("");
            let mut services = state.services.lock().await;
            let Some(svc) = services.get_mut(service_name) else {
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
            let arns = match state.services.lock().await.get(service_name) {
                Some(svc) if svc.desired_count > 0 => vec![json!(format!(
                    "arn:aws:ecs:ap-southeast-2:123456789012:task/shipyard-cluster/{service_name}"
                ))],
                _ => Vec::new(),
            };
            (StatusCode::OK, Json(json!({ "taskArns": arns })))
        }
        "AmazonEC2ContainerServiceV20141113.DescribeTasks" => {
            let req_task_arn = body
                .pointer("/tasks/0")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let svc_name = req_task_arn.rsplit('/').next().unwrap_or("");
            let task_def = state
                .services
                .lock()
                .await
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
                            "details": [{ "name": "networkInterfaceId", "value": "eni-0abc1234" }]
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
    let Ok(body) = serde_json::from_slice::<Value>(&raw_body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "message": "Invalid JSON body" })),
        );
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
                Json(json!({ "image": { "imageId": { "imageDigest": digest, "imageTag": tag } } })),
            )
        }
        "AmazonEC2ContainerRegistry_V20150921.DescribeImages" => {
            let details: Vec<Value> = state
                .ecr_images
                .lock()
                .await
                .values()
                .map(|img| json!({ "imageDigest": img.digest, "imageTags": img.tags, "imagePushedAt": img.pushed_at }))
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
    let state = MockEcsState::new();
    let app = Router::new()
        .route(
            "/health",
            get(|State(st): State<MockEcsState>| async move {
                if st.health_ok.load(Ordering::SeqCst) {
                    StatusCode::OK
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR
                }
            }),
        )
        .route("/hello", get(|| async { "hello-from-fargate-spot" }))
        .route(
            "/ec2/",
            post(|| async {
                (
                    StatusCode::OK,
                    "<DescribeNetworkInterfacesResponse><networkInterfaceSet><item><association><publicIp>127.0.0.1</publicIp></association></item></networkInterfaceSet></DescribeNetworkInterfacesResponse>",
                )
            }),
        )
        .route("/ecr/", post(mock_ecr_rpc))
        .route("/", post(mock_ecs_rpc))
        .with_state(state.clone());
    let (port, url, _handle) = spawn_router_with_port(app).await;
    (port, url, state)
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

async fn seed_build(
    store: &Arc<dyn ProjectStore>,
    project_id: Uuid,
    commit_sha: &str,
    digest: Option<&str>,
) -> Build {
    let mut build = make_build(project_id, commit_sha);
    build.status = BuildStatus::Succeeded;
    build.image_digest = digest.map(str::to_string);
    build.started_at = Some(build.created_at);
    build.finished_at = Some(build.created_at);
    store.create_build(build.clone()).await.unwrap();
    build
}

async fn seed_project_and_build(
    store: &Arc<dyn ProjectStore>,
    name: &str,
    commit_sha: &str,
    digest: Option<&str>,
) -> (Project, Build) {
    let project = store
        .create_project(make_project(
            name,
            &format!("https://github.com/acme/{name}"),
        ))
        .await
        .unwrap();
    let build = seed_build(store, project.id, commit_sha, digest).await;
    (project, build)
}

async fn deploy_prod(
    store: &Arc<dyn ProjectStore>,
    adapter: &Arc<dyn RuntimeAdapter>,
    project_id: Uuid,
    commit_sha: &str,
    build_id: Uuid,
) -> Deployment {
    orchestrator::execute_deployment(
        store,
        adapter,
        project_id,
        commit_sha,
        None,
        Some(build_id),
        Some("production"),
    )
    .await
    .unwrap()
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

    store
        .upsert_env_vars(
            project_a.id,
            "production",
            &BTreeMap::from([
                ("APP_MODE".to_string(), "prod".to_string()),
                ("API_SECRET".to_string(), "alpha-secret".to_string()),
            ]),
        )
        .await
        .unwrap();
    store
        .upsert_env_vars(
            project_a.id,
            "staging",
            &BTreeMap::from([("STAGING_ONLY".to_string(), "do-not-leak".to_string())]),
        )
        .await
        .unwrap();
    store
        .upsert_env_vars(
            project_b.id,
            "production",
            &BTreeMap::from([("OTHER_SECRET".to_string(), "beta-secret".to_string())]),
        )
        .await
        .unwrap();

    let dep = deploy_prod(
        &store,
        &adapter,
        project_a.id,
        &build_a.commit_sha,
        build_a.id,
    )
    .await;
    assert_eq!(dep.status, DeploymentStatus::Healthy);
    assert_eq!(
        dep.target_url.as_deref(),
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
    assert_eq!(
        deploy_prod(&store, &adapter, project.id, "sha-v1", build_v1.id)
            .await
            .status,
        DeploymentStatus::Healthy
    );

    let build_v2 = seed_build(&store, project.id, "sha-v2", Some("sha256:222222")).await;
    assert_eq!(
        deploy_prod(&store, &adapter, project.id, "sha-v2", build_v2.id)
            .await
            .status,
        DeploymentStatus::Healthy
    );

    assert_eq!(mock_state.create_calls.lock().await.len(), 1);
    assert_eq!(mock_state.update_calls.lock().await.len(), 1);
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
    assert_eq!(
        deploy_prod(&store, &adapter, project.id, "sha-good", build_v1.id)
            .await
            .status,
        DeploymentStatus::Healthy
    );

    let build_v2 = seed_build(&store, project.id, "sha-bad", Some("sha256:bad222")).await;
    mock_state.health_ok.store(false, Ordering::SeqCst);
    assert_eq!(
        deploy_prod(&store, &adapter, project.id, "sha-bad", build_v2.id)
            .await
            .status,
        DeploymentStatus::RolledBack
    );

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
    assert_eq!(
        deploy_prod(&store, &adapter, project.id, "sha-sleep", build.id)
            .await
            .status,
        DeploymentStatus::Healthy
    );

    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(adapter.sleep_idle_services().await.unwrap(), 1);
    assert_eq!(
        mock_state.update_calls.lock().await[0]["desiredCount"].as_u64(),
        Some(0)
    );

    let app = create_app(
        AppState::new(
            store,
            adapter,
            Arc::new(shipyard_api::queue::MemoryJobQueue::new()),
            "test-secret".to_string(),
        )
        .with_api_key(Some("secret-admin-key".to_string())),
    );
    let resp = http_get(&app, "/apps/sleepy/hello").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        &resp.into_body().collect().await.unwrap().to_bytes()[..],
        b"hello-from-fargate-spot"
    );

    let updates = mock_state.update_calls.lock().await;
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[1]["desiredCount"].as_u64(), Some(1));
}

#[tokio::test]
async fn test_ecs_missing_digest_fails_without_calling_aws() {
    let (port, mock_url, mock_state) = start_mock_ecs_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), port, &mock_url, Duration::from_secs(900));

    let (project, build) = seed_project_and_build(&store, "broken", "sha-nodigest", None).await;
    let dep = deploy_prod(&store, &adapter, project.id, "sha-nodigest", build.id).await;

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
    assert_eq!(
        deploy_prod(&store, &adapter, proj_one.id, "sha-one", build_one.id)
            .await
            .status,
        DeploymentStatus::Healthy
    );
    assert_eq!(
        deploy_prod(&store, &adapter, proj_two.id, "sha-two", build_two.id)
            .await
            .status,
        DeploymentStatus::Healthy
    );

    assert_eq!(adapter.sleep_all_services().await.unwrap(), 2);
    assert!(
        mock_state
            .services
            .lock()
            .await
            .values()
            .all(|s| s.desired_count == 0)
    );

    // Fresh adapter simulates EC2 restart; traffic to app-one wakes only app-one
    let rebooted = build_adapter(store.clone(), port, &mock_url, Duration::from_secs(900));
    let app = create_app(AppState::new(
        store,
        rebooted,
        Arc::new(shipyard_api::queue::MemoryJobQueue::new()),
        "test-secret".to_string(),
    ));
    let resp = http_get(&app, "/apps/app-one/hello").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        &resp.into_body().collect().await.unwrap().to_bytes()[..],
        b"hello-from-fargate-spot"
    );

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
    assert_eq!(
        deploy_prod(&store, &adapter, project.id, "sha-init-bad", build.id)
            .await
            .status,
        DeploymentStatus::Failed
    );

    let updates = mock_state.update_calls.lock().await;
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["desiredCount"].as_u64(), Some(0));
    assert_eq!(
        mock_state
            .services
            .lock()
            .await
            .values()
            .next()
            .unwrap()
            .desired_count,
        0
    );
}

#[tokio::test]
async fn test_ecs_startup_sync_tracks_orphan_running_service_and_reaps_when_idle() {
    let (port, mock_url, mock_state) = start_mock_ecs_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), port, &mock_url, Duration::from_millis(20));

    let (project, build) =
        seed_project_and_build(&store, "orphan-app", "sha-orphan", Some("sha256:orphan1")).await;
    assert_eq!(
        deploy_prod(&store, &adapter, project.id, "sha-orphan", build.id)
            .await
            .status,
        DeploymentStatus::Healthy
    );
    assert!(mock_state.update_calls.lock().await.is_empty());

    // Brand-new adapter simulates restart: not awake until sync_running_services runs
    let restarted = build_adapter(store.clone(), port, &mock_url, Duration::from_millis(20));
    assert!(!restarted.is_awake(project.id, "production").await);
    assert_eq!(restarted.sync_running_services().await.unwrap(), 1);
    assert!(restarted.is_awake(project.id, "production").await);

    // Incoming traffic resolves already-running task without calling UpdateService
    let app = create_app(AppState::new(
        store,
        restarted.clone(),
        Arc::new(shipyard_api::queue::MemoryJobQueue::new()),
        "test-secret".to_string(),
    ));
    assert_eq!(
        http_get(&app, "/apps/orphan-app/hello").await.status(),
        StatusCode::OK
    );
    assert!(mock_state.update_calls.lock().await.is_empty());

    // After idle window elapses, synced service scales down to 0
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(restarted.sleep_idle_services().await.unwrap(), 1);
    let updates = mock_state.update_calls.lock().await;
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["desiredCount"].as_u64(), Some(0));
}

#[tokio::test]
async fn test_ecs_healthy_deploy_and_rollback_move_active_ecr_tag() {
    let (port, mock_url, mock_state) = start_mock_ecs_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), port, &mock_url, Duration::from_secs(900));

    let (project, build_v1) =
        seed_project_and_build(&store, "tagged-app", "sha-v1", Some("sha256:good1")).await;
    let active_tag = format!("active-{}", project.id.simple());
    let prefix = project.id.simple().to_string();

    {
        let mut ecr = mock_state.ecr_images.lock().await;
        for (digest, tag, ts) in [
            ("sha256:good1", format!("{prefix}-v1"), 10.0),
            ("sha256:bad2", format!("{prefix}-v2"), 20.0),
            ("sha256:good3", format!("{prefix}-v3"), 30.0),
        ] {
            ecr.insert(digest.to_string(), MockEcrImage::new(digest, vec![tag], ts));
        }
    }

    // 1. Healthy v1 tags sha256:good1
    assert_eq!(
        deploy_prod(&store, &adapter, project.id, "sha-v1", build_v1.id)
            .await
            .status,
        DeploymentStatus::Healthy
    );
    {
        let ecr = mock_state.ecr_images.lock().await;
        assert!(ecr["sha256:good1"].tags.contains(&active_tag));
        assert!(!ecr["sha256:bad2"].tags.contains(&active_tag));
    }

    // 2. Unhealthy v2 rolls back -> active tag stays on sha256:good1
    let build_v2 = seed_build(&store, project.id, "sha-v2", Some("sha256:bad2")).await;
    mock_state.health_ok.store(false, Ordering::SeqCst);
    assert_eq!(
        deploy_prod(&store, &adapter, project.id, "sha-v2", build_v2.id)
            .await
            .status,
        DeploymentStatus::RolledBack
    );
    {
        let ecr = mock_state.ecr_images.lock().await;
        assert!(ecr["sha256:good1"].tags.contains(&active_tag));
        assert!(!ecr["sha256:bad2"].tags.contains(&active_tag));
    }

    // 3. Healthy v3 moves active tag to sha256:good3
    mock_state.health_ok.store(true, Ordering::SeqCst);
    let build_v3 = seed_build(&store, project.id, "sha-v3", Some("sha256:good3")).await;
    assert_eq!(
        deploy_prod(&store, &adapter, project.id, "sha-v3", build_v3.id)
            .await
            .status,
        DeploymentStatus::Healthy
    );
    let ecr = mock_state.ecr_images.lock().await;
    assert!(!ecr["sha256:good1"].tags.contains(&active_tag));
    assert!(ecr["sha256:good3"].tags.contains(&active_tag));
}

#[tokio::test]
async fn test_ecs_ecr_pruner_caps_single_project_at_five_non_active_images() {
    let (port, mock_url, mock_state) = start_mock_ecs_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), port, &mock_url, Duration::from_secs(900));

    let (project, build_active) =
        seed_project_and_build(&store, "cap5-app", "sha-8", Some("sha256:active8")).await;
    let prefix = project.id.simple().to_string();
    {
        let mut ecr = mock_state.ecr_images.lock().await;
        for i in 1..=7 {
            let d = format!("sha256:old{i}");
            ecr.insert(
                d.clone(),
                MockEcrImage::new(d, vec![format!("{prefix}-b{i}")], i as f64),
            );
        }
        ecr.insert(
            "sha256:active8".to_string(),
            MockEcrImage::new("sha256:active8", vec![format!("{prefix}-b8")], 8.0),
        );
    }

    assert_eq!(
        deploy_prod(&store, &adapter, project.id, "sha-8", build_active.id)
            .await
            .status,
        DeploymentStatus::Healthy
    );

    let ecr = mock_state.ecr_images.lock().await;
    assert_eq!(ecr.len(), 6); // 1 active + 5 newest non-active
    assert!(ecr.contains_key("sha256:active8"));
    for i in 3..=7 {
        assert!(ecr.contains_key(&format!("sha256:old{i}")));
    }
    assert!(!ecr.contains_key("sha256:old1"));
    assert!(!ecr.contains_key("sha256:old2"));
    assert_eq!(mock_state.ecr_deleted_digests.lock().await.len(), 2);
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
        for i in 1..=22 {
            let d = format!("sha256:act{i}");
            ecr.insert(
                d.clone(),
                MockEcrImage::new(
                    d,
                    vec![format!("active-{}", Uuid::new_v4().simple())],
                    i as f64,
                ),
            );
        }
        for i in 1..=5 {
            let d = format!("sha256:hist{i}");
            ecr.insert(
                d.clone(),
                MockEcrImage::new(
                    d,
                    vec![format!("{}-b1", Uuid::new_v4().simple())],
                    100.0 + i as f64,
                ),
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

    assert_eq!(
        deploy_prod(&store, &adapter, project_23.id, "sha-23", build_23.id)
            .await
            .status,
        DeploymentStatus::Healthy
    );

    // 23 active + 2 newest non-active = 25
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
    for (health_status, root_status, expected) in [
        (StatusCode::NOT_FOUND, StatusCode::OK, true),
        (StatusCode::UNAUTHORIZED, StatusCode::UNAUTHORIZED, true),
        (
            StatusCode::NOT_FOUND,
            StatusCode::INTERNAL_SERVER_ERROR,
            false,
        ),
        (StatusCode::INTERNAL_SERVER_ERROR, StatusCode::OK, false),
    ] {
        let app = Router::new()
            .route("/health", get(move || async move { health_status }))
            .route("/", get(move || async move { root_status }));
        let (port, url, server) = spawn_router_with_port(app).await;
        let adapter = build_adapter(store.clone(), port, &url, Duration::from_secs(900));
        let mut dep = make_deployment(Uuid::new_v4(), "sha-fallback", DeploymentStatus::Verifying);
        dep.target_url = Some(url);

        assert_eq!(
            adapter.check_health(&dep).await.unwrap(),
            expected,
            "health={health_status}, root={root_status}"
        );
        server.abort();
    }
}
