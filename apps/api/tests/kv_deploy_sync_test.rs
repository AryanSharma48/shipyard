use axum::{
    Router,
    body::{Body, Bytes},
    extract::{Path, Query, State},
    http::{HeaderMap, Method, Request, StatusCode, header},
    response::IntoResponse,
    routing::any,
};
use chrono::Utc;
use shipyard_api::adapter::{MockRuntimeAdapter, RuntimeAdapter};
use shipyard_api::builder::BuildWorker;
use shipyard_api::cloudflare::{CloudflareKvClient, CloudflareKvConfig, EdgeRouteRecord};
use shipyard_api::error::ApiError;
use shipyard_api::models::{
    Build, BuildStatus, BuildTarget, Deployment, DeploymentStatus, Project, ProjectMode,
};
use shipyard_api::queue::BuildJob;
use shipyard_api::r2::{R2Client, R2Config};
use shipyard_api::store::BoxFuture;
use shipyard_api::{AppState, create_app};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type KvMap = Arc<Mutex<HashMap<String, Vec<u8>>>>;

async fn spawn_mock_kv() -> (CloudflareKvClient, KvMap, tokio::task::JoinHandle<()>) {
    let store: KvMap = Arc::new(Mutex::new(HashMap::new()));

    async fn mock_kv(
        State(store): State<KvMap>,
        Path((_account, _ns, key)): Path<(String, String, String)>,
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
    let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let client = CloudflareKvClient::new(CloudflareKvConfig {
        account_id: "acc-test".to_string(),
        api_token: "token-test".to_string(),
        namespace_id: "ns-test".to_string(),
        api_base_url: format!("http://{addr}"),
    });

    (client, store, handle)
}

struct CountingAdapter {
    inner: MockRuntimeAdapter,
    deploy_calls: AtomicUsize,
}

impl CountingAdapter {
    fn new() -> Self {
        Self {
            inner: MockRuntimeAdapter::new(),
            deploy_calls: AtomicUsize::new(0),
        }
    }

    fn deploy_calls(&self) -> usize {
        self.deploy_calls.load(Ordering::SeqCst)
    }
}

impl RuntimeAdapter for CountingAdapter {
    fn deploy(&self, deployment: &Deployment) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
        self.deploy_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.deploy(deployment)
    }

    fn check_health(&self, deployment: &Deployment) -> BoxFuture<'_, Result<bool, ApiError>> {
        self.inner.check_health(deployment)
    }

    fn rollback(
        &self,
        failed_deployment: &Deployment,
        previous_healthy: Option<&Deployment>,
    ) -> BoxFuture<'_, Result<(), ApiError>> {
        self.inner.rollback(failed_deployment, previous_healthy)
    }
}

fn make_project(mode: ProjectMode, subdomain: &str, frontend_repo_url: Option<&str>) -> Project {
    let now = Utc::now();
    Project {
        id: Uuid::new_v4(),
        name: format!("proj-{subdomain}"),
        repo_url: format!("https://github.com/acme/{subdomain}-backend"),
        default_branch: "main".to_string(),
        root_dir: None,
        project_mode: mode,
        frontend_repo_url: frontend_repo_url.map(str::to_string),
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

async fn enqueue_build(
    state: &AppState,
    project: &Project,
    target: BuildTarget,
    commit_sha: &str,
    delivery_id: Option<&str>,
) -> Build {
    let build = state
        .store
        .create_build(Build {
            id: Uuid::new_v4(),
            project_id: project.id,
            commit_sha: commit_sha.to_string(),
            branch: "main".to_string(),
            status: BuildStatus::Queued,
            build_target: target,
            image_digest: None,
            artifact_prefix: None,
            delivery_id: delivery_id.map(str::to_string),
            created_at: Utc::now(),
            started_at: None,
            finished_at: None,
            failure_reason: None,
        })
        .await
        .unwrap();

    let job = BuildJob::new(
        build.id,
        project.id,
        commit_sha.to_string(),
        "main".to_string(),
        project.repo_url.clone(),
    )
    .with_target(target);
    state.queue.enqueue(job).await.unwrap();
    build
}

#[tokio::test]
async fn atomic_monorepo_deploy_flips_kv_only_after_both_builds_and_health_pass() {
    let (kv, _kv_map, kv_server) = spawn_mock_kv().await;
    let adapter = Arc::new(MockRuntimeAdapter::new());
    let state = AppState::in_memory_with_adapter(adapter.clone()).with_cf_kv(Some(kv.clone()));
    let project = state
        .store
        .create_project(make_project(ProjectMode::Fullstack, "mono-app", None))
        .await
        .unwrap();

    let worker = BuildWorker::with_adapter(
        state.store.clone(),
        state.queue.clone(),
        state.adapter.clone(),
    )
    .with_r2(None)
    .with_cf_kv(Some(kv.clone()));

    // v1 monorepo push: frontend + backend share a delivery_id.
    let fe_v1 = enqueue_build(
        &state,
        &project,
        BuildTarget::Frontend,
        "sha-v1",
        Some("deliv-1"),
    )
    .await;
    let be_v1 = enqueue_build(
        &state,
        &project,
        BuildTarget::Backend,
        "sha-v1",
        Some("deliv-1"),
    )
    .await;

    // 1. Frontend finishes first: live KV must NOT be touched yet.
    let (built_fe, dep_after_fe) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(built_fe.id, fe_v1.id);
    assert!(dep_after_fe.is_none());
    assert_eq!(kv.get_route("mono-app").await.unwrap(), None);

    // 2. Backend finishes second & /health passes: single atomic KV flip with both frontend + backend.
    let (built_be, dep_after_be) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(built_be.id, be_v1.id);
    let dep_v1 = dep_after_be.expect("coordinated deployment should run");
    assert_eq!(dep_v1.status, DeploymentStatus::Healthy);
    let expected_fe_v1 = format!("{}/{}/", project.id, fe_v1.id);
    assert_eq!(
        dep_v1.frontend_deploy_prefix.as_deref(),
        Some(expected_fe_v1.as_str())
    );

    let route_v1 = kv.get_route("mono-app").await.unwrap().unwrap();
    assert_eq!(
        route_v1.active_deploy.as_deref(),
        Some(expected_fe_v1.as_str())
    );
    assert!(route_v1.backend_url.is_some());

    // 3. v2 monorepo push where backend /health fails: KV must stay on v1!
    adapter.set_should_fail_health(true);
    let _fe_v2 = enqueue_build(
        &state,
        &project,
        BuildTarget::Frontend,
        "sha-v2",
        Some("deliv-2"),
    )
    .await;
    let _be_v2 = enqueue_build(
        &state,
        &project,
        BuildTarget::Backend,
        "sha-v2",
        Some("deliv-2"),
    )
    .await;

    let (_, dep_fe_v2) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert!(dep_fe_v2.is_none());

    let (_, dep_be_v2) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(dep_be_v2.unwrap().status, DeploymentStatus::RolledBack);

    // Live KV route is still v1 (unchanged).
    assert_eq!(kv.get_route("mono-app").await.unwrap(), Some(route_v1));

    kv_server.abort();
}

#[tokio::test]
async fn synchronized_rollback_flips_kv_back_to_previous_frontend_and_backend() {
    let (kv, _kv_map, kv_server) = spawn_mock_kv().await;
    let state = AppState::in_memory().with_cf_kv(Some(kv.clone()));
    let project = state
        .store
        .create_project(make_project(ProjectMode::Fullstack, "sync-rb", None))
        .await
        .unwrap();

    let worker = BuildWorker::with_adapter(
        state.store.clone(),
        state.queue.clone(),
        state.adapter.clone(),
    )
    .with_r2(None)
    .with_cf_kv(Some(kv.clone()));

    // Deploy v1
    let fe_v1 = enqueue_build(
        &state,
        &project,
        BuildTarget::Frontend,
        "sha-v1",
        Some("d-v1"),
    )
    .await;
    let be_v1 = enqueue_build(
        &state,
        &project,
        BuildTarget::Backend,
        "sha-v1",
        Some("d-v1"),
    )
    .await;
    worker.process_one_job_with_deployment().await.unwrap();
    let dep_v1 = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap()
        .1
        .unwrap();

    // Deploy v2 (supersedes v1)
    let fe_v2 = enqueue_build(
        &state,
        &project,
        BuildTarget::Frontend,
        "sha-v2",
        Some("d-v2"),
    )
    .await;
    let _be_v2 = enqueue_build(
        &state,
        &project,
        BuildTarget::Backend,
        "sha-v2",
        Some("d-v2"),
    )
    .await;
    worker.process_one_job_with_deployment().await.unwrap();
    worker.process_one_job_with_deployment().await.unwrap();

    let route_v2 = kv.get_route("sync-rb").await.unwrap().unwrap();
    assert_eq!(
        route_v2.active_deploy.as_deref(),
        Some(format!("{}/{}/", project.id, fe_v2.id).as_str())
    );

    // Roll back to superseded v1 via HTTP API
    let app = create_app(state.clone());
    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/deployments/{}/rollback", dep_v1.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let rolled: Deployment = serde_json::from_slice(&body).unwrap();
    assert_eq!(rolled.status, DeploymentStatus::Healthy);
    assert_eq!(rolled.build_id, Some(be_v1.id));
    assert_eq!(
        rolled.frontend_deploy_prefix.as_deref(),
        Some(format!("{}/{}/", project.id, fe_v1.id).as_str())
    );

    let route_after = kv.get_route("sync-rb").await.unwrap().unwrap();
    assert_eq!(
        route_after.active_deploy.as_deref(),
        Some(format!("{}/{}/", project.id, fe_v1.id).as_str())
    );
    assert!(route_after.backend_url.is_some());

    kv_server.abort();
}

#[tokio::test]
async fn separate_repo_frontend_push_reuses_live_backend_without_restarting_fargate() {
    let (kv, _kv_map, kv_server) = spawn_mock_kv().await;
    let adapter = Arc::new(CountingAdapter::new());
    let state = AppState::in_memory_with_adapter(adapter.clone()).with_cf_kv(Some(kv.clone()));
    let project = state
        .store
        .create_project(make_project(
            ProjectMode::Fullstack,
            "sep-app",
            Some("https://github.com/acme/sep-app-frontend"),
        ))
        .await
        .unwrap();

    let worker = BuildWorker::with_adapter(
        state.store.clone(),
        state.queue.clone(),
        state.adapter.clone(),
    )
    .with_r2(None)
    .with_cf_kv(Some(kv.clone()));

    // 1. Backend push deploys Fargate once.
    let be = enqueue_build(&state, &project, BuildTarget::Backend, "sha-be-1", None).await;
    let (_, be_dep) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(be_dep.unwrap().status, DeploymentStatus::Healthy);
    assert_eq!(adapter.deploy_calls(), 1);
    let live_backend_url = kv
        .get_route("sep-app")
        .await
        .unwrap()
        .unwrap()
        .backend_url
        .expect("backend_url must be live");

    // 2. Frontend-only push in separate repo updates KV without restarting Fargate.
    let fe = enqueue_build(&state, &project, BuildTarget::Frontend, "sha-fe-2", None).await;
    let (_, fe_dep) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    let fe_dep = fe_dep.expect("frontend-only deploy should succeed");
    assert_eq!(fe_dep.status, DeploymentStatus::Healthy);
    assert_eq!(fe_dep.build_id, Some(be.id));
    assert_eq!(
        adapter.deploy_calls(),
        1,
        "Fargate must not be restarted on frontend-only push"
    );

    let route = kv.get_route("sep-app").await.unwrap().unwrap();
    assert_eq!(
        route.active_deploy.as_deref(),
        Some(format!("{}/{}/", project.id, fe.id).as_str())
    );
    assert_eq!(
        route.backend_url.as_deref(),
        Some(live_backend_url.as_str())
    );

    kv_server.abort();
}

#[tokio::test]
async fn settings_update_and_project_delete_sync_cloudflare_kv() {
    let (kv, _kv_map, kv_server) = spawn_mock_kv().await;
    let state = AppState::in_memory().with_cf_kv(Some(kv.clone()));
    let project = state
        .store
        .create_project(make_project(ProjectMode::Static, "old-sub", None))
        .await
        .unwrap();

    // Seed an active route in KV for old-sub
    let initial = EdgeRouteRecord {
        project_id: project.id,
        mode: ProjectMode::Static,
        active_deploy: Some(format!("{}/build-1/", project.id)),
        backend_url: None,
        strip_api_prefix: false,
        cache_enabled: true,
    };
    kv.put_route("old-sub", &initial).await.unwrap();

    let app = create_app(state.clone());

    // PATCH settings + subdomain rename
    let patch_body = serde_json::json!({
        "strip_api_prefix": true,
        "edge_cache_enabled": false,
        "subdomain": "new-sub"
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/projects/{}", project.id))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(patch_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    assert_eq!(kv.get_route("old-sub").await.unwrap(), None);
    let renamed = kv.get_route("new-sub").await.unwrap().unwrap();
    assert!(renamed.strip_api_prefix);
    assert!(!renamed.cache_enabled);
    assert_eq!(renamed.active_deploy, initial.active_deploy);

    // DELETE project removes KV route
    let del_resp = app
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/projects/{}", project.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::NO_CONTENT);
    assert_eq!(kv.get_route("new-sub").await.unwrap(), None);

    kv_server.abort();
}

#[tokio::test]
async fn r2_pruning_protects_folder_still_referenced_by_kv() {
    let (kv, _kv_map, kv_server) = spawn_mock_kv().await;

    // Mock R2 server storing (key -> last_modified) and recording deletions.
    type R2Objects = Arc<Mutex<Vec<(String, String)>>>;
    type DeletedKeys = Arc<Mutex<HashSet<String>>>;

    let project = make_project(ProjectMode::Fullstack, "prune-guard", None);
    let pid = project.id;
    let objects: R2Objects = Arc::new(Mutex::new(vec![
        (
            format!("{pid}/d1/index.html"),
            "2026-01-01T00:00:00Z".into(),
        ),
        (
            format!("{pid}/d2/index.html"),
            "2026-01-02T00:00:00Z".into(),
        ),
        (
            format!("{pid}/d3/index.html"),
            "2026-01-03T00:00:00Z".into(),
        ),
        (
            format!("{pid}/d4/index.html"),
            "2026-01-04T00:00:00Z".into(),
        ),
        (
            format!("{pid}/d5/index.html"),
            "2026-01-05T00:00:00Z".into(),
        ),
        (
            format!("{pid}/d6/index.html"),
            "2026-01-06T00:00:00Z".into(),
        ),
        (
            format!("{pid}/d7/index.html"),
            "2026-01-07T00:00:00Z".into(),
        ),
    ]));
    let deleted: DeletedKeys = Arc::new(Mutex::new(HashSet::new()));

    // KV currently points to the OLDEST folder (d1) — e.g. after a rollback.
    kv.put_route(
        "prune-guard",
        &EdgeRouteRecord {
            project_id: pid,
            mode: ProjectMode::Fullstack,
            active_deploy: Some(format!("{pid}/d1/")),
            backend_url: Some("https://api.example.com/apps/prune-guard".into()),
            strip_api_prefix: false,
            cache_enabled: true,
        },
    )
    .await
    .unwrap();

    #[derive(Clone)]
    struct R2State {
        objects: R2Objects,
        deleted: DeletedKeys,
    }

    async fn mock_r2_list(
        State(st): State<R2State>,
        Query(_q): Query<HashMap<String, String>>,
    ) -> impl IntoResponse {
        let objs = st.objects.lock().unwrap();
        let mut xml = String::from("<ListBucketResult><IsTruncated>false</IsTruncated>");
        for (k, lm) in objs.iter() {
            xml.push_str(&format!(
                "<Contents><Key>{k}</Key><LastModified>{lm}</LastModified></Contents>"
            ));
        }
        xml.push_str("</ListBucketResult>");
        (StatusCode::OK, xml)
    }

    async fn mock_r2_delete(
        State(st): State<R2State>,
        Path((_bucket, key)): Path<(String, String)>,
        _headers: HeaderMap,
    ) -> impl IntoResponse {
        st.deleted.lock().unwrap().insert(key);
        StatusCode::NO_CONTENT
    }

    let r2_app = Router::new()
        .route("/{bucket}", axum::routing::get(mock_r2_list))
        .route("/{bucket}/{*key}", axum::routing::delete(mock_r2_delete))
        .with_state(R2State {
            objects: objects.clone(),
            deleted: deleted.clone(),
        });

    let r2_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let r2_addr = r2_listener.local_addr().unwrap();
    let r2_server = tokio::spawn(async move { axum::serve(r2_listener, r2_app).await.unwrap() });

    let r2_client = R2Client::new(R2Config {
        endpoint: format!("http://{r2_addr}"),
        bucket: "shipyard-static".to_string(),
        access_key_id: "key".to_string(),
        secret_access_key: "secret".to_string(),
    });

    let state = AppState::in_memory().with_cf_kv(Some(kv.clone()));
    state.store.create_project(project.clone()).await.unwrap();

    let worker = BuildWorker::with_adapter(
        state.store.clone(),
        state.queue.clone(),
        state.adapter.clone(),
    )
    .with_r2(Some(r2_client))
    .with_cf_kv(Some(kv.clone()));

    // Queue frontend + backend with same delivery_id so frontend build prunes R2 while KV still points to d1.
    let _fe = enqueue_build(
        &state,
        &project,
        BuildTarget::Frontend,
        "sha-new",
        Some("del-prune"),
    )
    .await;
    let _be = enqueue_build(
        &state,
        &project,
        BuildTarget::Backend,
        "sha-new",
        Some("del-prune"),
    )
    .await;

    worker.process_one_job_with_deployment().await.unwrap();

    let deleted_now = deleted.lock().unwrap();
    assert!(
        !deleted_now.contains(&format!("{pid}/d1/index.html")),
        "R2 folder referenced by live KV must never be pruned"
    );
    assert!(
        deleted_now.contains(&format!("{pid}/d2/index.html")),
        "Oldest unreferenced R2 folder beyond keep_count=5 should be pruned"
    );

    r2_server.abort();
    kv_server.abort();
}

#[derive(Default)]
struct FaultFlags {
    fail_get: bool,
    fail_put: bool,
    fail_delete: bool,
}

async fn spawn_faulty_kv() -> (
    CloudflareKvClient,
    KvMap,
    Arc<Mutex<FaultFlags>>,
    tokio::task::JoinHandle<()>,
) {
    let store: KvMap = Arc::new(Mutex::new(HashMap::new()));
    let flags = Arc::new(Mutex::new(FaultFlags::default()));

    #[derive(Clone)]
    struct FaultyState {
        store: KvMap,
        flags: Arc<Mutex<FaultFlags>>,
    }

    async fn mock_faulty_kv(
        State(st): State<FaultyState>,
        Path((_account, _ns, key)): Path<(String, String, String)>,
        method: Method,
        body: Bytes,
    ) -> impl IntoResponse {
        let f = st.flags.lock().unwrap();
        if (method == Method::GET && f.fail_get)
            || (method == Method::PUT && f.fail_put)
            || (method == Method::DELETE && f.fail_delete)
        {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        drop(f);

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

    let app = Router::new()
        .route(
            "/accounts/{account}/storage/kv/namespaces/{ns}/values/{key}",
            any(mock_faulty_kv),
        )
        .with_state(FaultyState {
            store: store.clone(),
            flags: flags.clone(),
        });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let client = CloudflareKvClient::new(CloudflareKvConfig {
        account_id: "acc-test".to_string(),
        api_token: "token-test".to_string(),
        namespace_id: "ns-test".to_string(),
        api_base_url: format!("http://{addr}"),
    });

    (client, store, flags, handle)
}

#[tokio::test]
async fn kv_get_error_on_legacy_fullstack_deploy_does_not_clobber_active_deploy() {
    let (kv, _kv_map, flags, kv_server) = spawn_faulty_kv().await;
    let state = AppState::in_memory().with_cf_kv(Some(kv.clone()));
    let project = state
        .store
        .create_project(make_project(
            ProjectMode::Fullstack,
            "legacy-fs",
            Some("https://github.com/acme/legacy-fs-fe"),
        ))
        .await
        .unwrap();

    // Seed a legacy healthy deployment with frontend_deploy_prefix = None (pre-0014 row)
    // and a live KV route holding the active frontend folder.
    let legacy_dep = state
        .store
        .create_deployment(Deployment {
            id: Uuid::new_v4(),
            project_id: project.id,
            build_id: None,
            environment: "production".to_string(),
            commit_sha: "sha-old".to_string(),
            target_type: Default::default(),
            status: DeploymentStatus::Healthy,
            target_url: Some("http://127.0.0.1:8080".to_string()),
            frontend_deploy_prefix: None,
            created_at: Utc::now(),
            started_at: Some(Utc::now()),
            finished_at: Some(Utc::now()),
            failure_reason: None,
            eval_status: None,
            eval_pass_rate: None,
            eval_summary: None,
        })
        .await
        .unwrap();
    assert_eq!(legacy_dep.status, DeploymentStatus::Healthy);

    let live_route = EdgeRouteRecord {
        project_id: project.id,
        mode: ProjectMode::Fullstack,
        active_deploy: Some(format!("{}/legacy-fe/", project.id)),
        backend_url: Some("http://127.0.0.1:8080".to_string()),
        strip_api_prefix: false,
        cache_enabled: true,
    };
    kv.put_route("legacy-fs", &live_route).await.unwrap();

    // Simulate transient KV GET 500 during backend-only deploy: must fail before touching KV.
    flags.lock().unwrap().fail_get = true;
    let res = shipyard_api::orchestrator::execute_deployment_with_options(
        &state.store,
        &state.adapter,
        project.id,
        "sha-new-be",
        shipyard_api::orchestrator::DeployOptions {
            cf_kv: Some(&kv),
            ..Default::default()
        },
    )
    .await;
    assert!(res.is_err(), "KV GET failure must abort deploy before flip");

    // Verify live KV route is still intact with active_deploy preserved.
    flags.lock().unwrap().fail_get = false;
    assert_eq!(kv.get_route("legacy-fs").await.unwrap(), Some(live_route));

    kv_server.abort();
}

#[test]
fn resolve_edge_backend_url_avoids_edge_subdomain_proxy_loop() {
    let project = make_project(ProjectMode::Fullstack, "my-app", None);
    let dep = Deployment {
        id: Uuid::new_v4(),
        project_id: project.id,
        build_id: Some(Uuid::new_v4()),
        environment: "production".to_string(),
        commit_sha: "abc123".to_string(),
        target_type: Default::default(),
        status: DeploymentStatus::Verifying,
        target_url: Some("https://proj-my-app.shipyardcloud.site/".to_string()),
        frontend_deploy_prefix: None,
        created_at: Utc::now(),
        started_at: None,
        finished_at: None,
        failure_reason: None,
        eval_status: None,
        eval_pass_rate: None,
        eval_summary: None,
    };

    // With SHIPYARD_PUBLIC_BASE_URL set, uses control-plane /apps/{project_id}.
    assert_eq!(
        shipyard_api::orchestrator::resolve_edge_backend_url_with_env(
            &project,
            &dep,
            Some("https://api.shipyardcloud.site/"),
            Some("shipyardcloud.site"),
        )
        .as_deref(),
        Some(format!("https://api.shipyardcloud.site/apps/{}", project.id).as_str())
    );

    // Without SHIPYARD_PUBLIC_BASE_URL, refuses to write edge-domain target_url back into KV.
    assert_eq!(
        shipyard_api::orchestrator::resolve_edge_backend_url_with_env(
            &project,
            &dep,
            None,
            Some("shipyardcloud.site"),
        ),
        None
    );

    // Non-edge direct URL (e.g. local mock / direct ALB) is still allowed when base URL is unset.
    let direct_dep = Deployment {
        target_url: Some("http://127.0.0.1:8080".to_string()),
        ..dep
    };
    assert_eq!(
        shipyard_api::orchestrator::resolve_edge_backend_url_with_env(
            &project,
            &direct_dep,
            None,
            Some("shipyardcloud.site"),
        )
        .as_deref(),
        Some("http://127.0.0.1:8080")
    );
}

#[tokio::test]
async fn monorepo_push_with_missing_backend_sibling_does_not_flip_kv_prematurely() {
    let (kv, _kv_map, kv_server) = spawn_mock_kv().await;
    let state = AppState::in_memory().with_cf_kv(Some(kv.clone()));
    let project = state
        .store
        .create_project(make_project(ProjectMode::Fullstack, "mono-partial", None))
        .await
        .unwrap();

    let worker = BuildWorker::with_adapter(
        state.store.clone(),
        state.queue.clone(),
        state.adapter.clone(),
    )
    .with_r2(None)
    .with_cf_kv(Some(kv.clone()));

    // Only frontend was enqueued (e.g. backend enqueue failed and was cancelled).
    let _fe = enqueue_build(
        &state,
        &project,
        BuildTarget::Frontend,
        "sha-partial",
        Some("deliv-partial"),
    )
    .await;

    let (_, dep) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert!(
        dep.is_none(),
        "Monorepo frontend must wait for sibling backend instead of flipping KV alone"
    );
    assert_eq!(kv.get_route("mono-partial").await.unwrap(), None);

    kv_server.abort();
}

#[tokio::test]
async fn patch_project_retry_reconciles_kv_and_tolerates_old_key_delete_error() {
    let (kv, _kv_map, flags, kv_server) = spawn_faulty_kv().await;
    let state = AppState::in_memory().with_cf_kv(Some(kv.clone()));
    let project = state
        .store
        .create_project(make_project(ProjectMode::Static, "retry-old", None))
        .await
        .unwrap();

    // Seed a healthy static deployment in DB so retry can reconstruct the route.
    state
        .store
        .create_deployment(Deployment {
            id: Uuid::new_v4(),
            project_id: project.id,
            build_id: None,
            environment: "production".to_string(),
            commit_sha: "sha-1".to_string(),
            target_type: Default::default(),
            status: DeploymentStatus::Healthy,
            target_url: None,
            frontend_deploy_prefix: Some(format!("{}/b1/", project.id)),
            created_at: Utc::now(),
            started_at: Some(Utc::now()),
            finished_at: Some(Utc::now()),
            failure_reason: None,
            eval_status: None,
            eval_pass_rate: None,
            eval_summary: None,
        })
        .await
        .unwrap();

    let app = create_app(state.clone());

    // First PATCH fails on KV PUT after DB commit.
    flags.lock().unwrap().fail_put = true;
    let patch_body = serde_json::json!({ "subdomain": "retry-new", "edge_cache_enabled": false });
    let resp1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/projects/{}", project.id))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(patch_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp1.status(), StatusCode::INTERNAL_SERVER_ERROR);

    // Retry the exact same PATCH after KV recovers: must write retry-new despite DB already updated.
    flags.lock().unwrap().fail_put = false;
    let resp2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/projects/{}", project.id))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(patch_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    let synced = kv.get_route("retry-new").await.unwrap().unwrap();
    assert!(!synced.cache_enabled);
    assert_eq!(
        synced.active_deploy.as_deref(),
        Some(format!("{}/b1/", project.id).as_str())
    );

    // Rename again while old-key DELETE returns 500: new key is written and PATCH still succeeds.
    flags.lock().unwrap().fail_delete = true;
    let rename_body = serde_json::json!({ "subdomain": "retry-final" });
    let resp3 = app
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/projects/{}", project.id))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(rename_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp3.status(), StatusCode::OK);
    assert!(kv.get_route("retry-final").await.unwrap().is_some());

    kv_server.abort();
}

#[tokio::test]
async fn rollback_to_legacy_fullstack_deployment_preserves_live_active_deploy() {
    let (kv, _kv_map, kv_server) = spawn_mock_kv().await;
    let adapter = Arc::new(MockRuntimeAdapter::new());
    let state = AppState::in_memory_with_adapter(adapter.clone()).with_cf_kv(Some(kv.clone()));
    let project = state
        .store
        .create_project(make_project(
            ProjectMode::Fullstack,
            "rb-legacy",
            Some("https://github.com/acme/rb-legacy-fe"),
        ))
        .await
        .unwrap();

    // Pre-0014 healthy deployment (frontend_deploy_prefix = None) + live KV route.
    state
        .store
        .create_deployment(Deployment {
            id: Uuid::new_v4(),
            project_id: project.id,
            build_id: Some(Uuid::new_v4()),
            environment: "production".to_string(),
            commit_sha: "sha-v1".to_string(),
            target_type: Default::default(),
            status: DeploymentStatus::Healthy,
            target_url: Some("http://127.0.0.1:8080".to_string()),
            frontend_deploy_prefix: None,
            created_at: Utc::now(),
            started_at: Some(Utc::now()),
            finished_at: Some(Utc::now()),
            failure_reason: None,
            eval_status: None,
            eval_pass_rate: None,
            eval_summary: None,
        })
        .await
        .unwrap();

    let live_fe = format!("{}/legacy-fe/", project.id);
    kv.put_route(
        "rb-legacy",
        &EdgeRouteRecord {
            project_id: project.id,
            mode: ProjectMode::Fullstack,
            active_deploy: Some(live_fe.clone()),
            backend_url: Some("http://127.0.0.1:8080".to_string()),
            strip_api_prefix: false,
            cache_enabled: true,
        },
    )
    .await
    .unwrap();

    // New backend deploy fails health check -> auto-rollback must NOT wipe active_deploy to None.
    adapter.set_should_fail_health(true);
    let dep = shipyard_api::orchestrator::execute_deployment_with_options(
        &state.store,
        &state.adapter,
        project.id,
        "sha-v2",
        shipyard_api::orchestrator::DeployOptions {
            cf_kv: Some(&kv),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(dep.status, DeploymentStatus::RolledBack);

    let after = kv.get_route("rb-legacy").await.unwrap().unwrap();
    assert_eq!(after.active_deploy.as_deref(), Some(live_fe.as_str()));

    kv_server.abort();
}

#[test]
fn select_stale_keys_protects_prefix_without_trailing_slash() {
    let objects = vec![
        ("p/d1/index.html".to_string(), "2026-01-01T00:00:00Z".into()),
        ("p/d2/index.html".to_string(), "2026-01-02T00:00:00Z".into()),
        ("p/d3/index.html".to_string(), "2026-01-03T00:00:00Z".into()),
    ];
    let stale = shipyard_api::r2::select_stale_keys(&objects, "p/", &["p/d1"], 1);
    assert_eq!(stale, vec!["p/d2/index.html".to_string()]);
}
