#![allow(dead_code)]

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{Path, State},
    http::{Method, Request, StatusCode, header},
    response::{IntoResponse, Response},
    routing::any,
};
use chrono::Utc;
use hmac::{Hmac, Mac};
use http_body_util::BodyExt;
use serde_json::Value;
use sha2::Sha256;
use shipyard_api::{
    auth::{AuthUser, sign_jwt},
    cloudflare::{CloudflareKvClient, CloudflareKvConfig},
    models::{
        Build, BuildStatus, BuildTarget, Deployment, DeploymentStatus, Project, ProjectMode,
        TargetType,
    },
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tower::ServiceExt;
use uuid::Uuid;

pub async fn response_json(resp: Response) -> Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

pub async fn send(app: &Router, req: Request<Body>) -> Response {
    app.clone().oneshot(req).await.unwrap()
}

pub fn req_empty(method: &str, uri: &str, bearer: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tok) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    builder.body(Body::empty()).unwrap()
}

pub fn req_json(method: &str, uri: &str, body: Value, bearer: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(tok) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    builder.body(Body::from(body.to_string())).unwrap()
}

pub async fn get(app: &Router, uri: &str) -> Response {
    send(app, req_empty("GET", uri, None)).await
}

pub async fn get_auth(app: &Router, uri: &str, token: &str) -> Response {
    send(app, req_empty("GET", uri, Some(token))).await
}

pub async fn post_empty(app: &Router, uri: &str) -> Response {
    send(app, req_empty("POST", uri, None)).await
}

pub async fn post_empty_auth(app: &Router, uri: &str, token: &str) -> Response {
    send(app, req_empty("POST", uri, Some(token))).await
}

pub async fn post_json(app: &Router, uri: &str, body: Value) -> Response {
    send(app, req_json("POST", uri, body, None)).await
}

pub async fn post_json_auth(app: &Router, uri: &str, body: Value, token: &str) -> Response {
    send(app, req_json("POST", uri, body, Some(token))).await
}

pub async fn put_json(app: &Router, uri: &str, body: Value) -> Response {
    send(app, req_json("PUT", uri, body, None)).await
}

pub async fn put_json_auth(app: &Router, uri: &str, body: Value, token: &str) -> Response {
    send(app, req_json("PUT", uri, body, Some(token))).await
}

pub async fn patch_json(app: &Router, uri: &str, body: Value) -> Response {
    send(app, req_json("PATCH", uri, body, None)).await
}

pub async fn patch_json_auth(app: &Router, uri: &str, body: Value, token: &str) -> Response {
    send(app, req_json("PATCH", uri, body, Some(token))).await
}

pub async fn delete(app: &Router, uri: &str) -> Response {
    send(app, req_empty("DELETE", uri, None)).await
}

pub async fn delete_auth(app: &Router, uri: &str, token: &str) -> Response {
    send(app, req_empty("DELETE", uri, Some(token))).await
}

pub async fn create_project_api(app: &Router, payload: Value) -> Value {
    let resp = post_json(app, "/projects", payload).await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    response_json(resp).await
}

pub fn sign_webhook(secret: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

pub async fn post_webhook(
    app: &Router,
    secret: &str,
    event: &str,
    delivery: Option<&str>,
    body: &str,
) -> Response {
    let mut builder = Request::builder()
        .uri("/webhooks/github")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-github-event", event)
        .header("x-hub-signature-256", sign_webhook(secret, body.as_bytes()));
    if let Some(id) = delivery {
        builder = builder.header("x-github-delivery", id);
    }
    send(app, builder.body(Body::from(body.to_string())).unwrap()).await
}

pub fn make_user(github_id: i64, username: &str) -> AuthUser {
    AuthUser {
        github_id,
        username: username.to_string(),
        avatar_url: None,
        email: None,
    }
}

pub fn jwt_for(github_id: i64, username: &str, secret: &str) -> String {
    sign_jwt(&make_user(github_id, username), secret, 3600).unwrap()
}

pub fn make_project(name: &str, repo_url: &str) -> Project {
    let now = Utc::now();
    Project {
        id: Uuid::new_v4(),
        name: name.to_string(),
        repo_url: repo_url.to_string(),
        default_branch: "main".to_string(),
        root_dir: None,
        project_mode: ProjectMode::Backend,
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
    }
}

pub fn make_build(project_id: Uuid, commit_sha: &str) -> Build {
    Build {
        id: Uuid::new_v4(),
        project_id,
        commit_sha: commit_sha.to_string(),
        branch: "main".to_string(),
        status: BuildStatus::Queued,
        build_target: BuildTarget::Backend,
        image_digest: None,
        artifact_prefix: None,
        delivery_id: None,
        created_at: Utc::now(),
        started_at: None,
        finished_at: None,
        failure_reason: None,
    }
}

pub fn make_deployment(project_id: Uuid, commit_sha: &str, status: DeploymentStatus) -> Deployment {
    let now = Utc::now();
    let started_at = (!matches!(status, DeploymentStatus::Queued)).then_some(now);
    let finished_at = matches!(
        status,
        DeploymentStatus::Healthy
            | DeploymentStatus::Failed
            | DeploymentStatus::RolledBack
            | DeploymentStatus::Superseded
    )
    .then_some(now);
    Deployment {
        id: Uuid::new_v4(),
        project_id,
        build_id: None,
        environment: "production".to_string(),
        commit_sha: commit_sha.to_string(),
        target_type: TargetType::default(),
        status,
        target_url: None,
        frontend_deploy_prefix: None,
        created_at: now,
        started_at,
        finished_at,
        failure_reason: None,
        eval_status: None,
        eval_pass_rate: None,
        eval_summary: None,
    }
}

pub async fn spawn_router_with_port(router: Router) -> (u16, String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (addr.port(), format!("http://{addr}"), handle)
}

pub async fn spawn_router(router: Router) -> (String, JoinHandle<()>) {
    let (_, url, handle) = spawn_router_with_port(router).await;
    (url, handle)
}

pub type KvMap = Arc<Mutex<HashMap<String, Vec<u8>>>>;

#[derive(Default)]
pub struct KvFaults {
    pub fail_get: bool,
    pub fail_put: bool,
    pub fail_delete: bool,
}

pub async fn spawn_mock_kv() -> (
    CloudflareKvClient,
    KvMap,
    Arc<Mutex<KvFaults>>,
    JoinHandle<()>,
) {
    let store: KvMap = Arc::new(Mutex::new(HashMap::new()));
    let faults = Arc::new(Mutex::new(KvFaults::default()));

    #[derive(Clone)]
    struct KvState {
        store: KvMap,
        faults: Arc<Mutex<KvFaults>>,
    }

    async fn mock_kv(
        State(st): State<KvState>,
        Path((_account, _ns, key)): Path<(String, String, String)>,
        method: Method,
        body: Bytes,
    ) -> impl IntoResponse {
        {
            let f = st.faults.lock().unwrap();
            if (method == Method::GET && f.fail_get)
                || (method == Method::PUT && f.fail_put)
                || (method == Method::DELETE && f.fail_delete)
            {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        }
        let mut map = st.store.lock().unwrap();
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

    let router = Router::new()
        .route(
            "/accounts/{account}/storage/kv/namespaces/{ns}/values/{key}",
            any(mock_kv),
        )
        .with_state(KvState {
            store: store.clone(),
            faults: faults.clone(),
        });
    let (base_url, handle) = spawn_router(router).await;
    let client = CloudflareKvClient::new(CloudflareKvConfig {
        account_id: "acc-test".to_string(),
        api_token: "token-test".to_string(),
        namespace_id: "ns-test".to_string(),
        api_base_url: base_url,
    });
    (client, store, faults, handle)
}
