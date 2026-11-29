use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use chrono::Utc;
use serde_json::{Value, json};
use shipyard_api::adapter::{AppRunnerConfig, AppRunnerRuntimeAdapter, RuntimeAdapter};
use shipyard_api::aws::{AwsCredentials, AwsSigV4Client};
use shipyard_api::models::{Build, BuildStatus, DeploymentStatus, Project};
use shipyard_api::orchestrator;
use shipyard_api::store::{MemoryProjectStore, ProjectStore};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use uuid::Uuid;

#[derive(Clone, Default)]
struct MockAwsServiceRecord {
    name: String,
    arn: String,
    url: String,
    status: String,
    describe_calls_since_op: usize,
}

#[derive(Clone)]
struct MockAppRunnerState {
    service_host_url: String,
    health_ok: Arc<AtomicBool>,
    services: Arc<Mutex<HashMap<String, MockAwsServiceRecord>>>,
    create_calls: Arc<Mutex<Vec<Value>>>,
    update_calls: Arc<Mutex<Vec<Value>>>,
}

impl MockAppRunnerState {
    fn new(service_host_url: String) -> Self {
        Self {
            service_host_url,
            health_ok: Arc::new(AtomicBool::new(true)),
            services: Arc::new(Mutex::new(HashMap::new())),
            create_calls: Arc::new(Mutex::new(Vec::new())),
            update_calls: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

async fn mock_health_endpoint(State(state): State<MockAppRunnerState>) -> StatusCode {
    if state.health_ok.load(Ordering::SeqCst) {
        StatusCode::OK
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    }
}

async fn mock_apprunner_rpc(
    State(state): State<MockAppRunnerState>,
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
        "AppRunner.ListServices" => {
            let services = state.services.lock().await;
            let list: Vec<Value> = services
                .values()
                .map(|svc| {
                    json!({
                        "ServiceName": svc.name,
                        "ServiceArn": svc.arn,
                        "ServiceUrl": svc.url,
                        "Status": svc.status,
                    })
                })
                .collect();
            (StatusCode::OK, Json(json!({ "ServiceSummaryList": list })))
        }
        "AppRunner.CreateService" => {
            state.create_calls.lock().await.push(body.clone());
            let name = body
                .get("ServiceName")
                .and_then(|v| v.as_str())
                .unwrap_or("shipyard-service")
                .to_string();
            let arn = format!(
                "arn:aws:apprunner:ap-southeast-2:123456789012:service/{name}/{}",
                Uuid::new_v4().simple()
            );
            let record = MockAwsServiceRecord {
                name,
                arn: arn.clone(),
                url: state.service_host_url.clone(),
                status: "OPERATION_IN_PROGRESS".to_string(),
                describe_calls_since_op: 0,
            };
            state.services.lock().await.insert(arn.clone(), record);
            (
                StatusCode::OK,
                Json(json!({
                    "Service": {
                        "ServiceArn": arn,
                        "ServiceUrl": state.service_host_url,
                        "Status": "OPERATION_IN_PROGRESS",
                    }
                })),
            )
        }
        "AppRunner.UpdateService" => {
            state.update_calls.lock().await.push(body.clone());
            let arn = body
                .get("ServiceArn")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let mut services = state.services.lock().await;
            let Some(svc) = services.get_mut(&arn) else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "message": "Service not found" })),
                );
            };
            svc.status = "OPERATION_IN_PROGRESS".to_string();
            svc.describe_calls_since_op = 0;
            (
                StatusCode::OK,
                Json(json!({
                    "Service": {
                        "ServiceArn": svc.arn,
                        "ServiceUrl": svc.url,
                        "Status": svc.status,
                    }
                })),
            )
        }
        "AppRunner.DescribeService" => {
            let arn = body
                .get("ServiceArn")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let mut services = state.services.lock().await;
            let Some(svc) = services.get_mut(arn) else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "message": "Service not found" })),
                );
            };
            svc.describe_calls_since_op += 1;
            if svc.describe_calls_since_op >= 2 {
                svc.status = "RUNNING".to_string();
            }
            (
                StatusCode::OK,
                Json(json!({
                    "Service": {
                        "ServiceArn": svc.arn,
                        "ServiceUrl": svc.url,
                        "Status": svc.status,
                    }
                })),
            )
        }
        other => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "message": format!("Unsupported target '{other}'") })),
        ),
    }
}

async fn start_mock_apprunner_server() -> (String, MockAppRunnerState) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    let state = MockAppRunnerState::new(base_url.clone());

    let app = Router::new()
        .route("/health", get(mock_health_endpoint))
        .route("/", post(mock_apprunner_rpc))
        .with_state(state.clone());

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    (base_url, state)
}

fn build_adapter(store: Arc<dyn ProjectStore>, mock_endpoint: &str) -> Arc<dyn RuntimeAdapter> {
    let aws = AwsSigV4Client::new(AwsCredentials::new(
        "ap-southeast-2",
        "AKIAIOSFODNN7EXAMPLE",
        "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        None,
    ));
    let config = AppRunnerConfig {
        ecr_repository_url: "123456789012.dkr.ecr.ap-southeast-2.amazonaws.com/shipyard-apps"
            .to_string(),
        ecr_access_role_arn: "arn:aws:iam::123456789012:role/shipyard-apprunner-ecr".to_string(),
        auto_scaling_configuration_arn: Some(
            "arn:aws:apprunner:ap-southeast-2:123456789012:autoscalingconfiguration/shipyard-capped/1/abc"
                .to_string(),
        ),
        apprunner_endpoint: format!("{mock_endpoint}/"),
        port: "3000".to_string(),
        health_check_path: "/health".to_string(),
        poll_interval: Duration::from_millis(10),
        deploy_timeout: Duration::from_secs(5),
        health_check_retries: 2,
        health_check_retry_delay: Duration::from_millis(10),
    };
    Arc::new(AppRunnerRuntimeAdapter::new(aws, store, config).unwrap())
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
        image_digest: digest.map(str::to_string),
        created_at: now,
        started_at: Some(now),
        finished_at: Some(now),
        failure_reason: None,
    };
    store.create_build(build.clone()).await.unwrap();

    (project, build)
}

#[tokio::test]
async fn test_apprunner_first_deploy_creates_service_with_scoped_env_vars_and_passes_health() {
    let (mock_url, mock_state) = start_mock_apprunner_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), &mock_url);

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
    assert_eq!(deployment.target_url.as_deref(), Some(mock_url.as_str()));

    let creates = mock_state.create_calls.lock().await;
    assert_eq!(creates.len(), 1);
    assert_eq!(
        creates[0]["AutoScalingConfigurationArn"].as_str(),
        Some(
            "arn:aws:apprunner:ap-southeast-2:123456789012:autoscalingconfiguration/shipyard-capped/1/abc"
        )
    );
    assert!(mock_state.update_calls.lock().await.is_empty());

    let image_repo = &creates[0]["SourceConfiguration"]["ImageRepository"];
    assert_eq!(
        image_repo["ImageIdentifier"].as_str(),
        Some("123456789012.dkr.ecr.ap-southeast-2.amazonaws.com/shipyard-apps@sha256:aaa111")
    );
    let injected = image_repo["ImageConfiguration"]["RuntimeEnvironmentVariables"]
        .as_object()
        .unwrap();
    assert_eq!(injected.len(), 2);
    assert_eq!(
        injected.get("APP_MODE").and_then(|v| v.as_str()),
        Some("prod")
    );
    assert_eq!(
        injected.get("API_SECRET").and_then(|v| v.as_str()),
        Some("alpha-secret")
    );
    assert!(!injected.contains_key("STAGING_ONLY"));
    assert!(!injected.contains_key("OTHER_SECRET"));
}

#[tokio::test]
async fn test_apprunner_second_deploy_updates_existing_service() {
    let (mock_url, mock_state) = start_mock_apprunner_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), &mock_url);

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
        image_digest: Some("sha256:222222".to_string()),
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
    assert_eq!(
        updates[0]["AutoScalingConfigurationArn"].as_str(),
        Some(
            "arn:aws:apprunner:ap-southeast-2:123456789012:autoscalingconfiguration/shipyard-capped/1/abc"
        )
    );
    assert_eq!(
        updates[0]["SourceConfiguration"]["ImageRepository"]["ImageIdentifier"].as_str(),
        Some("123456789012.dkr.ecr.ap-southeast-2.amazonaws.com/shipyard-apps@sha256:222222")
    );
}

#[tokio::test]
async fn test_apprunner_unhealthy_deploy_triggers_rollback_to_previous_digest() {
    let (mock_url, mock_state) = start_mock_apprunner_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), &mock_url);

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
        image_digest: Some("sha256:bad222".to_string()),
        created_at: now,
        started_at: Some(now),
        finished_at: Some(now),
        failure_reason: None,
    };
    store.create_build(build_v2.clone()).await.unwrap();

    // Flip live container /health endpoint to fail verification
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

    let updates = mock_state.update_calls.lock().await;
    // First UpdateService rolled out sha256:bad222; second rolled back to sha256:good111
    assert_eq!(updates.len(), 2);
    assert_eq!(
        updates[0]["SourceConfiguration"]["ImageRepository"]["ImageIdentifier"].as_str(),
        Some("123456789012.dkr.ecr.ap-southeast-2.amazonaws.com/shipyard-apps@sha256:bad222")
    );
    assert_eq!(
        updates[1]["SourceConfiguration"]["ImageRepository"]["ImageIdentifier"].as_str(),
        Some("123456789012.dkr.ecr.ap-southeast-2.amazonaws.com/shipyard-apps@sha256:good111")
    );
}

#[tokio::test]
async fn test_apprunner_missing_digest_fails_without_calling_aws() {
    let (mock_url, mock_state) = start_mock_apprunner_server().await;
    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = build_adapter(store.clone(), &mock_url);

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
    assert!(mock_state.create_calls.lock().await.is_empty());
    assert!(mock_state.update_calls.lock().await.is_empty());
}
