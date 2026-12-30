mod common;

use axum::{
    Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use common::{
    delete, make_build, make_deployment, make_project, patch_json, post_empty, spawn_mock_kv,
    spawn_router,
};
use serde_json::json;
use shipyard_api::adapter::{MockRuntimeAdapter, RuntimeAdapter};
use shipyard_api::builder::BuildWorker;
use shipyard_api::cloudflare::{CloudflareKvClient, EdgeRouteRecord};
use shipyard_api::error::ApiError;
use shipyard_api::models::{
    Build, BuildTarget, Deployment, DeploymentStatus, Project, ProjectMode,
};
use shipyard_api::orchestrator::{
    DeployOptions, execute_deployment_with_options, resolve_edge_backend_url_with_env,
};
use shipyard_api::queue::BuildJob;
use shipyard_api::r2::{R2Client, R2Config, select_stale_keys};
use shipyard_api::store::BoxFuture;
use shipyard_api::{AppState, create_app};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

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
        failed: &Deployment,
        previous: Option<&Deployment>,
    ) -> BoxFuture<'_, Result<(), ApiError>> {
        self.inner.rollback(failed, previous)
    }
}

fn mode_project(mode: ProjectMode, subdomain: &str, frontend_repo_url: Option<&str>) -> Project {
    let mut p = make_project(
        &format!("proj-{subdomain}"),
        &format!("https://github.com/acme/{subdomain}-backend"),
    );
    p.project_mode = mode;
    p.frontend_repo_url = frontend_repo_url.map(str::to_string);
    p.frontend_build_output = Some("dist".to_string());
    p.subdomain = Some(subdomain.to_string());
    p
}

fn make_worker(state: &AppState, kv: &CloudflareKvClient, r2: Option<R2Client>) -> BuildWorker {
    BuildWorker::with_adapter(
        state.store.clone(),
        state.queue.clone(),
        state.adapter.clone(),
    )
    .with_r2(r2)
    .with_cf_kv(Some(kv.clone()))
}

async fn enqueue_build(
    state: &AppState,
    project: &Project,
    target: BuildTarget,
    commit_sha: &str,
    delivery_id: Option<&str>,
) -> Build {
    let mut b = make_build(project.id, commit_sha);
    b.build_target = target;
    b.delivery_id = delivery_id.map(str::to_string);
    let build = state.store.create_build(b).await.unwrap();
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
    let (kv, _, _, kv_server) = spawn_mock_kv().await;
    let adapter = Arc::new(MockRuntimeAdapter::new());
    let state = AppState::in_memory_with_adapter(adapter.clone()).with_cf_kv(Some(kv.clone()));
    let project = state
        .store
        .create_project(mode_project(ProjectMode::Fullstack, "mono-app", None))
        .await
        .unwrap();
    let worker = make_worker(&state, &kv, None);

    // v1 monorepo push: frontend + backend share a delivery_id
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

    // 1. Frontend finishes first: live KV untouched
    let (built_fe, dep_fe) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(built_fe.id, fe_v1.id);
    assert!(dep_fe.is_none());
    assert_eq!(kv.get_route("mono-app").await.unwrap(), None);

    // 2. Backend finishes & /health passes: single atomic KV flip
    let (built_be, dep_be) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(built_be.id, be_v1.id);
    let dep_v1 = dep_be.expect("coordinated deployment should run");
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

    // 3. v2 monorepo push where backend /health fails: KV stays on v1
    adapter.set_should_fail_health(true);
    enqueue_build(
        &state,
        &project,
        BuildTarget::Frontend,
        "sha-v2",
        Some("deliv-2"),
    )
    .await;
    enqueue_build(
        &state,
        &project,
        BuildTarget::Backend,
        "sha-v2",
        Some("deliv-2"),
    )
    .await;

    assert!(
        worker
            .process_one_job_with_deployment()
            .await
            .unwrap()
            .unwrap()
            .1
            .is_none()
    );
    assert_eq!(
        worker
            .process_one_job_with_deployment()
            .await
            .unwrap()
            .unwrap()
            .1
            .unwrap()
            .status,
        DeploymentStatus::RolledBack
    );
    assert_eq!(kv.get_route("mono-app").await.unwrap(), Some(route_v1));

    kv_server.abort();
}

#[tokio::test]
async fn synchronized_rollback_flips_kv_back_to_previous_frontend_and_backend() {
    let (kv, _, _, kv_server) = spawn_mock_kv().await;
    let state = AppState::in_memory().with_cf_kv(Some(kv.clone()));
    let project = state
        .store
        .create_project(mode_project(ProjectMode::Fullstack, "sync-rb", None))
        .await
        .unwrap();
    let worker = make_worker(&state, &kv, None);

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

    let fe_v2 = enqueue_build(
        &state,
        &project,
        BuildTarget::Frontend,
        "sha-v2",
        Some("d-v2"),
    )
    .await;
    enqueue_build(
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

    let app = create_app(state);
    let resp = post_empty(&app, &format!("/deployments/{}/rollback", dep_v1.id)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let rolled: Deployment = serde_json::from_slice(&body).unwrap();
    assert_eq!(rolled.status, DeploymentStatus::Healthy);
    assert_eq!(rolled.build_id, Some(be_v1.id));
    let expected_fe_v1 = format!("{}/{}/", project.id, fe_v1.id);
    assert_eq!(
        rolled.frontend_deploy_prefix.as_deref(),
        Some(expected_fe_v1.as_str())
    );

    let route_after = kv.get_route("sync-rb").await.unwrap().unwrap();
    assert_eq!(
        route_after.active_deploy.as_deref(),
        Some(expected_fe_v1.as_str())
    );
    assert!(route_after.backend_url.is_some());

    kv_server.abort();
}

#[tokio::test]
async fn separate_repo_frontend_push_reuses_live_backend_without_restarting_fargate() {
    let (kv, _, _, kv_server) = spawn_mock_kv().await;
    let adapter = Arc::new(CountingAdapter::new());
    let state = AppState::in_memory_with_adapter(adapter.clone()).with_cf_kv(Some(kv.clone()));
    let project = state
        .store
        .create_project(mode_project(
            ProjectMode::Fullstack,
            "sep-app",
            Some("https://github.com/acme/sep-app-frontend"),
        ))
        .await
        .unwrap();
    let worker = make_worker(&state, &kv, None);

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
        .unwrap();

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
        "Fargate must not restart on frontend-only push"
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
    let (kv, _, _, kv_server) = spawn_mock_kv().await;
    let state = AppState::in_memory().with_cf_kv(Some(kv.clone()));
    let project = state
        .store
        .create_project(mode_project(ProjectMode::Static, "old-sub", None))
        .await
        .unwrap();

    let initial = EdgeRouteRecord {
        project_id: project.id,
        mode: ProjectMode::Static,
        active_deploy: Some(format!("{}/build-1/", project.id)),
        backend_url: None,
        strip_api_prefix: false,
        cache_enabled: true,
    };
    kv.put_route("old-sub", &initial).await.unwrap();

    let app = create_app(state);
    let resp = patch_json(
        &app,
        &format!("/projects/{}", project.id),
        json!({ "strip_api_prefix": true, "edge_cache_enabled": false, "subdomain": "new-sub" }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(kv.get_route("old-sub").await.unwrap(), None);
    let renamed = kv.get_route("new-sub").await.unwrap().unwrap();
    assert!(renamed.strip_api_prefix);
    assert!(!renamed.cache_enabled);
    assert_eq!(renamed.active_deploy, initial.active_deploy);

    assert_eq!(
        delete(&app, &format!("/projects/{}", project.id))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(kv.get_route("new-sub").await.unwrap(), None);

    kv_server.abort();
}

#[tokio::test]
async fn r2_pruning_protects_folder_still_referenced_by_kv() {
    let (kv, _, _, kv_server) = spawn_mock_kv().await;
    let project = mode_project(ProjectMode::Fullstack, "prune-guard", None);
    let pid = project.id;

    let objects: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(
        (1..=7)
            .map(|i| {
                (
                    format!("{pid}/d{i}/index.html"),
                    format!("2026-01-0{i}T00:00:00Z"),
                )
            })
            .collect(),
    ));
    let deleted: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));

    // KV points to the OLDEST folder (d1) — e.g. after a rollback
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
        objects: Arc<Mutex<Vec<(String, String)>>>,
        deleted: Arc<Mutex<HashSet<String>>>,
    }
    let r2_app = Router::new()
        .route(
            "/{bucket}",
            axum::routing::get(
                |State(st): State<R2State>, Query(_): Query<HashMap<String, String>>| async move {
                    let mut xml =
                        String::from("<ListBucketResult><IsTruncated>false</IsTruncated>");
                    for (k, lm) in st.objects.lock().unwrap().iter() {
                        xml.push_str(&format!(
                            "<Contents><Key>{k}</Key><LastModified>{lm}</LastModified></Contents>"
                        ));
                    }
                    xml.push_str("</ListBucketResult>");
                    (StatusCode::OK, xml)
                },
            ),
        )
        .route(
            "/{bucket}/{*key}",
            axum::routing::delete(
                |State(st): State<R2State>,
                 Path((_, key)): Path<(String, String)>,
                 _: HeaderMap| async move {
                    st.deleted.lock().unwrap().insert(key);
                    StatusCode::NO_CONTENT.into_response()
                },
            ),
        )
        .with_state(R2State {
            objects,
            deleted: deleted.clone(),
        });

    let (r2_url, r2_server) = spawn_router(r2_app).await;
    let r2_client = R2Client::new(R2Config {
        endpoint: r2_url,
        bucket: "shipyard-static".to_string(),
        access_key_id: "key".to_string(),
        secret_access_key: "secret".to_string(),
    });

    let state = AppState::in_memory().with_cf_kv(Some(kv.clone()));
    state.store.create_project(project.clone()).await.unwrap();
    let worker = make_worker(&state, &kv, Some(r2_client));

    enqueue_build(
        &state,
        &project,
        BuildTarget::Frontend,
        "sha-new",
        Some("del-prune"),
    )
    .await;
    enqueue_build(
        &state,
        &project,
        BuildTarget::Backend,
        "sha-new",
        Some("del-prune"),
    )
    .await;
    worker.process_one_job_with_deployment().await.unwrap();

    let deleted_now = deleted.lock().unwrap();
    assert!(!deleted_now.contains(&format!("{pid}/d1/index.html")));
    assert!(deleted_now.contains(&format!("{pid}/d2/index.html")));

    r2_server.abort();
    kv_server.abort();
}

#[tokio::test]
async fn kv_get_error_on_legacy_fullstack_deploy_does_not_clobber_active_deploy() {
    let (kv, _, faults, kv_server) = spawn_mock_kv().await;
    let state = AppState::in_memory().with_cf_kv(Some(kv.clone()));
    let project = state
        .store
        .create_project(mode_project(
            ProjectMode::Fullstack,
            "legacy-fs",
            Some("https://github.com/acme/legacy-fs-fe"),
        ))
        .await
        .unwrap();

    let mut legacy = make_deployment(project.id, "sha-old", DeploymentStatus::Healthy);
    legacy.target_url = Some("http://127.0.0.1:8080".to_string());
    state.store.create_deployment(legacy).await.unwrap();

    let live_route = EdgeRouteRecord {
        project_id: project.id,
        mode: ProjectMode::Fullstack,
        active_deploy: Some(format!("{}/legacy-fe/", project.id)),
        backend_url: Some("http://127.0.0.1:8080".to_string()),
        strip_api_prefix: false,
        cache_enabled: true,
    };
    kv.put_route("legacy-fs", &live_route).await.unwrap();

    faults.lock().unwrap().fail_get = true;
    let res = execute_deployment_with_options(
        &state.store,
        &state.adapter,
        project.id,
        "sha-new-be",
        DeployOptions {
            cf_kv: Some(&kv),
            ..Default::default()
        },
    )
    .await;
    assert!(res.is_err(), "KV GET failure must abort deploy before flip");

    faults.lock().unwrap().fail_get = false;
    assert_eq!(kv.get_route("legacy-fs").await.unwrap(), Some(live_route));
    kv_server.abort();
}

#[test]
fn resolve_edge_backend_url_avoids_edge_subdomain_proxy_loop() {
    let project = mode_project(ProjectMode::Fullstack, "my-app", None);
    let mut dep = make_deployment(project.id, "abc123", DeploymentStatus::Verifying);
    dep.build_id = Some(Uuid::new_v4());
    dep.target_url = Some("https://proj-my-app.shipyardcloud.site/".to_string());

    assert_eq!(
        resolve_edge_backend_url_with_env(
            &project,
            &dep,
            Some("https://api.shipyardcloud.site/"),
            Some("shipyardcloud.site"),
        )
        .as_deref(),
        Some(format!("https://api.shipyardcloud.site/apps/{}", project.id).as_str())
    );
    assert_eq!(
        resolve_edge_backend_url_with_env(&project, &dep, None, Some("shipyardcloud.site")),
        None
    );

    let direct_dep = Deployment {
        target_url: Some("http://127.0.0.1:8080".to_string()),
        ..dep
    };
    assert_eq!(
        resolve_edge_backend_url_with_env(&project, &direct_dep, None, Some("shipyardcloud.site"))
            .as_deref(),
        Some("http://127.0.0.1:8080")
    );
}

#[tokio::test]
async fn monorepo_push_with_missing_backend_sibling_does_not_flip_kv_prematurely() {
    let (kv, _, _, kv_server) = spawn_mock_kv().await;
    let state = AppState::in_memory().with_cf_kv(Some(kv.clone()));
    let project = state
        .store
        .create_project(mode_project(ProjectMode::Fullstack, "mono-partial", None))
        .await
        .unwrap();
    let worker = make_worker(&state, &kv, None);

    enqueue_build(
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
    assert!(dep.is_none());
    assert_eq!(kv.get_route("mono-partial").await.unwrap(), None);
    kv_server.abort();
}

#[tokio::test]
async fn patch_project_retry_reconciles_kv_and_tolerates_old_key_delete_error() {
    let (kv, _, faults, kv_server) = spawn_mock_kv().await;
    let state = AppState::in_memory().with_cf_kv(Some(kv.clone()));
    let project = state
        .store
        .create_project(mode_project(ProjectMode::Static, "retry-old", None))
        .await
        .unwrap();

    let mut dep = make_deployment(project.id, "sha-1", DeploymentStatus::Healthy);
    dep.frontend_deploy_prefix = Some(format!("{}/b1/", project.id));
    state.store.create_deployment(dep).await.unwrap();

    let app = create_app(state);
    let uri = format!("/projects/{}", project.id);
    let patch_body = json!({ "subdomain": "retry-new", "edge_cache_enabled": false });

    // First PATCH fails on KV PUT after DB commit
    faults.lock().unwrap().fail_put = true;
    assert_eq!(
        patch_json(&app, &uri, patch_body.clone()).await.status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );

    // Retry writes retry-new despite DB already updated
    faults.lock().unwrap().fail_put = false;
    assert_eq!(
        patch_json(&app, &uri, patch_body).await.status(),
        StatusCode::OK
    );
    let synced = kv.get_route("retry-new").await.unwrap().unwrap();
    assert!(!synced.cache_enabled);
    assert_eq!(
        synced.active_deploy.as_deref(),
        Some(format!("{}/b1/", project.id).as_str())
    );

    // Rename while old-key DELETE returns 500 still writes new key & returns 200
    faults.lock().unwrap().fail_delete = true;
    assert_eq!(
        patch_json(&app, &uri, json!({ "subdomain": "retry-final" }))
            .await
            .status(),
        StatusCode::OK
    );
    assert!(kv.get_route("retry-final").await.unwrap().is_some());
    kv_server.abort();
}

#[tokio::test]
async fn rollback_to_legacy_fullstack_deployment_preserves_live_active_deploy() {
    let (kv, _, _, kv_server) = spawn_mock_kv().await;
    let adapter = Arc::new(MockRuntimeAdapter::new());
    let state = AppState::in_memory_with_adapter(adapter.clone()).with_cf_kv(Some(kv.clone()));
    let project = state
        .store
        .create_project(mode_project(
            ProjectMode::Fullstack,
            "rb-legacy",
            Some("https://github.com/acme/rb-legacy-fe"),
        ))
        .await
        .unwrap();

    let mut legacy = make_deployment(project.id, "sha-v1", DeploymentStatus::Healthy);
    legacy.build_id = Some(Uuid::new_v4());
    legacy.target_url = Some("http://127.0.0.1:8080".to_string());
    state.store.create_deployment(legacy).await.unwrap();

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

    adapter.set_should_fail_health(true);
    let dep = execute_deployment_with_options(
        &state.store,
        &state.adapter,
        project.id,
        "sha-v2",
        DeployOptions {
            cf_kv: Some(&kv),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(dep.status, DeploymentStatus::RolledBack);
    assert_eq!(
        kv.get_route("rb-legacy")
            .await
            .unwrap()
            .unwrap()
            .active_deploy
            .as_deref(),
        Some(live_fe.as_str())
    );
    kv_server.abort();
}

#[test]
fn select_stale_keys_protects_prefix_without_trailing_slash() {
    let objects = vec![
        ("p/d1/index.html".to_string(), "2026-01-01T00:00:00Z".into()),
        ("p/d2/index.html".to_string(), "2026-01-02T00:00:00Z".into()),
        ("p/d3/index.html".to_string(), "2026-01-03T00:00:00Z".into()),
    ];
    assert_eq!(
        select_stale_keys(&objects, "p/", &["p/d1"], 1),
        vec!["p/d2/index.html".to_string()]
    );
}
