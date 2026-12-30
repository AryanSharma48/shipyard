mod common;

use axum::{
    Json, Router,
    body::Body,
    extract::{Path as AxumPath, Query, State as AxumState},
    http::{Request, StatusCode},
    response::IntoResponse,
    routing::get,
};
use common::{
    create_project_api, make_build, patch_json, post_json, post_webhook, response_json,
    spawn_router,
};
use serde_json::{Value, json};
use shipyard_api::{
    AppState,
    adapter::MockRuntimeAdapter,
    builder::{BuildWorker, inspect_local_dir, render_static_buildspec},
    create_app,
    error::ApiError,
    models::{BuildStatus, BuildTarget, DeploymentStatus, Project, ProjectMode},
    queue::{BuildJob, JobQueue, MemoryJobQueue},
    r2::{R2Client, R2Config},
    store::{BoxFuture, MemoryProjectStore, ProjectStore},
};
use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::sync::Mutex;
use uuid::Uuid;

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
    let app = create_app(AppState::in_memory());

    let created: Project = serde_json::from_value(
        create_project_api(
            &app,
            json!({
                "name": "shop-app",
                "repo_url": "https://github.com/acme/shop-api",
                "project_mode": "fullstack",
                "frontend_repo_url": "https://github.com/acme/shop-web",
                "frontend_root_dir": "web",
                "frontend_build_output": "dist",
                "backend_root_dir": "api",
                "subdomain": "Shop-App"
            }),
        )
        .await,
    )
    .unwrap();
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

    let patch_resp = patch_json(
        &app,
        &format!("/projects/{}", created.id),
        json!({ "edge_cache_enabled": false, "eval_gate_enabled": false, "strip_api_prefix": true }),
    )
    .await;
    assert_eq!(patch_resp.status(), StatusCode::OK);
    let updated: Project = serde_json::from_value(response_json(patch_resp).await).unwrap();
    assert!(!updated.edge_cache_enabled);
    assert!(!updated.eval_gate_enabled);
    assert!(updated.strip_api_prefix);

    // Changing project_mode after creation is rejected (400)
    assert_eq!(
        patch_json(
            &app,
            &format!("/projects/{}", created.id),
            json!({ "project_mode": "static" })
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // Traversal in frontend_root_dir rejected (400)
    assert_eq!(
        post_json(
            &app,
            "/projects",
            json!({
                "name": "bad-dir",
                "repo_url": "https://github.com/acme/bad-dir",
                "project_mode": "static",
                "frontend_root_dir": "../secrets"
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn slug_and_subdomain_share_one_namespace_and_memory_resolves_subdomain() {
    let store = Arc::new(MemoryProjectStore::new());
    let app = create_app(AppState::new(
        store.clone(),
        Arc::new(MockRuntimeAdapter::new()),
        Arc::new(MemoryJobQueue::new()),
        "secret".into(),
    ));

    let p1: Project = serde_json::from_value(
        create_project_api(
            &app,
            json!({ "name": "alpha", "repo_url": "https://github.com/acme/alpha", "subdomain": "custom-a" }),
        )
        .await,
    )
    .unwrap();
    assert_eq!(
        store
            .get_project_by_slug("custom-a")
            .await
            .unwrap()
            .unwrap()
            .id,
        p1.id
    );

    // Claiming Project A's slug as subdomain returns 409
    assert_eq!(
        post_json(
            &app,
            "/projects",
            json!({ "name": "beta", "repo_url": "https://github.com/acme/beta", "subdomain": "alpha" }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // Project C named after Project A's subdomain gets auto-suffixed
    let p3: Project = serde_json::from_value(
        create_project_api(
            &app,
            json!({ "name": "custom-a", "repo_url": "https://github.com/acme/custom-a" }),
        )
        .await,
    )
    .unwrap();
    assert_ne!(p3.name, "custom-a");
}

#[tokio::test]
async fn target_matrix_is_enforced_in_api_and_worker() {
    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let adapter = Arc::new(MockRuntimeAdapter::new());
    let app = create_app(AppState::new(
        store.clone(),
        adapter.clone(),
        queue.clone(),
        "s".into(),
    ));

    let static_proj: Project = serde_json::from_value(
        create_project_api(
            &app,
            json!({ "name": "only-static", "repo_url": "https://github.com/acme/only-static", "project_mode": "static" }),
        )
        .await,
    )
    .unwrap();
    let backend_proj: Project = serde_json::from_value(
        create_project_api(
            &app,
            json!({ "name": "only-backend", "repo_url": "https://github.com/acme/only-backend", "project_mode": "backend" }),
        )
        .await,
    )
    .unwrap();

    // API enforces mode/target matrix
    assert_eq!(
        post_json(
            &app,
            &format!("/projects/{}/builds", static_proj.id),
            json!({ "target": "backend", "commit_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert!(queue.dequeue().await.unwrap().is_none());

    assert_eq!(
        post_json(
            &app,
            &format!("/projects/{}/builds", backend_proj.id),
            json!({ "target": "frontend", "commit_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb" }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // Worker also refuses a forged backend job for a static project
    let forged = store
        .create_build(make_build(
            static_proj.id,
            "cccccccccccccccccccccccccccccccccccccccc",
        ))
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
    let worker = BuildWorker::with_adapter(store, queue, adapter);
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
    let app = create_app(AppState::new(
        store.clone(),
        adapter.clone(),
        queue.clone(),
        secret.into(),
    ));

    create_project_api(
        &app,
        json!({
            "name": "mono-app",
            "repo_url": "https://github.com/acme/mono-app",
            "project_mode": "fullstack",
            "frontend_root_dir": "apps/web",
            "backend_root_dir": "apps/api"
        }),
    )
    .await;

    let mono_push = json!({
        "ref": "refs/heads/main",
        "after": "1111111111111111111111111111111111111111",
        "repository": { "full_name": "acme/mono-app" }
    })
    .to_string();
    let hook = post_webhook(&app, secret, "push", Some("del-mono-1"), &mono_push).await;
    assert_eq!(hook.status(), StatusCode::ACCEPTED);
    assert_eq!(
        response_json(hook).await["build_ids"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let worker = BuildWorker::with_adapter(store, queue, adapter);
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

    // Separate frontend repo triggers frontend-only deploy
    create_project_api(
        &app,
        json!({
            "name": "split-app",
            "repo_url": "https://github.com/acme/split-api",
            "project_mode": "fullstack",
            "frontend_repo_url": "https://github.com/acme/split-web"
        }),
    )
    .await;
    let fe_push = json!({
        "ref": "refs/heads/main",
        "after": "2222222222222222222222222222222222222222",
        "repository": { "full_name": "acme/split-web" }
    })
    .to_string();
    let fe_hook = post_webhook(&app, secret, "push", Some("del-split-fe-1"), &fe_push).await;
    assert_eq!(fe_hook.status(), StatusCode::ACCEPTED);
    assert_eq!(
        response_json(fe_hook).await["build_ids"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let (fe_build, fe_dep) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fe_build.build_target, BuildTarget::Frontend);
    let fe_dep = fe_dep.expect("separate-repo frontend push should record a frontend-only deploy");
    assert_eq!(fe_dep.status, DeploymentStatus::Healthy);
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
    let app = create_app(AppState::new(
        store.clone(),
        Arc::new(MockRuntimeAdapter::new()),
        queue.clone(),
        secret.into(),
    ));

    let proj: Project = serde_json::from_value(
        create_project_api(
            &app,
            json!({ "name": "retry-mono", "repo_url": "https://github.com/acme/retry-mono", "project_mode": "fullstack" }),
        )
        .await,
    )
    .unwrap();

    let push_body = json!({
        "ref": "refs/heads/main",
        "after": "3333333333333333333333333333333333333333",
        "repository": { "full_name": "acme/retry-mono" }
    })
    .to_string();

    // Attempt 1: frontend queues, backend fails -> 500 and failed backend row marked Cancelled
    assert_eq!(
        post_webhook(&app, secret, "push", Some("del-retry-1"), &push_body)
            .await
            .status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    let after_fail = store.list_builds_by_project(proj.id, 10).await.unwrap();
    assert_eq!(
        after_fail
            .iter()
            .filter(|b| b.build_target == BuildTarget::Frontend && b.status == BuildStatus::Queued)
            .count(),
        1
    );
    assert_eq!(
        after_fail.iter().filter(|b| b.build_target == BuildTarget::Backend && b.status == BuildStatus::Cancelled).count(),
        1
    );

    // Attempt 2: retry skips already-queued frontend and enqueues only backend
    assert_eq!(
        post_webhook(&app, secret, "push", Some("del-retry-1"), &push_body)
            .await
            .status(),
        StatusCode::ACCEPTED
    );
    let mut dequeued = Vec::new();
    while let Some(job) = queue.dequeue().await.unwrap() {
        dequeued.push(job);
    }
    assert_eq!(dequeued.len(), 2);
    assert_eq!(dequeued[0].target, BuildTarget::Frontend);
    assert_eq!(dequeued[1].target, BuildTarget::Backend);
}

#[tokio::test]
async fn r2_pruning_paginates_decodes_xml_encodes_delete_keys_and_publishes_staging_tar() {
    #[derive(Clone, Default)]
    struct MockR2State {
        objects: Arc<Mutex<HashMap<String, Vec<u8>>>>,
        deleted_raw_paths: Arc<Mutex<Vec<String>>>,
        list_calls: Arc<Mutex<usize>>,
    }

    let project_id = Uuid::new_v4();
    let p_prefix = format!("{project_id}/");
    let state = MockR2State::default();
    let app = Router::new()
        .route(
            "/bucket",
            get(move |AxumState(st): AxumState<MockR2State>, Query(q): Query<HashMap<String, String>>| {
                let p = p_prefix.clone();
                async move {
                    *st.list_calls.lock().await += 1;
                    if !q.contains_key("continuation-token") {
                        format!(
                            r#"<ListBucketResult>
                              <IsTruncated>true</IsTruncated>
                              <NextContinuationToken>page+2&amp;tok</NextContinuationToken>
                              <Contents><Key>{p}d1/a&amp;b#1?2%3.js</Key><LastModified>2026-01-01T00:00:00Z</LastModified></Contents>
                            </ListBucketResult>"#
                        )
                    } else {
                        assert_eq!(q.get("continuation-token").map(String::as_str), Some("page+2&tok"));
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
            axum::routing::delete(|AxumState(st): AxumState<MockR2State>, req: Request<Body>| async move {
                st.deleted_raw_paths.lock().await.push(req.uri().path().to_string());
                StatusCode::NO_CONTENT
            })
            .put(|AxumState(st): AxumState<MockR2State>, AxumPath(key): AxumPath<String>, body: axum::body::Bytes| async move {
                st.objects.lock().await.insert(key, body.to_vec());
                StatusCode::OK
            })
            .get(|AxumState(st): AxumState<MockR2State>, AxumPath(key): AxumPath<String>| async move {
                match st.objects.lock().await.get(&key) {
                    Some(b) => (StatusCode::OK, b.clone()).into_response(),
                    None => (StatusCode::NOT_FOUND, Vec::<u8>::new()).into_response(),
                }
            }),
        )
        .with_state(state.clone());

    let (r2_url, _r2_server) = spawn_router(app).await;
    let client = R2Client::new(R2Config {
        endpoint: r2_url,
        bucket: "bucket".to_string(),
        access_key_id: "test-ak".to_string(),
        secret_access_key: "test-sk".to_string(),
    });

    // Multi-page list + continuation token + XML decode + percent-encoded DELETE path
    assert_eq!(
        client.prune_old_deploys(project_id, &[], 1).await.unwrap(),
        1
    );
    assert_eq!(*state.list_calls.lock().await, 2);
    assert_eq!(
        state.deleted_raw_paths.lock().await[0],
        format!("/bucket/{project_id}/d1/a%26b%231%3F2%253.js")
    );

    // Presigned PUT + publish_staging_tar + staging archive cleanup
    let staging_key = "_staging/p/b.tar";
    let put_url = client.presign_staging_put_url(staging_key).unwrap();
    assert!(put_url.contains("X-Amz-Signature="));
    assert!(!put_url.contains("test-sk"));

    let mut header_buf = [0u8; 512];
    header_buf[..10].copy_from_slice(b"index.html");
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

    assert_eq!(
        client
            .publish_staging_tar(staging_key, "p/b/")
            .await
            .unwrap(),
        1
    );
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

#[test]
fn static_buildspec_uses_presigned_staging_url_without_r2_credentials() {
    let spec = render_static_buildspec();
    assert!(spec.contains("R2_STAGING_PUT_URL"));
    assert!(spec.contains("tar --format=ustar"));
    for forbidden in [
        "R2_ACCESS_KEY_ID",
        "R2_SECRET_ACCESS_KEY",
        "aws s3 sync",
        "docker push",
    ] {
        assert!(
            !spec.contains(forbidden),
            "spec must not contain {forbidden}"
        );
    }
}

#[test]
fn inspect_local_dir_distinguishes_static_vite_from_ssr_nextjs() {
    let base = std::env::temp_dir().join(format!("shipyard-static-ssr-{}", Uuid::new_v4()));
    let cases = [
        (
            "vite-web",
            r#"{"name":"vite-web","scripts":{"build":"vite build"},"devDependencies":{"vite":"^6.0.0"}}"#,
            Some(true),
            Some("dist"),
            false,
        ),
        (
            "next-ssr",
            r#"{"name":"next-ssr","scripts":{"build":"next build","start":"next start"},"dependencies":{"next":"15.0.0"}}"#,
            Some(false),
            None,
            false,
        ),
        ("broken-pkg", "{ invalid json", None, None, true),
        (
            "vite-serve",
            r#"{"name":"vite-serve","scripts":{"build":"vite build","start":"serve -s dist"},"devDependencies":{"vite":"^6.0.0"}}"#,
            None,
            None,
            true,
        ),
        (
            "next-export",
            r#"{"name":"next-export","scripts":{"build":"next build"},"dependencies":{"next":"15.0.0"}}"#,
            None,
            None,
            true,
        ),
    ];

    for (dir, pkg, _, _, _) in &cases {
        std::fs::create_dir_all(base.join(dir)).unwrap();
        std::fs::write(base.join(dir).join("package.json"), pkg).unwrap();
    }

    let inspection = inspect_local_dir(&base).unwrap();
    for (dir, _, expected_static, expected_out, expected_ambiguous) in cases {
        let entry = inspection
            .directories
            .iter()
            .find(|d| d.path == dir)
            .unwrap();
        assert_eq!(entry.is_static, expected_static, "{dir}");
        assert_eq!(entry.build_output_dir.as_deref(), expected_out, "{dir}");
        assert_eq!(entry.runtime_ambiguous, expected_ambiguous, "{dir}");
    }

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn inspect_github_repo_handles_cap_malformed_json_and_hard_404() {
    let pkg_fetches = Arc::new(AtomicUsize::new(0));
    let pkg_fetches_handler = pkg_fetches.clone();

    let gh_router = Router::new()
        .route(
            "/repos/{owner}/{repo}",
            get(|AxumPath((_, repo)): AxumPath<(String, String)>| async move {
                if repo == "missing-repo" {
                    (StatusCode::NOT_FOUND, Json(json!({"message": "Not Found"})))
                } else {
                    (StatusCode::OK, Json(json!({"default_branch": "main"})))
                }
            }),
        )
        .route(
            "/repos/{owner}/{repo}/git/trees/{git_ref}",
            get(|AxumPath((_, _, git_ref)): AxumPath<(String, String, String)>| async move {
                if git_ref == "bad-branch" {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({"message": "No commit found for SHA: bad-branch"})),
                    );
                }
                let tree: Vec<Value> = (0..9)
                    .map(|i| json!({ "path": format!("app-{i}/package.json"), "mode": "100644", "type": "blob" }))
                    .collect();
                (StatusCode::OK, Json(json!({ "sha": git_ref, "tree": tree })))
            }),
        )
        .route(
            "/repos/{owner}/{repo}/contents/{*path}",
            get(move |AxumPath((_, _, path)): AxumPath<(String, String, String)>| {
                let counter = pkg_fetches_handler.clone();
                async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    match path.as_str() {
                        "app-0/package.json" => (StatusCode::OK, r#"{"scripts":{"build":"vite build"},"devDependencies":{"vite":"^6.0.0"}}"#),
                        "app-1/package.json" => (StatusCode::OK, r#"{"scripts":{"build":"next build","start":"next start"},"dependencies":{"next":"15.0.0"}}"#),
                        "app-2/package.json" => (StatusCode::OK, "{ truncated json"),
                        "app-3/package.json" => (StatusCode::TOO_MANY_REQUESTS, r#"{"message":"API rate limit exceeded"}"#),
                        "app-4/package.json" => (StatusCode::OK, r#"{"scripts":{"build":"vite build","start":"serve -s dist"},"devDependencies":{"vite":"^6.0.0"}}"#),
                        _ => (StatusCode::OK, r#"{"scripts":{"start":"node index.js"}}"#),
                    }
                }
            }),
        );

    let (gh_url, _gh) = spawn_router(gh_router).await;
    let app = create_app(AppState::in_memory().with_github_config(gh_url));

    assert_eq!(
        post_json(
            &app,
            "/projects/inspect",
            json!({ "repo_url": "https://github.com/acme/missing-repo" })
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post_json(
            &app,
            "/projects/inspect",
            json!({ "repo_url": "https://github.com/acme/nine-apps", "branch": "bad-branch" }),
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );

    let ok_res = post_json(
        &app,
        "/projects/inspect",
        json!({ "repo_url": "https://github.com/acme/nine-apps" }),
    )
    .await;
    assert_eq!(ok_res.status(), StatusCode::OK);
    assert_eq!(pkg_fetches.load(Ordering::SeqCst), 8);
    let body = response_json(ok_res).await;
    let dirs = body["directories"].as_array().unwrap();
    for (name, expected_static, expected_ambiguous) in [
        ("app-0", Some(true), false),
        ("app-1", Some(false), false),
        ("app-2", None, true),
        ("app-3", None, true),
        ("app-4", None, true),
        ("app-8", None, true),
    ] {
        let dir = dirs.iter().find(|d| d["path"] == name).unwrap();
        assert_eq!(dir["is_static"].as_bool(), expected_static, "{name}");
        assert_eq!(dir["runtime_ambiguous"], expected_ambiguous, "{name}");
    }
}

#[tokio::test]
async fn manual_fullstack_monorepo_builds_with_shared_delivery_id_produce_single_release() {
    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let adapter = Arc::new(MockRuntimeAdapter::new());
    let app = create_app(AppState::new(
        store.clone(),
        adapter.clone(),
        queue.clone(),
        "s".into(),
    ));

    let proj: Project = serde_json::from_value(
        create_project_api(
            &app,
            json!({
                "name": "online-buzzer",
                "repo_url": "https://github.com/acme/online-buzzer",
                "project_mode": "fullstack",
                "frontend_root_dir": "frontend",
                "backend_root_dir": "backend",
                "strip_api_prefix": true
            }),
        )
        .await,
    )
    .unwrap();
    assert!(proj.strip_api_prefix);

    let sha = "a237a2b8fde80000000000000000000000000000";
    let batch_id = "manual-batch-123";
    let builds_uri = format!("/projects/{}/builds", proj.id);

    assert_eq!(
        post_json(
            &app,
            &builds_uri,
            json!({ "target": "frontend", "commit_sha": sha, "delivery_id": batch_id })
        )
        .await
        .status(),
        StatusCode::ACCEPTED
    );
    // Duplicate target under same delivery_id returns 409
    assert_eq!(
        post_json(
            &app,
            &builds_uri,
            json!({ "target": "frontend", "commit_sha": sha, "delivery_id": batch_id })
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    let worker = BuildWorker::with_adapter(store.clone(), queue, adapter);
    let (fe_build, fe_dep) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fe_build.status, BuildStatus::Succeeded);
    assert!(fe_dep.is_none());

    assert_eq!(
        post_json(
            &app,
            &builds_uri,
            json!({ "target": "backend", "commit_sha": sha, "delivery_id": batch_id })
        )
        .await
        .status(),
        StatusCode::ACCEPTED
    );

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
    assert_eq!(deployments[0].status, DeploymentStatus::Healthy);
}
