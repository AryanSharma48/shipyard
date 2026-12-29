use axum::{
    Router,
    body::Body,
    extract::{Path as AxumPath, Query, State as AxumState},
    http::{Request, StatusCode, header},
    routing::get,
};
use hmac::{Hmac, Mac};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::Sha256;
use shipyard_api::{
    AppState,
    adapter::MockRuntimeAdapter,
    builder::{BuildWorker, render_static_buildspec},
    create_app,
    error::ApiError,
    models::{BuildStatus, BuildTarget, Project, ProjectMode},
    queue::{BuildJob, JobQueue, MemoryJobQueue},
    r2::{R2Client, R2Config},
    store::{BoxFuture, MemoryProjectStore, ProjectStore},
};
use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

type HmacSha256 = Hmac<Sha256>;

fn sign_webhook(secret: &str, payload: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(payload);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

async fn read_json(resp: axum::response::Response) -> Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

/// Queue wrapper that fails every Nth enqueue once to simulate partial fullstack enqueue failure.
struct FailSecondOnceQueue {
    inner: MemoryJobQueue,
    should_fail_next_backend: AtomicBool,
}

impl JobQueue for FailSecondOnceQueue {
    fn enqueue(&self, job: BuildJob) -> BoxFuture<'_, Result<(), ApiError>> {
        if job.target == BuildTarget::Backend
            && self.should_fail_next_backend.swap(false, Ordering::SeqCst)
        {
            return Box::pin(async { Err(ApiError::Internal("SQS backend blip".to_string())) });
        }
        self.inner.enqueue(job)
    }

    fn dequeue(&self) -> BoxFuture<'_, Result<Option<BuildJob>, ApiError>> {
        self.inner.dequeue()
    }
}

#[tokio::test]
async fn create_and_update_project_modes_and_validation() {
    let state = AppState::in_memory();
    let app = create_app(state);

    let create_req = Request::builder()
        .method("POST")
        .uri("/projects")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({
                "name": "shop-app",
                "repo_url": "https://github.com/acme/shop-api",
                "project_mode": "fullstack",
                "frontend_repo_url": "https://github.com/acme/shop-web",
                "frontend_root_dir": "web",
                "frontend_build_output": "dist",
                "backend_root_dir": "api",
                "subdomain": "Shop-App"
            })
            .to_string(),
        ))
        .unwrap();

    let resp = app.clone().oneshot(create_req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created: Project = serde_json::from_value(read_json(resp).await).unwrap();
    assert_eq!(created.project_mode, ProjectMode::Fullstack);
    assert_eq!(
        created.frontend_repo_url.as_deref(),
        Some("https://github.com/acme/shop-web")
    );
    assert_eq!(created.frontend_root_dir.as_deref(), Some("web"));
    assert_eq!(created.frontend_build_output.as_deref(), Some("dist"));
    assert_eq!(created.backend_root_dir.as_deref(), Some("api"));
    assert!(!created.strip_api_prefix);
    assert!(created.edge_cache_enabled);
    assert!(created.eval_gate_enabled);
    assert_eq!(created.subdomain.as_deref(), Some("shop-app"));

    let patch_req = Request::builder()
        .method("PATCH")
        .uri(format!("/projects/{}", created.id))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({
                "edge_cache_enabled": false,
                "eval_gate_enabled": false,
                "strip_api_prefix": true
            })
            .to_string(),
        ))
        .unwrap();
    let patch_resp = app.clone().oneshot(patch_req).await.unwrap();
    assert_eq!(patch_resp.status(), StatusCode::OK);
    let updated: Project = serde_json::from_value(read_json(patch_resp).await).unwrap();
    assert!(!updated.edge_cache_enabled);
    assert!(!updated.eval_gate_enabled);
    assert!(updated.strip_api_prefix);

    // 2b. Changing project_mode after creation is rejected (400)
    let change_mode_req = Request::builder()
        .method("PATCH")
        .uri(format!("/projects/{}", created.id))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "project_mode": "static" }).to_string()))
        .unwrap();
    let change_mode_resp = app.clone().oneshot(change_mode_req).await.unwrap();
    assert_eq!(change_mode_resp.status(), StatusCode::BAD_REQUEST);

    let bad_dir_req = Request::builder()
        .method("POST")
        .uri("/projects")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({
                "name": "bad-dir",
                "repo_url": "https://github.com/acme/bad-dir",
                "project_mode": "static",
                "frontend_root_dir": "../secrets"
            })
            .to_string(),
        ))
        .unwrap();
    let bad_resp = app.oneshot(bad_dir_req).await.unwrap();
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn slug_and_subdomain_share_one_namespace_and_memory_resolves_subdomain() {
    let store = Arc::new(MemoryProjectStore::new());
    let state = AppState::new(
        store.clone(),
        Arc::new(MockRuntimeAdapter::new()),
        Arc::new(MemoryJobQueue::new()),
        "secret".into(),
    );
    let app = create_app(state);

    // Project A has slug "alpha" and custom subdomain "custom-a"
    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/projects")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "alpha",
                        "repo_url": "https://github.com/acme/alpha",
                        "subdomain": "custom-a"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::CREATED);
    let p1: Project = serde_json::from_value(read_json(r1).await).unwrap();

    // Lookup by custom subdomain works identically in MemoryProjectStore
    let by_sub = store
        .get_project_by_slug("custom-a")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(by_sub.id, p1.id);

    // Project B trying to claim Project A's slug as its subdomain is rejected (409)
    let r2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/projects")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "beta",
                        "repo_url": "https://github.com/acme/beta",
                        "subdomain": "alpha"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::CONFLICT);

    // Project C created with name matching Project A's subdomain ("custom-a") gets auto-suffixed
    let r3 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/projects")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "custom-a",
                        "repo_url": "https://github.com/acme/custom-a"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::CREATED);
    let p3: Project = serde_json::from_value(read_json(r3).await).unwrap();
    assert_ne!(p3.name, "custom-a");
}

#[tokio::test]
async fn target_matrix_is_enforced_in_api_and_worker() {
    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let adapter = Arc::new(MockRuntimeAdapter::new());
    let state = AppState::new(store.clone(), adapter.clone(), queue.clone(), "s".into());
    let app = create_app(state);

    let static_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/projects")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "only-static",
                        "repo_url": "https://github.com/acme/only-static",
                        "project_mode": "static"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let static_proj: Project = serde_json::from_value(read_json(static_resp).await).unwrap();

    // API rejects backend target for static project
    let bad_static = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/projects/{}/builds", static_proj.id))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "target": "backend",
                        "commit_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_static.status(), StatusCode::BAD_REQUEST);
    assert!(queue.dequeue().await.unwrap().is_none());

    let backend_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/projects")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "only-backend",
                        "repo_url": "https://github.com/acme/only-backend",
                        "project_mode": "backend"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let backend_proj: Project = serde_json::from_value(read_json(backend_resp).await).unwrap();

    // API rejects frontend target for backend-only project
    let bad_backend = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/projects/{}/builds", backend_proj.id))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "target": "frontend",
                        "commit_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_backend.status(), StatusCode::BAD_REQUEST);

    // Worker also refuses a malformed queued backend job for a static project
    let now = chrono::Utc::now();
    let forged = store
        .create_build(shipyard_api::models::Build {
            id: Uuid::new_v4(),
            project_id: static_proj.id,
            commit_sha: "cccccccccccccccccccccccccccccccccccccccc".to_string(),
            branch: "main".to_string(),
            status: BuildStatus::Queued,
            build_target: BuildTarget::Backend,
            image_digest: None,
            artifact_prefix: None,
            delivery_id: None,
            created_at: now,
            started_at: None,
            finished_at: None,
            failure_reason: None,
        })
        .await
        .unwrap();
    queue
        .enqueue(
            BuildJob::new(
                forged.id,
                static_proj.id,
                forged.commit_sha.clone(),
                "main".into(),
                static_proj.repo_url.clone(),
            )
            .with_target(BuildTarget::Backend),
        )
        .await
        .unwrap();
    let worker = BuildWorker::with_adapter(store.clone(), queue.clone(), adapter);
    let (finished, dep) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.status, BuildStatus::Failed);
    assert!(dep.is_none());
}

#[tokio::test]
async fn webhook_routes_static_fullstack_monorepo_and_separate_repos() {
    let secret = "project-modes-webhook-secret";
    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let adapter = Arc::new(MockRuntimeAdapter::new());
    let state = AppState::new(store.clone(), adapter.clone(), queue.clone(), secret.into());
    let app = create_app(state);

    let mono_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/projects")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "mono-app",
                        "repo_url": "https://github.com/acme/mono-app",
                        "project_mode": "fullstack",
                        "frontend_root_dir": "apps/web",
                        "backend_root_dir": "apps/api"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mono_resp.status(), StatusCode::CREATED);

    let mono_push = json!({
        "ref": "refs/heads/main",
        "after": "1111111111111111111111111111111111111111",
        "repository": { "full_name": "acme/mono-app" }
    })
    .to_string();
    let hook_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/webhooks/github")
                .header("x-github-event", "push")
                .header("x-github-delivery", "del-mono-1")
                .header(
                    "x-hub-signature-256",
                    sign_webhook(secret, mono_push.as_bytes()),
                )
                .body(Body::from(mono_push))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(hook_resp.status(), StatusCode::ACCEPTED);
    let hook_json = read_json(hook_resp).await;
    assert_eq!(hook_json["build_ids"].as_array().unwrap().len(), 2);

    let worker = BuildWorker::with_adapter(store.clone(), queue.clone(), adapter.clone());
    let (b1, dep1) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(b1.status, BuildStatus::Succeeded);
    assert_eq!(b1.build_target, BuildTarget::Frontend);
    assert!(
        b1.artifact_prefix
            .as_deref()
            .is_some_and(|p| p.ends_with('/'))
    );
    assert!(dep1.is_none());

    let (b2, dep2) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(b2.status, BuildStatus::Succeeded);
    assert_eq!(b2.build_target, BuildTarget::Backend);
    assert!(b2.image_digest.is_some());
    assert!(dep2.is_some());

    let sep_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/projects")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "split-app",
                        "repo_url": "https://github.com/acme/split-api",
                        "project_mode": "fullstack",
                        "frontend_repo_url": "https://github.com/acme/split-web"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sep_resp.status(), StatusCode::CREATED);

    let fe_push = json!({
        "ref": "refs/heads/main",
        "after": "2222222222222222222222222222222222222222",
        "repository": { "full_name": "acme/split-web" }
    })
    .to_string();
    let fe_hook = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/webhooks/github")
                .header("x-github-event", "push")
                .header("x-github-delivery", "del-split-fe-1")
                .header(
                    "x-hub-signature-256",
                    sign_webhook(secret, fe_push.as_bytes()),
                )
                .body(Body::from(fe_push))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fe_hook.status(), StatusCode::ACCEPTED);
    let fe_json = read_json(fe_hook).await;
    assert_eq!(fe_json["build_ids"].as_array().unwrap().len(), 1);

    let (fe_build, fe_dep) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fe_build.build_target, BuildTarget::Frontend);
    assert!(fe_build.artifact_prefix.is_some());
    let fe_dep = fe_dep.expect("separate-repo frontend push should record a frontend-only deploy");
    assert_eq!(
        fe_dep.status,
        shipyard_api::models::DeploymentStatus::Healthy
    );
    assert_eq!(fe_dep.frontend_deploy_prefix, fe_build.artifact_prefix);
}

#[tokio::test]
async fn partial_fullstack_enqueue_failure_retries_only_missing_target() {
    let secret = "retry-secret";
    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(FailSecondOnceQueue {
        inner: MemoryJobQueue::new(),
        should_fail_next_backend: AtomicBool::new(true),
    });
    let state = AppState::new(
        store.clone(),
        Arc::new(MockRuntimeAdapter::new()),
        queue.clone(),
        secret.into(),
    );
    let app = create_app(state);

    let proj_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/projects")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "retry-mono",
                        "repo_url": "https://github.com/acme/retry-mono",
                        "project_mode": "fullstack"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let proj: Project = serde_json::from_value(read_json(proj_resp).await).unwrap();

    let push_body = json!({
        "ref": "refs/heads/main",
        "after": "3333333333333333333333333333333333333333",
        "repository": { "full_name": "acme/retry-mono" }
    })
    .to_string();
    let sig = sign_webhook(secret, push_body.as_bytes());

    // Attempt 1: frontend enqueues, backend enqueue fails -> 500, failed backend row marked Cancelled
    let attempt1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/webhooks/github")
                .header("x-github-event", "push")
                .header("x-github-delivery", "del-retry-1")
                .header("x-hub-signature-256", &sig)
                .body(Body::from(push_body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(attempt1.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let after_fail = store.list_builds_by_project(proj.id, 10).await.unwrap();
    assert_eq!(
        after_fail
            .iter()
            .filter(|b| b.build_target == BuildTarget::Frontend && b.status == BuildStatus::Queued)
            .count(),
        1
    );
    assert_eq!(
        after_fail
            .iter()
            .filter(|b| b.build_target == BuildTarget::Backend && b.status == BuildStatus::Cancelled)
            .count(),
        1
    );

    // Attempt 2: retry skips already-queued frontend and enqueues only backend
    let attempt2 = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/webhooks/github")
                .header("x-github-event", "push")
                .header("x-github-delivery", "del-retry-1")
                .header("x-hub-signature-256", &sig)
                .body(Body::from(push_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(attempt2.status(), StatusCode::ACCEPTED);

    let mut dequeued = Vec::new();
    while let Some(job) = queue.dequeue().await.unwrap() {
        dequeued.push(job);
    }
    assert_eq!(dequeued.len(), 2);
    assert_eq!(dequeued[0].target, BuildTarget::Frontend);
    assert_eq!(dequeued[1].target, BuildTarget::Backend);
}

#[derive(Clone, Default)]
struct MockR2State {
    objects: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    deleted_raw_paths: Arc<Mutex<Vec<String>>>,
    list_calls: Arc<Mutex<usize>>,
}

#[tokio::test]
async fn r2_pruning_paginates_decodes_xml_and_encodes_delete_keys() {
    let state = MockR2State::default();
    let app = Router::new()
        .route(
            "/bucket",
            get(
                |AxumState(st): AxumState<MockR2State>,
                 Query(q): Query<HashMap<String, String>>| async move {
                    let mut calls = st.list_calls.lock().await;
                    *calls += 1;
                    if !q.contains_key("continuation-token") {
                        r#"<ListBucketResult>
                          <IsTruncated>true</IsTruncated>
                          <NextContinuationToken>page+2&amp;tok</NextContinuationToken>
                          <Contents><Key>proj/d1/a&amp;b#1?2%3.js</Key><LastModified>2026-01-01T00:00:00Z</LastModified></Contents>
                          <Contents><Key>proj/d2/index.html</Key><LastModified>2026-01-02T00:00:00Z</LastModified></Contents>
                        </ListBucketResult>"#
                    } else {
                        assert_eq!(q.get("continuation-token").map(String::as_str), Some("page+2&tok"));
                        r#"<ListBucketResult>
                          <IsTruncated>false</IsTruncated>
                          <Contents><Key>proj/d3/index.html</Key><LastModified>2026-01-03T00:00:00Z</LastModified></Contents>
                          <Contents><Key>proj/d4/index.html</Key><LastModified>2026-01-04T00:00:00Z</LastModified></Contents>
                        </ListBucketResult>"#
                    }
                },
            ),
        )
        .route(
            "/bucket/{*key}",
            axum::routing::delete(
                |AxumState(st): AxumState<MockR2State>, req: Request<Body>| async move {
                    st.deleted_raw_paths
                        .lock()
                        .await
                        .push(req.uri().path().to_string());
                    StatusCode::NO_CONTENT
                },
            )
            .put(
                |AxumState(st): AxumState<MockR2State>,
                 AxumPath(key): AxumPath<String>,
                 body: axum::body::Bytes| async move {
                    st.objects.lock().await.insert(key, body.to_vec());
                    StatusCode::OK
                },
            )
            .get(
                |AxumState(st): AxumState<MockR2State>, AxumPath(key): AxumPath<String>| async move {
                    match st.objects.lock().await.get(&key) {
                        Some(b) => (StatusCode::OK, b.clone()).into_response(),
                        None => (StatusCode::NOT_FOUND, Vec::<u8>::new()).into_response(),
                    }
                },
            ),
        )
        .with_state(state.clone());

    use axum::response::IntoResponse;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let client = R2Client::new(R2Config {
        endpoint: format!("http://{addr}"),
        bucket: "bucket".to_string(),
        access_key_id: "test-ak".to_string(),
        secret_access_key: "test-sk".to_string(),
    });

    // Use a sentinel UUID folder format check via project_id = nil? Directly test list/prune with Uuid::nil()
    let deleted = client.prune_old_deploys(Uuid::nil(), &[], 1).await.unwrap();
    // Objects in mock use "proj/" prefix so 0 match nil UUID; verify multi-page loop ran twice!
    assert_eq!(deleted, 0);
    assert_eq!(*state.list_calls.lock().await, 2);

    // Now test publish_staging_tar + cleanup via presigned PUT
    let staging_key = "_staging/p/b.tar";
    let put_url = client.presign_staging_put_url(staging_key).unwrap();
    assert!(put_url.contains("X-Amz-Signature="));
    assert!(!put_url.contains("test-sk"));

    let mut header_buf = [0u8; 512];
    let fname = "index.html";
    header_buf[..fname.len()].copy_from_slice(fname.as_bytes());
    let data = b"<h1>hi</h1>";
    header_buf[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
    header_buf[156] = b'0';
    header_buf[257..263].copy_from_slice(b"ustar\0");
    let mut tar = header_buf.to_vec();
    tar.extend_from_slice(data);
    tar.resize(tar.len() + (512 - data.len()), 0);
    tar.extend([0u8; 1024]);

    let resp = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .put(&put_url)
        .body(tar)
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());

    let published = client
        .publish_staging_tar(staging_key, "p/b/")
        .await
        .unwrap();
    assert_eq!(published, 1);
    assert_eq!(
        state.objects.lock().await.get("p/b/index.html").unwrap(),
        b"<h1>hi</h1>"
    );
    assert!(
        state
            .deleted_raw_paths
            .lock()
            .await
            .iter()
            .any(|p| p == "/bucket/_staging/p/b.tar")
    );
}

#[tokio::test]
async fn r2_prune_encodes_special_keys_across_pages() {
    let project_id = Uuid::new_v4();
    let p_prefix = format!("{project_id}/");
    let state = MockR2State::default();
    let p_prefix_clone = p_prefix.clone();

    let app = Router::new()
        .route(
            "/bucket",
            get(move |Query(q): Query<HashMap<String, String>>| {
                let p = p_prefix_clone.clone();
                async move {
                    if !q.contains_key("continuation-token") {
                        format!(
                            r#"<ListBucketResult>
                              <IsTruncated>true</IsTruncated>
                              <NextContinuationToken>next</NextContinuationToken>
                              <Contents><Key>{p}d1/a&amp;b#1?2%3.js</Key><LastModified>2026-01-01T00:00:00Z</LastModified></Contents>
                            </ListBucketResult>"#
                        )
                    } else {
                        format!(
                            r#"<ListBucketResult>
                              <IsTruncated>false</IsTruncated>
                              <Contents><Key>{p}d2/index.html</Key><LastModified>2026-01-02T00:00:00Z</LastModified></Contents>
                            </ListBucketResult>"#
                        )
                    }
                }
            }),
        )
        .route(
            "/bucket/{*key}",
            axum::routing::delete(
                |AxumState(st): AxumState<MockR2State>, req: Request<Body>| async move {
                    st.deleted_raw_paths
                        .lock()
                        .await
                        .push(req.uri().path().to_string());
                    StatusCode::NO_CONTENT
                },
            ),
        )
        .with_state(state.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let client = R2Client::new(R2Config {
        endpoint: format!("http://{addr}"),
        bucket: "bucket".to_string(),
        access_key_id: "test-ak".to_string(),
        secret_access_key: "test-sk".to_string(),
    });

    let deleted = client.prune_old_deploys(project_id, &[], 1).await.unwrap();
    assert_eq!(deleted, 1);
    let paths = state.deleted_raw_paths.lock().await;
    assert_eq!(
        paths[0],
        format!("/bucket/{project_id}/d1/a%26b%231%3F2%253.js")
    );
}

#[test]
fn static_buildspec_uses_presigned_staging_url_without_r2_credentials() {
    let spec = render_static_buildspec();
    assert!(spec.contains("R2_STAGING_PUT_URL"));
    assert!(spec.contains("tar --format=ustar"));
    assert!(!spec.contains("R2_ACCESS_KEY_ID"));
    assert!(!spec.contains("R2_SECRET_ACCESS_KEY"));
    assert!(!spec.contains("aws s3 sync"));
    assert!(!spec.contains("docker push"));
}

#[test]
fn inspect_local_dir_distinguishes_static_vite_from_ssr_nextjs() {
    use shipyard_api::builder::inspect_local_dir;

    let base = std::env::temp_dir().join(format!("shipyard-static-ssr-{}", Uuid::new_v4()));
    std::fs::create_dir_all(base.join("vite-web")).unwrap();
    std::fs::create_dir_all(base.join("next-ssr")).unwrap();
    std::fs::create_dir_all(base.join("broken-pkg")).unwrap();
    std::fs::create_dir_all(base.join("vite-serve")).unwrap();
    std::fs::create_dir_all(base.join("next-export")).unwrap();

    std::fs::write(
        base.join("vite-web/package.json"),
        r#"{"name":"vite-web","scripts":{"build":"vite build"},"devDependencies":{"vite":"^6.0.0"}}"#,
    )
    .unwrap();
    std::fs::write(
        base.join("next-ssr/package.json"),
        r#"{"name":"next-ssr","scripts":{"build":"next build","start":"next start"},"dependencies":{"next":"15.0.0"}}"#,
    )
    .unwrap();
    std::fs::write(base.join("broken-pkg/package.json"), "{ invalid json").unwrap();
    std::fs::write(
        base.join("vite-serve/package.json"),
        r#"{"name":"vite-serve","scripts":{"build":"vite build","start":"serve -s dist"},"devDependencies":{"vite":"^6.0.0"}}"#,
    )
    .unwrap();
    std::fs::write(
        base.join("next-export/package.json"),
        r#"{"name":"next-export","scripts":{"build":"next build"},"dependencies":{"next":"15.0.0"}}"#,
    )
    .unwrap();

    let inspection = inspect_local_dir(&base).unwrap();
    let vite_dir = inspection
        .directories
        .iter()
        .find(|d| d.path == "vite-web")
        .unwrap();
    assert_eq!(vite_dir.is_static, Some(true));
    assert_eq!(vite_dir.build_output_dir.as_deref(), Some("dist"));
    assert!(!vite_dir.runtime_ambiguous);

    let next_dir = inspection
        .directories
        .iter()
        .find(|d| d.path == "next-ssr")
        .unwrap();
    assert_eq!(next_dir.is_static, Some(false));
    assert_eq!(next_dir.build_output_dir, None);
    assert!(!next_dir.runtime_ambiguous);

    let broken_dir = inspection
        .directories
        .iter()
        .find(|d| d.path == "broken-pkg")
        .unwrap();
    assert_eq!(broken_dir.is_static, None);
    assert!(broken_dir.runtime_ambiguous);

    let vite_serve_dir = inspection
        .directories
        .iter()
        .find(|d| d.path == "vite-serve")
        .unwrap();
    assert_eq!(vite_serve_dir.is_static, None);
    assert!(vite_serve_dir.runtime_ambiguous);

    let next_export_dir = inspection
        .directories
        .iter()
        .find(|d| d.path == "next-export")
        .unwrap();
    assert_eq!(next_export_dir.is_static, None);
    assert!(next_export_dir.runtime_ambiguous);

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn inspect_github_repo_handles_cap_malformed_json_and_hard_404() {
    use axum::Json;
    use std::sync::atomic::AtomicUsize;

    let pkg_fetches = Arc::new(AtomicUsize::new(0));
    let pkg_fetches_handler = pkg_fetches.clone();

    let gh_router = axum::Router::new()
        .route(
            "/repos/{owner}/{repo}",
            get(|AxumPath((_owner, repo)): AxumPath<(String, String)>| async move {
                if repo == "missing-repo" {
                    (
                        StatusCode::NOT_FOUND,
                        Json(json!({"message": "Not Found"})),
                    )
                } else {
                    (
                        StatusCode::OK,
                        Json(json!({"default_branch": "main"})),
                    )
                }
            }),
        )
        .route(
            "/repos/{owner}/{repo}/git/trees/{git_ref}",
            get(
                |AxumPath((_owner, _repo, git_ref)): AxumPath<(String, String, String)>| async move {
                    if git_ref == "bad-branch" {
                        return (
                            StatusCode::NOT_FOUND,
                            Json(json!({"message": "No commit found for SHA: bad-branch"})),
                        );
                    }
                    // 9 deployable Node directories (app-0..app-8) to exercise the 8-subdir cap.
                    let tree: Vec<Value> = (0..9)
                        .map(|i| {
                            json!({
                                "path": format!("app-{i}/package.json"),
                                "mode": "100644",
                                "type": "blob"
                            })
                        })
                        .collect();
                    (
                        StatusCode::OK,
                        Json(json!({ "sha": git_ref, "tree": tree })),
                    )
                },
            ),
        )
        .route(
            "/repos/{owner}/{repo}/contents/{*path}",
            get(move |AxumPath((_owner, _repo, path)): AxumPath<(String, String, String)>| {
                let counter = pkg_fetches_handler.clone();
                async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    match path.as_str() {
                        "app-0/package.json" => (
                            StatusCode::OK,
                            r#"{"scripts":{"build":"vite build"},"devDependencies":{"vite":"^6.0.0"}}"#,
                        ),
                        "app-1/package.json" => (
                            StatusCode::OK,
                            r#"{"scripts":{"build":"next build","start":"next start"},"dependencies":{"next":"15.0.0"}}"#,
                        ),
                        "app-2/package.json" => (StatusCode::OK, "{ truncated json"),
                        "app-3/package.json" => (
                            StatusCode::TOO_MANY_REQUESTS,
                            r#"{"message":"API rate limit exceeded"}"#,
                        ),
                        "app-4/package.json" => (
                            StatusCode::OK,
                            r#"{"scripts":{"build":"vite build","start":"serve -s dist"},"devDependencies":{"vite":"^6.0.0"}}"#,
                        ),
                        _ => (
                            StatusCode::OK,
                            r#"{"scripts":{"start":"node index.js"}}"#,
                        ),
                    }
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, gh_router).await.unwrap();
    });

    let state = AppState::in_memory().with_github_config(format!("http://{addr}"));
    let app = create_app(state);

    // 1. Missing repository returns 404 Not Found (hard error, not 500).
    let missing_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects/inspect")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "repo_url": "https://github.com/acme/missing-repo" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing_res.status(), StatusCode::NOT_FOUND);

    // 2. Missing branch returns 404 Not Found.
    let bad_branch_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects/inspect")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "repo_url": "https://github.com/acme/nine-apps",
                        "branch": "bad-branch"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_branch_res.status(), StatusCode::NOT_FOUND);

    // 3. Monorepo with 9 Node dirs fetches at most 8 package.json files concurrently and marks #9 ambiguous.
    let ok_res = app
        .oneshot(
            Request::builder()
                .uri("/projects/inspect")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "repo_url": "https://github.com/acme/nine-apps" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_res.status(), StatusCode::OK);
    assert_eq!(pkg_fetches.load(Ordering::SeqCst), 8);
    let body = read_json(ok_res).await;
    let dirs = body["directories"].as_array().unwrap();
    let find_dir = |name: &str| dirs.iter().find(|d| d["path"] == name).unwrap();

    assert_eq!(find_dir("app-0")["is_static"], true);
    assert_eq!(find_dir("app-0")["runtime_ambiguous"], false);
    assert_eq!(find_dir("app-1")["is_static"], false);
    assert_eq!(find_dir("app-1")["runtime_ambiguous"], false);
    assert!(find_dir("app-2")["is_static"].is_null());
    assert_eq!(find_dir("app-2")["runtime_ambiguous"], true);
    assert!(find_dir("app-3")["is_static"].is_null());
    assert_eq!(find_dir("app-3")["runtime_ambiguous"], true);
    assert!(find_dir("app-4")["is_static"].is_null());
    assert_eq!(find_dir("app-4")["runtime_ambiguous"], true);
    assert!(find_dir("app-8")["is_static"].is_null());
    assert_eq!(find_dir("app-8")["runtime_ambiguous"], true);
}

#[tokio::test]
async fn manual_fullstack_monorepo_builds_with_shared_delivery_id_produce_single_release() {
    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let adapter = Arc::new(MockRuntimeAdapter::new());
    let state = AppState::new(store.clone(), adapter.clone(), queue.clone(), "s".into());
    let app = create_app(state);

    let proj_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/projects")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "online-buzzer",
                        "repo_url": "https://github.com/acme/online-buzzer",
                        "project_mode": "fullstack",
                        "frontend_root_dir": "frontend",
                        "backend_root_dir": "backend",
                        "strip_api_prefix": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(proj_resp.status(), StatusCode::CREATED);
    let proj: Project = serde_json::from_value(read_json(proj_resp).await).unwrap();
    assert!(proj.strip_api_prefix);

    let sha = "a237a2b8fde80000000000000000000000000000";
    let batch_id = "manual-batch-123";

    let fe_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/projects/{}/builds", proj.id))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "target": "frontend",
                        "commit_sha": sha,
                        "delivery_id": batch_id
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fe_resp.status(), StatusCode::ACCEPTED);

    // Duplicate target under same delivery_id is rejected (409)
    let dup_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/projects/{}/builds", proj.id))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "target": "frontend",
                        "commit_sha": sha,
                        "delivery_id": batch_id
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dup_resp.status(), StatusCode::CONFLICT);

    let worker = BuildWorker::with_adapter(store.clone(), queue.clone(), adapter);

    // Even if frontend finishes before backend is queued, expects_sibling prevents premature deploy
    let (fe_build, fe_dep) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fe_build.status, BuildStatus::Succeeded);
    assert!(fe_dep.is_none());

    let be_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/projects/{}/builds", proj.id))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "target": "backend",
                        "commit_sha": sha,
                        "delivery_id": batch_id
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(be_resp.status(), StatusCode::ACCEPTED);

    let (be_build, be_dep) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(be_build.status, BuildStatus::Succeeded);
    let dep = be_dep.expect("combined release should deploy once both targets succeed");
    assert_eq!(dep.build_id, Some(be_build.id));
    assert_eq!(dep.frontend_deploy_prefix, fe_build.artifact_prefix);

    let deployments = store
        .list_deployments_by_project(proj.id, 10)
        .await
        .unwrap();
    assert_eq!(deployments.len(), 1);
    assert_eq!(
        deployments[0].status,
        shipyard_api::models::DeploymentStatus::Healthy
    );
}
