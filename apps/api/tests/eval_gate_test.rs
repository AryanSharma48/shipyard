use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Method, Request, StatusCode, Uri, header};
use axum::response::IntoResponse;
use axum::routing::{any, get};
use chrono::Utc;
use shipyard_api::adapter::RuntimeAdapter;
use shipyard_api::cloudflare::{CloudflareKvClient, CloudflareKvConfig, EdgeRouteRecord};
use shipyard_api::error::ApiError;
use shipyard_api::models::{
    Deployment, DeploymentStatus, EvalStatus, Project, ProjectMode, ProjectUpdate, TargetType,
};
use shipyard_api::orchestrator::{DeployOptions, execute_deployment_with_options};
use shipyard_api::store::{BoxFuture, MemoryProjectStore, ProjectStore};
use shipyard_api::{AppState, create_app};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

struct EvalTestAdapter {
    candidate_url: String,
    rollback_calls: AtomicUsize,
}

impl EvalTestAdapter {
    fn new(candidate_url: String) -> Self {
        Self {
            candidate_url,
            rollback_calls: AtomicUsize::new(0),
        }
    }

    fn rollback_calls(&self) -> usize {
        self.rollback_calls.load(Ordering::SeqCst)
    }
}

impl RuntimeAdapter for EvalTestAdapter {
    fn deploy(&self, _deployment: &Deployment) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
        let url = self.candidate_url.clone();
        Box::pin(async move { Ok(Some(url)) })
    }

    fn check_health(&self, _deployment: &Deployment) -> BoxFuture<'_, Result<bool, ApiError>> {
        Box::pin(async { Ok(true) })
    }

    fn resolve_upstream(
        &self,
        _project_id: Uuid,
        _environment: &str,
    ) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
        let url = self.candidate_url.clone();
        Box::pin(async move { Ok(Some(url)) })
    }

    fn rollback(
        &self,
        _failed_deployment: &Deployment,
        _previous_healthy: Option<&Deployment>,
    ) -> BoxFuture<'_, Result<(), ApiError>> {
        self.rollback_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
}

struct NoUpstreamEvalAdapter {
    target_url: String,
}

impl RuntimeAdapter for NoUpstreamEvalAdapter {
    fn deploy(&self, _deployment: &Deployment) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
        let url = self.target_url.clone();
        Box::pin(async move { Ok(Some(url)) })
    }

    fn check_health(&self, _deployment: &Deployment) -> BoxFuture<'_, Result<bool, ApiError>> {
        Box::pin(async { Ok(true) })
    }

    fn resolve_upstream(
        &self,
        _project_id: Uuid,
        _environment: &str,
    ) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
        Box::pin(async { Ok(None) })
    }
}

fn candidate_router() -> Router {
    async fn health() -> &'static str {
        "ok"
    }
    async fn status() -> axum::Json<serde_json::Value> {
        axum::Json(serde_json::json!({
            "status": "ok",
            "services": [{"healthy": true}]
        }))
    }
    async fn broken() -> (StatusCode, &'static str) {
        (StatusCode::INTERNAL_SERVER_ERROR, "boom")
    }

    Router::new()
        .route("/health", get(health))
        .route("/api/status", get(status))
        .route("/api/broken", get(broken))
}

async fn spawn_candidate() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, candidate_router()).await;
    });
    (format!("http://{addr}"), handle)
}

async fn spawn_mock_github(
    files: HashMap<String, (StatusCode, String)>,
) -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let files = Arc::new(files);
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = seen.clone();
    let app = Router::new().fallback(move |uri: Uri| {
        let files = files.clone();
        let seen = seen_clone.clone();
        async move {
            let path_and_query = uri
                .path_and_query()
                .map(|pq| pq.as_str().to_string())
                .unwrap_or_else(|| uri.path().to_string());
            seen.lock().unwrap().push(path_and_query);
            let path = uri.path();
            let marker = "/contents/";
            let file = path
                .find(marker)
                .map(|idx| &path[idx + marker.len()..])
                .unwrap_or("");
            match files.get(file) {
                Some((status, body)) => (*status, body.clone()).into_response(),
                None => (StatusCode::NOT_FOUND, "not found".to_string()).into_response(),
            }
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), seen, handle)
}

type KvMap = Arc<Mutex<HashMap<String, Vec<u8>>>>;

async fn spawn_mock_kv() -> (CloudflareKvClient, KvMap, tokio::task::JoinHandle<()>) {
    let store: KvMap = Arc::new(Mutex::new(HashMap::new()));

    async fn mock_kv(
        axum::extract::State(store): axum::extract::State<KvMap>,
        axum::extract::Path((_account, _ns, key)): axum::extract::Path<(String, String, String)>,
        method: Method,
        body: Bytes,
    ) -> impl IntoResponse {
        let mut map = store.lock().unwrap();
        match method {
            Method::GET => map
                .get(&key)
                .cloned()
                .map(|v| (StatusCode::OK, Bytes::from(v)).into_response())
                .unwrap_or_else(|| StatusCode::NOT_FOUND.into_response()),
            Method::PUT => {
                map.insert(key, body.to_vec());
                StatusCode::OK.into_response()
            }
            Method::DELETE => match map.remove(&key) {
                Some(_) => StatusCode::OK.into_response(),
                None => StatusCode::NOT_FOUND.into_response(),
            },
            _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
        }
    }

    let app = Router::new()
        .route(
            "/accounts/{account}/storage/kv/namespaces/{ns}/values/{key}",
            any(mock_kv),
        )
        .with_state(store.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = CloudflareKvClient::new(CloudflareKvConfig {
        account_id: "acc-test".to_string(),
        api_token: "token-test".to_string(),
        namespace_id: "ns-test".to_string(),
        api_base_url: format!("http://{addr}"),
    });

    (client, store, handle)
}

fn make_project(subdomain: &str) -> Project {
    let now = Utc::now();
    Project {
        id: Uuid::new_v4(),
        name: format!("proj-{subdomain}"),
        repo_url: format!("https://github.com/acme/{subdomain}"),
        default_branch: "main".to_string(),
        root_dir: None,
        project_mode: ProjectMode::Backend,
        frontend_repo_url: None,
        frontend_root_dir: None,
        frontend_build_output: Some("dist".to_string()),
        backend_root_dir: None,
        strip_api_prefix: false,
        edge_cache_enabled: true,
        eval_gate_enabled: true,
        subdomain: Some(subdomain.to_string()),
        owner_github_id: None,
        owner_username: None,
        github_installation_id: None,
        created_at: now,
        updated_at: now,
    }
}

async fn seed_healthy_deployment(
    store: &Arc<dyn ProjectStore>,
    project_id: Uuid,
    commit_sha: &str,
    target_url: &str,
) -> Deployment {
    let now = Utc::now();
    store
        .create_deployment(Deployment {
            id: Uuid::new_v4(),
            project_id,
            build_id: None,
            environment: "production".to_string(),
            commit_sha: commit_sha.to_string(),
            target_type: TargetType::default(),
            status: DeploymentStatus::Healthy,
            target_url: Some(target_url.to_string()),
            frontend_deploy_prefix: None,
            created_at: now,
            started_at: Some(now),
            finished_at: Some(now),
            failure_reason: None,
            eval_status: None,
            eval_pass_rate: None,
            eval_summary: None,
        })
        .await
        .unwrap()
}

fn valid_config() -> (StatusCode, String) {
    (
        StatusCode::OK,
        r#"{
            "min_pass_rate": 1.0,
            "timeout_ms": 5000,
            "cases": [
                {
                    "name": "Status JSON",
                    "method": "GET",
                    "path": "/api/status",
                    "expect_status": 200,
                    "expect_json_path": {"status": "ok", "services.0.healthy": true}
                },
                {
                    "name": "Contains healthy",
                    "method": "GET",
                    "path": "/api/status",
                    "expect_contains": "healthy",
                    "expect_not_contains": "error"
                }
            ]
        }"#
        .to_string(),
    )
}

fn failing_config() -> (StatusCode, String) {
    (
        StatusCode::OK,
        r#"{
            "min_pass_rate": 0.8,
            "cases": [
                {"name": "Status ok", "path": "/api/status", "expect_status": 200},
                {"name": "Broken fails", "path": "/api/broken", "expect_status": 200}
            ]
        }"#
        .to_string(),
    )
}

#[tokio::test]
async fn repo_without_eval_config_flips_kv_and_marks_healthy() {
    let (candidate_url, candidate_server) = spawn_candidate().await;
    let (github_url, _seen, github_server) = spawn_mock_github(HashMap::new()).await;
    let (kv, _kv_map, kv_server) = spawn_mock_kv().await;

    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter: Arc<dyn RuntimeAdapter> = Arc::new(EvalTestAdapter::new(candidate_url.clone()));
    let project = store
        .create_project(make_project("eval-none"))
        .await
        .unwrap();

    let deployment = execute_deployment_with_options(
        &store,
        &adapter,
        project.id,
        "sha-no-eval",
        DeployOptions {
            cf_kv: Some(&kv),
            github_api_base: Some(&github_url),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert_eq!(deployment.status, DeploymentStatus::Healthy);
    assert_eq!(deployment.eval_status, None);
    assert_eq!(deployment.eval_pass_rate, None);
    assert_eq!(deployment.eval_summary, None);

    let route = kv.get_route("eval-none").await.unwrap().unwrap();
    assert_eq!(route.backend_url.as_deref(), Some(candidate_url.as_str()));

    candidate_server.abort();
    github_server.abort();
    kv_server.abort();
}

#[tokio::test]
async fn project_with_eval_gate_disabled_skips_evals_and_promotes() {
    let (candidate_url, candidate_server) = spawn_candidate().await;
    let mut files = HashMap::new();
    files.insert("shipyard.eval.json".to_string(), failing_config());
    let (github_url, seen, github_server) = spawn_mock_github(files).await;
    let (kv, _kv_map, kv_server) = spawn_mock_kv().await;

    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter: Arc<dyn RuntimeAdapter> = Arc::new(EvalTestAdapter::new(candidate_url.clone()));
    let project = store
        .create_project(make_project("eval-disabled"))
        .await
        .unwrap();
    let disabled = store
        .update_project(
            project.id,
            ProjectUpdate {
                eval_gate_enabled: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!disabled.eval_gate_enabled);

    let deployment = execute_deployment_with_options(
        &store,
        &adapter,
        project.id,
        "sha-disabled",
        DeployOptions {
            cf_kv: Some(&kv),
            github_api_base: Some(&github_url),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert_eq!(deployment.status, DeploymentStatus::Healthy);
    assert_eq!(deployment.eval_status, None);
    assert!(seen.lock().unwrap().is_empty());
    let route = kv.get_route("eval-disabled").await.unwrap().unwrap();
    assert_eq!(route.backend_url.as_deref(), Some(candidate_url.as_str()));

    candidate_server.abort();
    github_server.abort();
    kv_server.abort();
}

#[tokio::test]
async fn unresolved_candidate_upstream_blocks_gate_instead_of_grading_live_url() {
    let (candidate_url, candidate_server) = spawn_candidate().await;
    let mut files = HashMap::new();
    files.insert("shipyard.eval.json".to_string(), valid_config());
    let (github_url, _seen, github_server) = spawn_mock_github(files).await;
    let (kv, _kv_map, kv_server) = spawn_mock_kv().await;

    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter: Arc<dyn RuntimeAdapter> = Arc::new(NoUpstreamEvalAdapter {
        target_url: candidate_url.clone(),
    });
    let project = store
        .create_project(make_project("eval-no-upstream"))
        .await
        .unwrap();

    let deployment = execute_deployment_with_options(
        &store,
        &adapter,
        project.id,
        "sha-no-upstream",
        DeployOptions {
            cf_kv: Some(&kv),
            github_api_base: Some(&github_url),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert_eq!(deployment.status, DeploymentStatus::Failed);
    assert_eq!(deployment.eval_status, Some(EvalStatus::Error));
    assert!(
        deployment
            .failure_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("could not resolve a candidate upstream URL"))
    );
    assert!(kv.get_route("eval-no-upstream").await.unwrap().is_none());

    candidate_server.abort();
    github_server.abort();
    kv_server.abort();
}

#[tokio::test]
async fn passing_eval_config_persists_results_and_flips_kv() {
    let (candidate_url, candidate_server) = spawn_candidate().await;
    let mut files = HashMap::new();
    files.insert("shipyard.eval.json".to_string(), valid_config());
    let (github_url, seen, github_server) = spawn_mock_github(files).await;
    let (kv, _kv_map, kv_server) = spawn_mock_kv().await;

    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter: Arc<dyn RuntimeAdapter> = Arc::new(EvalTestAdapter::new(candidate_url.clone()));
    let project = store
        .create_project(make_project("eval-pass"))
        .await
        .unwrap();

    let deployment = execute_deployment_with_options(
        &store,
        &adapter,
        project.id,
        "sha-good",
        DeployOptions {
            cf_kv: Some(&kv),
            github_api_base: Some(&github_url),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert_eq!(deployment.status, DeploymentStatus::Healthy);
    assert_eq!(deployment.eval_status, Some(EvalStatus::Passed));
    assert_eq!(deployment.eval_pass_rate, Some(1.0));
    let summary = deployment.eval_summary.clone().unwrap();
    assert_eq!(summary["total"], 2);
    assert_eq!(summary["passed"], 2);
    assert_eq!(summary["failed"], 0);
    assert_eq!(summary["min_pass_rate"], 1.0);
    let cases = summary["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 2);
    assert_eq!(cases[0]["name"], "Status JSON");
    assert_eq!(cases[0]["passed"], true);
    assert_eq!(cases[0]["status_code"], 200);
    assert!(cases[0]["latency_ms"].is_u64());
    assert_eq!(cases[0]["reasons"].as_array().unwrap().len(), 0);

    let route = kv.get_route("eval-pass").await.unwrap().unwrap();
    assert_eq!(route.backend_url.as_deref(), Some(candidate_url.as_str()));
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .any(|path| path == "/repos/acme/eval-pass/contents/shipyard.eval.json?ref=sha-good")
    );

    candidate_server.abort();
    github_server.abort();
    kv_server.abort();
}

#[tokio::test]
async fn failing_eval_config_skips_kv_flip_and_auto_rolls_back() {
    let (candidate_url, candidate_server) = spawn_candidate().await;
    let mut files = HashMap::new();
    files.insert("shipyard.eval.json".to_string(), failing_config());
    let (github_url, _seen, github_server) = spawn_mock_github(files).await;
    let (kv, _kv_map, kv_server) = spawn_mock_kv().await;

    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = Arc::new(EvalTestAdapter::new(candidate_url.clone()));
    let adapter_dyn: Arc<dyn RuntimeAdapter> = adapter.clone();
    let project = store
        .create_project(make_project("eval-fail"))
        .await
        .unwrap();
    let previous_url = "http://127.0.0.1:65530";
    let previous = seed_healthy_deployment(&store, project.id, "sha-v1", previous_url).await;
    kv.put_route(
        "eval-fail",
        &EdgeRouteRecord {
            project_id: project.id,
            mode: ProjectMode::Backend,
            active_deploy: None,
            backend_url: Some(previous_url.to_string()),
            strip_api_prefix: false,
            cache_enabled: true,
        },
    )
    .await
    .unwrap();

    let rolled_back = execute_deployment_with_options(
        &store,
        &adapter_dyn,
        project.id,
        "sha-v2",
        DeployOptions {
            cf_kv: Some(&kv),
            github_api_base: Some(&github_url),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert_eq!(rolled_back.status, DeploymentStatus::RolledBack);
    assert_eq!(rolled_back.eval_status, Some(EvalStatus::Failed));
    assert_eq!(rolled_back.eval_pass_rate, Some(0.5));
    let summary = rolled_back.eval_summary.clone().unwrap();
    assert_eq!(summary["total"], 2);
    assert_eq!(summary["passed"], 1);
    assert_eq!(summary["failed"], 1);
    assert_eq!(summary["min_pass_rate"], 0.8);
    let cases = summary["cases"].as_array().unwrap();
    assert_eq!(cases[1]["passed"], false);
    assert_eq!(cases[1]["status_code"], 500);
    assert!(
        cases[1]["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason
                .as_str()
                .is_some_and(|text| text.contains("expected status 200, got 500")))
    );
    assert_eq!(
        rolled_back.failure_reason.as_deref(),
        Some("Eval gate failed: 1/2 cases passed (50.0% < 80.0%)")
    );
    assert_eq!(adapter.rollback_calls(), 1);

    // Live route still points at the previous healthy release, which remains healthy.
    let route = kv.get_route("eval-fail").await.unwrap().unwrap();
    assert_eq!(route.backend_url.as_deref(), Some(previous_url));
    let refreshed_previous = store.get_deployment(previous.id).await.unwrap().unwrap();
    assert_eq!(refreshed_previous.status, DeploymentStatus::Healthy);
    let stored_v2 = store.get_deployment(rolled_back.id).await.unwrap().unwrap();
    assert_eq!(stored_v2.eval_status, Some(EvalStatus::Failed));
    assert_eq!(stored_v2.eval_pass_rate, Some(0.5));

    candidate_server.abort();
    github_server.abort();
    kv_server.abort();
}

#[tokio::test]
async fn malformed_eval_config_records_error_and_auto_rolls_back() {
    let (candidate_url, candidate_server) = spawn_candidate().await;
    let mut files = HashMap::new();
    files.insert(
        "shipyard.eval.json".to_string(),
        (StatusCode::OK, "{ definitely not json".to_string()),
    );
    let (github_url, _seen, github_server) = spawn_mock_github(files).await;
    let (kv, _kv_map, kv_server) = spawn_mock_kv().await;

    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let adapter = Arc::new(EvalTestAdapter::new(candidate_url.clone()));
    let adapter_dyn: Arc<dyn RuntimeAdapter> = adapter.clone();
    let project = store
        .create_project(make_project("eval-malformed"))
        .await
        .unwrap();
    let previous_url = "http://127.0.0.1:65531";
    seed_healthy_deployment(&store, project.id, "sha-v1", previous_url).await;
    kv.put_route(
        "eval-malformed",
        &EdgeRouteRecord {
            project_id: project.id,
            mode: ProjectMode::Backend,
            active_deploy: None,
            backend_url: Some(previous_url.to_string()),
            strip_api_prefix: false,
            cache_enabled: true,
        },
    )
    .await
    .unwrap();

    let rolled_back = execute_deployment_with_options(
        &store,
        &adapter_dyn,
        project.id,
        "sha-v2",
        DeployOptions {
            cf_kv: Some(&kv),
            github_api_base: Some(&github_url),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert_eq!(rolled_back.status, DeploymentStatus::RolledBack);
    assert_eq!(rolled_back.eval_status, Some(EvalStatus::Error));
    assert_eq!(rolled_back.eval_pass_rate, None);
    assert!(rolled_back.eval_summary.as_ref().unwrap()["error"].is_string());
    assert!(
        rolled_back
            .failure_reason
            .as_deref()
            .is_some_and(|reason| reason.starts_with("Eval gate error:"))
    );
    assert_eq!(adapter.rollback_calls(), 1);

    let route = kv.get_route("eval-malformed").await.unwrap().unwrap();
    assert_eq!(route.backend_url.as_deref(), Some(previous_url));

    candidate_server.abort();
    github_server.abort();
    kv_server.abort();
}

#[tokio::test]
async fn manual_deploy_route_wires_eval_gate_from_configured_github_base() {
    let (candidate_url, candidate_server) = spawn_candidate().await;
    let mut files = HashMap::new();
    files.insert("shipyard.eval.json".to_string(), failing_config());
    let (github_url, _seen, github_server) = spawn_mock_github(files).await;
    let (kv, _kv_map, kv_server) = spawn_mock_kv().await;

    let adapter = Arc::new(EvalTestAdapter::new(candidate_url.clone()));
    let state = AppState::in_memory_with_adapter(adapter)
        .with_cf_kv(Some(kv.clone()))
        .with_github_config(github_url);
    let project = state
        .store
        .create_project(make_project("eval-route"))
        .await
        .unwrap();
    let app = create_app(state.clone());

    let payload = serde_json::json!({
        "project_id": project.id,
        "commit_sha": "sha-route",
        "environment": "production"
    });
    let response = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/deployments")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(json["status"], "failed");
    assert_eq!(json["eval_status"], "failed");
    assert_eq!(json["eval_pass_rate"], 0.5);
    assert!(kv.get_route("eval-route").await.unwrap().is_none());

    candidate_server.abort();
    github_server.abort();
    kv_server.abort();
}

#[tokio::test]
async fn llm_judge_and_rag_eval_uses_project_byok_env_var_and_records_scores() {
    let judge_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let judge_addr = judge_listener.local_addr().unwrap();
    let judge_router = Router::new().route(
        "/chat/completions",
        axum::routing::post(|| async {
            axum::Json(serde_json::json!({
                "choices": [{
                    "message": {
                        "content": r#"{"score": 0.95, "reason": "Answer is grounded in the context."}"#
                    }
                }]
            }))
        }),
    );
    let judge_server = tokio::spawn(async move {
        let _ = axum::serve(judge_listener, judge_router).await;
    });
    let judge_base = format!("http://{judge_addr}");

    let (candidate_url, candidate_server) = spawn_candidate().await;
    let eval_json = serde_json::json!({
        "min_pass_rate": 1.0,
        "judge": {
            "api_key_env": "CUSTOM_JUDGE_KEY",
            "base_url": judge_base,
            "model": "gpt-4o-mini",
            "min_score": 0.8
        },
        "cases": [
            {
                "name": "Status groundedness",
                "method": "GET",
                "path": "/api/status",
                "response_path": "status",
                "expect_criteria": "Reports ok status",
                "context": "Service status is ok."
            }
        ]
    })
    .to_string();

    let mut files = HashMap::new();
    files.insert(
        "shipyard.eval.json".to_string(),
        (StatusCode::OK, eval_json),
    );
    let (github_url, _seen, github_server) = spawn_mock_github(files).await;
    let (kv, _kv_map, kv_server) = spawn_mock_kv().await;

    let store: Arc<dyn ProjectStore> = Arc::new(MemoryProjectStore::new());
    let project = store.create_project(make_project("eval-ai")).await.unwrap();
    let adapter: Arc<dyn RuntimeAdapter> = Arc::new(EvalTestAdapter::new(candidate_url.clone()));

    // 1. Without CUSTOM_JUDGE_KEY set in project env vars, gate fails cleanly with EvalStatus::Error.
    let missing_key_dep = execute_deployment_with_options(
        &store,
        &adapter,
        project.id,
        "sha-missing-key",
        DeployOptions {
            cf_kv: Some(&kv),
            github_api_base: Some(&github_url),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(missing_key_dep.status, DeploymentStatus::Failed);
    assert_eq!(missing_key_dep.eval_status, Some(EvalStatus::Error));
    assert!(
        missing_key_dep
            .failure_reason
            .as_deref()
            .is_some_and(|r| r.contains("CUSTOM_JUDGE_KEY"))
    );
    assert!(kv.get_route("eval-ai").await.unwrap().is_none());

    // 2. After adding CUSTOM_JUDGE_KEY to project env vars, judge runs and promotes release.
    let mut vars = std::collections::BTreeMap::new();
    vars.insert("CUSTOM_JUDGE_KEY".to_string(), "sk-test-byok".to_string());
    store
        .upsert_env_vars(project.id, "production", &vars)
        .await
        .unwrap();

    let passed_dep = execute_deployment_with_options(
        &store,
        &adapter,
        project.id,
        "sha-ai-pass",
        DeployOptions {
            cf_kv: Some(&kv),
            github_api_base: Some(&github_url),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(passed_dep.status, DeploymentStatus::Healthy);
    assert_eq!(passed_dep.eval_status, Some(EvalStatus::Passed));
    assert_eq!(passed_dep.eval_pass_rate, Some(1.0));
    let summary = passed_dep.eval_summary.as_ref().unwrap();
    assert_eq!(summary["avg_score"], 0.95);
    assert_eq!(summary["judge_model"], "gpt-4o-mini");
    assert_eq!(summary["cases"][0]["score"], 0.95);
    assert!(kv.get_route("eval-ai").await.unwrap().is_some());

    judge_server.abort();
    candidate_server.abort();
    github_server.abort();
    kv_server.abort();
}
