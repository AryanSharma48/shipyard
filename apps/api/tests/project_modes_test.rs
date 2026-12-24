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
    assert_eq!(created.subdomain.as_deref(), Some("shop-app"));

    let patch_req = Request::builder()
        .method("PATCH")
        .uri(format!("/projects/{}", created.id))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({
                "edge_cache_enabled": false,
                "strip_api_prefix": true
            })
            .to_string(),
        ))
        .unwrap();
    let patch_resp = app.clone().oneshot(patch_req).await.unwrap();
    assert_eq!(patch_resp.status(), StatusCode::OK);
    let updated: Project = serde_json::from_value(read_json(patch_resp).await).unwrap();
    assert!(!updated.edge_cache_enabled);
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
    assert!(fe_dep.is_none());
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
