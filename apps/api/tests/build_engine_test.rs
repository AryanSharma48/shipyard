use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use shipyard_api::adapter::MockRuntimeAdapter;
use shipyard_api::builder::{
    BuildWorker, ContainerRunner, DetectedRuntime, DockerfileGenerator, MockContainerRunner,
    NodeDetector, NodeProjectConfig, PackageManager, PythonDetector, PythonPackageManager,
    PythonProjectConfig, detect_from_dir,
};
use shipyard_api::models::{Build, BuildStatus, DeploymentStatus, Project, format_bounded_logs};
use shipyard_api::queue::{BuildJob, JobQueue, MemoryJobQueue};
use shipyard_api::store::{MemoryProjectStore, ProjectStore};
use shipyard_api::{AppState, create_app};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type HmacSha256 = Hmac<Sha256>;

fn compute_signature(secret: &str, body: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

#[tokio::test]
async fn test_job_queue_enqueue_dequeue() {
    let queue = MemoryJobQueue::new();
    assert!(queue.is_empty().await);

    let job = BuildJob::new(
        Uuid::new_v4(),
        Uuid::new_v4(),
        "sha-123456".to_string(),
        "main".to_string(),
        "https://github.com/org/repo".to_string(),
    );

    queue.enqueue(job.clone()).await.unwrap();
    assert_eq!(queue.len().await, 1);

    let popped = queue.dequeue().await.unwrap();
    assert!(popped.is_some());
    let popped_job = popped.unwrap();
    assert_eq!(popped_job.build_id, job.build_id);
    assert_eq!(popped_job.commit_sha, "sha-123456");

    let empty = queue.dequeue().await.unwrap();
    assert!(empty.is_none());
}

#[test]
fn test_node_detector_full_config() {
    let pkg_json = r#"{
        "name": "my-express-app",
        "version": "1.0.0",
        "packageManager": "pnpm@8.15.0",
        "scripts": {
            "build": "tsc -b",
            "start": "node dist/index.js"
        }
    }"#;

    let config = NodeDetector::detect_from_package_json(pkg_json).unwrap();
    assert_eq!(config.package_manager, PackageManager::Pnpm);
    assert_eq!(config.install_command, "pnpm install --frozen-lockfile");
    assert_eq!(config.build_command, Some("pnpm run build".to_string()));
    assert_eq!(config.start_command, "pnpm start");
}

#[test]
fn test_node_detector_minimal_defaults() {
    let pkg_json = r#"{
        "name": "simple-api",
        "main": "server.js"
    }"#;

    let config = NodeDetector::detect_from_package_json(pkg_json).unwrap();
    assert_eq!(config.package_manager, PackageManager::Npm);
    assert_eq!(config.install_command, "npm ci");
    assert_eq!(config.build_command, None);
    assert_eq!(config.start_command, "node server.js");
}

#[test]
fn test_node_detector_invalid_json() {
    let bad_json = "this is not json";
    let err = NodeDetector::detect_from_package_json(bad_json);
    assert!(err.is_err());
}

#[tokio::test]
async fn test_build_worker_end_to_end_success() {
    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let worker = BuildWorker::new(store.clone(), queue.clone());

    let project_id = Uuid::new_v4();
    let build_id = Uuid::new_v4();

    // 1. Create initial queued build in store
    let initial_build = Build {
        id: build_id,
        project_id,
        commit_sha: "commit-abc1234".to_string(),
        branch: "main".to_string(),
        status: BuildStatus::Queued,
        image_digest: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        finished_at: None,
        failure_reason: None,
    };
    store.create_build(initial_build).await.unwrap();

    // 2. Enqueue build job
    let job = BuildJob::new(
        build_id,
        project_id,
        "commit-abc1234".to_string(),
        "main".to_string(),
        "https://github.com/org/repo".to_string(),
    );
    queue.enqueue(job).await.unwrap();

    // 3. Process job via worker
    let processed = worker.process_one_job().await.unwrap();
    assert!(processed.is_some());
    let finished_build = processed.unwrap();

    assert_eq!(finished_build.status, BuildStatus::Succeeded);
    assert!(finished_build.image_digest.is_some());
    assert!(finished_build.image_digest.unwrap().starts_with("sha256:"));
    assert!(finished_build.started_at.is_some());
    assert!(finished_build.finished_at.is_some());

    // 4. Verify persisted state in store
    let persisted = store.get_build(build_id).await.unwrap().unwrap();
    assert_eq!(persisted.status, BuildStatus::Succeeded);
}

#[tokio::test]
async fn test_build_worker_failure_handling() {
    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let worker = BuildWorker::new(store.clone(), queue.clone());

    let build_id = Uuid::new_v4();
    let project_id = Uuid::new_v4();
    let initial_build = Build {
        id: build_id,
        project_id,
        commit_sha: "fail-compile-err".to_string(),
        branch: "main".to_string(),
        status: BuildStatus::Queued,
        image_digest: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        finished_at: None,
        failure_reason: None,
    };
    store.create_build(initial_build).await.unwrap();

    let job = BuildJob::new(
        build_id,
        project_id,
        "fail-compile-err".to_string(),
        "main".to_string(),
        "https://github.com/org/repo".to_string(),
    );
    queue.enqueue(job).await.unwrap();

    let processed = worker.process_one_job().await.unwrap();
    assert!(processed.is_some());
    let failed_build = processed.unwrap();

    assert_eq!(failed_build.status, BuildStatus::Failed);
    assert!(failed_build.failure_reason.is_some());
    assert!(
        failed_build
            .failure_reason
            .unwrap()
            .contains("Build compilation failed")
    );
}

#[tokio::test]
async fn test_webhook_enqueues_to_job_queue() {
    let queue = Arc::new(MemoryJobQueue::new());
    let store = Arc::new(MemoryProjectStore::new());
    let state = AppState::new(
        store.clone(),
        Arc::new(shipyard_api::adapter::MockRuntimeAdapter::new()),
        queue.clone(),
        "secret".to_string(),
    );
    let app = create_app(state);

    // 1. Create project
    let project_payload = serde_json::json!({
        "name": "worker-demo",
        "repo_url": "https://github.com/org/worker-demo",
        "default_branch": "main"
    });
    let create_proj_req = Request::builder()
        .uri("/projects")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(project_payload.to_string()))
        .unwrap();
    let res = app.clone().oneshot(create_proj_req).await.unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);

    // 2. Send push webhook
    let push_body = serde_json::json!({
        "ref": "refs/heads/main",
        "after": "worker-commit-111",
        "repository": {
            "full_name": "org/worker-demo"
        }
    })
    .to_string();

    let sig = compute_signature("secret", push_body.as_bytes());
    let webhook_req = Request::builder()
        .uri("/webhooks/github")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-github-event", "push")
        .header("x-hub-signature-256", sig)
        .body(Body::from(push_body))
        .unwrap();

    let webhook_res = app.clone().oneshot(webhook_req).await.unwrap();
    assert_eq!(webhook_res.status(), StatusCode::ACCEPTED);

    // 3. Verify job was enqueued in the queue!
    assert_eq!(queue.len().await, 1);

    // 4. Process the job via worker
    let worker = BuildWorker::new(store.clone(), queue.clone());
    let processed = worker.process_one_job().await.unwrap();
    assert!(processed.is_some());
    let build = processed.unwrap();
    assert_eq!(build.status, BuildStatus::Succeeded);
    assert_eq!(build.commit_sha, "worker-commit-111");
    assert!(build.image_digest.is_some());

    // Queue is now empty
    assert_eq!(queue.len().await, 0);
}

#[tokio::test]
async fn test_build_worker_automated_deployment_success() {
    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let adapter = Arc::new(MockRuntimeAdapter::new());
    let worker = BuildWorker::with_adapter(store.clone(), queue.clone(), adapter.clone());

    let project_id = Uuid::new_v4();
    let project = Project {
        id: project_id,
        name: "auto-deploy-app".to_string(),
        repo_url: "https://github.com/org/auto-deploy-app".to_string(),
        default_branch: "main".to_string(),
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
    };
    store.create_project(project).await.unwrap();

    let build_id = Uuid::new_v4();
    let build = Build {
        id: build_id,
        project_id,
        commit_sha: "commit-deploy-999".to_string(),
        branch: "main".to_string(),
        status: BuildStatus::Queued,
        image_digest: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        finished_at: None,
        failure_reason: None,
    };
    store.create_build(build).await.unwrap();

    let job = BuildJob::new(
        build_id,
        project_id,
        "commit-deploy-999".to_string(),
        "main".to_string(),
        "https://github.com/org/auto-deploy-app".to_string(),
    );
    queue.enqueue(job).await.unwrap();

    // Process job with deployment
    let result = worker.process_one_job_with_deployment().await.unwrap();
    assert!(result.is_some());
    let (finished_build, triggered_deployment) = result.unwrap();

    // Verify build
    assert_eq!(finished_build.status, BuildStatus::Succeeded);
    assert!(finished_build.image_digest.is_some());

    // Verify automated deployment
    assert!(triggered_deployment.is_some());
    let dep = triggered_deployment.unwrap();
    assert_eq!(dep.project_id, project_id);
    assert_eq!(dep.build_id, Some(build_id));
    assert_eq!(dep.environment, "production");
    assert_eq!(dep.commit_sha, "commit-deploy-999");
    assert_eq!(dep.status, DeploymentStatus::Healthy);
    assert!(dep.target_url.as_deref().unwrap().starts_with("https://"));

    // Verify persisted build logs
    let logs = store.get_build_logs(build_id).await.unwrap().unwrap();
    assert!(!logs.truncated);
    assert!(logs.content.contains("Reading Dockerfile"));

    // Verify store has the deployment persisted
    let deployments = store.list_deployments_by_project(project_id).await.unwrap();
    assert_eq!(deployments.len(), 1);
    assert_eq!(deployments[0].status, DeploymentStatus::Healthy);
}

#[tokio::test]
async fn test_build_worker_automated_deployment_adapter_failure() {
    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let adapter = Arc::new(MockRuntimeAdapter::with_failure());
    let worker = BuildWorker::with_adapter(store.clone(), queue.clone(), adapter);

    let project_id = Uuid::new_v4();
    let project = Project {
        id: project_id,
        name: "failing-deploy-app".to_string(),
        repo_url: "https://github.com/org/failing-deploy-app".to_string(),
        default_branch: "main".to_string(),
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
    };
    store.create_project(project).await.unwrap();

    let build_id = Uuid::new_v4();
    let build = Build {
        id: build_id,
        project_id,
        commit_sha: "commit-good-adapter-error".to_string(),
        branch: "main".to_string(),
        status: BuildStatus::Queued,
        image_digest: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        finished_at: None,
        failure_reason: None,
    };
    store.create_build(build).await.unwrap();

    let job = BuildJob::new(
        build_id,
        project_id,
        "commit-good-adapter-error".to_string(),
        "main".to_string(),
        "https://github.com/org/failing-deploy-app".to_string(),
    );
    queue.enqueue(job).await.unwrap();

    let result = worker.process_one_job_with_deployment().await.unwrap();
    assert!(result.is_some());
    let (finished_build, triggered_deployment) = result.unwrap();

    // Invariant: Build still succeeded (container image was built and valid)
    assert_eq!(finished_build.status, BuildStatus::Succeeded);

    // Deployment failed with reason
    assert!(triggered_deployment.is_some());
    let dep = triggered_deployment.unwrap();
    assert_eq!(dep.status, DeploymentStatus::Failed);
    assert!(
        dep.failure_reason
            .unwrap()
            .contains("Mock adapter failed to deploy deployment")
    );
}

#[tokio::test]
async fn test_webhook_to_automated_deployment_full_loop() {
    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let adapter = Arc::new(MockRuntimeAdapter::new());
    let state = AppState::new(
        store.clone(),
        adapter.clone(),
        queue.clone(),
        "webhook-full-loop-secret".to_string(),
    );
    let app = create_app(state);

    // 1. Create project via API
    let project_payload = serde_json::json!({
        "name": "full-loop-service",
        "repo_url": "https://github.com/org/full-loop-service",
        "default_branch": "main"
    });
    let create_proj_req = Request::builder()
        .uri("/projects")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(project_payload.to_string()))
        .unwrap();
    let res = app.clone().oneshot(create_proj_req).await.unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);

    let projects = store.list_projects().await.unwrap();
    let project_id = projects[0].id;

    // 2. Incoming GitHub push webhook
    let push_body = serde_json::json!({
        "ref": "refs/heads/main",
        "after": "full-loop-sha-456",
        "repository": {
            "full_name": "org/full-loop-service"
        }
    })
    .to_string();

    let sig = compute_signature("webhook-full-loop-secret", push_body.as_bytes());
    let webhook_req = Request::builder()
        .uri("/webhooks/github")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-github-event", "push")
        .header("x-hub-signature-256", sig)
        .body(Body::from(push_body))
        .unwrap();

    let webhook_res = app.clone().oneshot(webhook_req).await.unwrap();
    assert_eq!(webhook_res.status(), StatusCode::ACCEPTED);

    // 3. Queue received job
    assert_eq!(queue.len().await, 1);

    // 4. Worker processes job with adapter
    let worker = BuildWorker::with_adapter(store.clone(), queue.clone(), adapter);
    let processed = worker.process_one_job_with_deployment().await.unwrap();
    assert!(processed.is_some());

    let (build, deployment) = processed.unwrap();
    assert_eq!(build.status, BuildStatus::Succeeded);
    assert!(deployment.is_some());

    let dep = deployment.unwrap();
    assert_eq!(dep.project_id, project_id);
    assert_eq!(dep.commit_sha, "full-loop-sha-456");
    assert_eq!(dep.status, DeploymentStatus::Healthy);

    // 5. Verify deployments endpoint returns healthy deployment
    let get_dep_req = Request::builder()
        .uri(format!("/deployments/{}", dep.id))
        .method("GET")
        .body(Body::empty())
        .unwrap();

    let get_dep_res = app.clone().oneshot(get_dep_req).await.unwrap();
    assert_eq!(get_dep_res.status(), StatusCode::OK);
}

#[test]
fn test_dockerfile_generator_npm_with_build() {
    let config = NodeProjectConfig {
        package_manager: PackageManager::Npm,
        install_command: "npm ci".to_string(),
        build_command: Some("npm run build".to_string()),
        start_command: "node dist/index.js".to_string(),
    };

    let dockerfile = DockerfileGenerator::generate(&config, Some("20-alpine"));

    // Check multi-stage structure
    assert!(dockerfile.contains("FROM node:20-alpine AS deps"));
    assert!(dockerfile.contains("COPY package.json package-lock.json* ./"));
    assert!(dockerfile.contains("RUN npm ci"));

    // Check builder stage
    assert!(dockerfile.contains("FROM node:20-alpine AS builder"));
    assert!(dockerfile.contains("RUN npm run build"));

    // Check runner stage and security invariants
    assert!(dockerfile.contains("FROM node:20-alpine AS runner"));
    assert!(dockerfile.contains("ENV NODE_ENV=production"));
    assert!(dockerfile.contains("USER node"));
    assert!(dockerfile.contains("EXPOSE 3000"));
    assert!(dockerfile.contains("CMD [\"node\", \"dist/index.js\"]"));
}

#[test]
fn test_dockerfile_generator_pnpm() {
    let config = NodeProjectConfig {
        package_manager: PackageManager::Pnpm,
        install_command: "pnpm install --frozen-lockfile".to_string(),
        build_command: None,
        start_command: "pnpm start".to_string(),
    };

    let dockerfile = DockerfileGenerator::generate(&config, None);

    assert!(dockerfile.contains("pnpm-lock.yaml*"));
    assert!(dockerfile.contains("RUN corepack enable && corepack prepare pnpm@latest --activate"));
    assert!(dockerfile.contains("RUN pnpm install --frozen-lockfile"));
    assert!(dockerfile.contains("CMD [\"pnpm\", \"start\"]"));
}

#[test]
fn test_dockerfile_generator_yarn() {
    let config = NodeProjectConfig {
        package_manager: PackageManager::Yarn,
        install_command: "yarn install --frozen-lockfile".to_string(),
        build_command: Some("yarn run build".to_string()),
        start_command: "yarn start".to_string(),
    };

    let dockerfile = DockerfileGenerator::generate(&config, Some("22-alpine"));

    assert!(dockerfile.contains("FROM node:22-alpine AS deps"));
    assert!(dockerfile.contains("yarn.lock*"));
    assert!(dockerfile.contains("RUN corepack enable && corepack prepare yarn@stable --activate"));
    assert!(dockerfile.contains("RUN yarn install --frozen-lockfile"));
}

#[tokio::test]
async fn test_container_runner_mock_build_and_logs() {
    let runner = MockContainerRunner::new();
    let project_id = Uuid::new_v4();
    let commit_sha = "mock-sha-999";
    let dockerfile = "FROM node:20-alpine\nCMD [\"node\", \"index.js\"]";

    let result = runner
        .build_image(project_id, commit_sha, dockerfile)
        .await
        .unwrap();

    assert_eq!(
        result.image_tag,
        format!("shipyard/{}:{}", project_id, commit_sha)
    );
    assert!(result.image_digest.starts_with("sha256:"));
    assert_eq!(result.logs.len(), 5);
    assert!(result.logs[0].contains("Reading Dockerfile"));
}

#[tokio::test]
async fn test_build_worker_with_custom_runner_and_logs() {
    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let runner = Arc::new(MockContainerRunner::new());
    let worker = BuildWorker::with_runner(store.clone(), queue.clone(), None, runner);

    let project_id = Uuid::new_v4();
    let build_id = Uuid::new_v4();

    let build = Build {
        id: build_id,
        project_id,
        commit_sha: "runner-test-commit".to_string(),
        branch: "main".to_string(),
        status: BuildStatus::Queued,
        image_digest: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        finished_at: None,
        failure_reason: None,
    };
    store.create_build(build).await.unwrap();

    let job = BuildJob::new(
        build_id,
        project_id,
        "runner-test-commit".to_string(),
        "main".to_string(),
        "https://github.com/org/repo".to_string(),
    );
    queue.enqueue(job).await.unwrap();

    let processed = worker.process_one_job().await.unwrap();
    assert!(processed.is_some());
    let finished = processed.unwrap();

    assert_eq!(finished.status, BuildStatus::Succeeded);
    assert!(finished.image_digest.is_some());
    assert!(finished.image_digest.unwrap().starts_with("sha256:"));
}

#[test]
fn test_format_bounded_logs_truncates_tail_on_utf8_boundary() {
    let lines = vec!["🚀".repeat(20), "final-error-line".to_string()];
    let (content, truncated) = format_bounded_logs(&lines, 25);
    assert!(truncated);
    assert!(content.len() <= 25);
    assert!(content.ends_with("final-error-line"));
}

#[tokio::test]
async fn test_get_build_logs_route() {
    use http_body_util::BodyExt;

    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let state = AppState::new(
        store.clone(),
        Arc::new(MockRuntimeAdapter::new()),
        queue.clone(),
        "secret".to_string(),
    );
    let app = create_app(state);

    let project_id = Uuid::new_v4();
    let build_id = Uuid::new_v4();
    store
        .create_build(Build {
            id: build_id,
            project_id,
            commit_sha: "logs-sha".to_string(),
            branch: "main".to_string(),
            status: BuildStatus::Queued,
            image_digest: None,
            created_at: chrono::Utc::now(),
            started_at: None,
            finished_at: None,
            failure_reason: None,
        })
        .await
        .unwrap();

    // Queued build returns empty logs
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/builds/{build_id}/logs"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(body["content"], "");
    assert_eq!(body["truncated"], false);

    // After saving logs, route returns them
    store
        .save_build_logs(
            build_id,
            &["step 1".to_string(), "step 2 complete".to_string()],
        )
        .await
        .unwrap();

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/builds/{build_id}/logs"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(body["content"], "step 1\nstep 2 complete");

    // Non-existent build returns 404
    let res = app
        .oneshot(
            Request::builder()
                .uri(format!("/builds/{}/logs", Uuid::new_v4()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_build_worker_acknowledges_job_and_recovers_interrupted_building_state() {
    use shipyard_api::error::ApiError;
    use shipyard_api::store::BoxFuture;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct AckTrackingQueue {
        inner: MemoryJobQueue,
        ack_count: AtomicUsize,
    }

    impl JobQueue for AckTrackingQueue {
        fn enqueue(&self, job: BuildJob) -> BoxFuture<'_, Result<(), ApiError>> {
            self.inner.enqueue(job)
        }

        fn dequeue(&self) -> BoxFuture<'_, Result<Option<BuildJob>, ApiError>> {
            self.inner.dequeue()
        }

        fn ack(&self, _job: &BuildJob) -> BoxFuture<'_, Result<(), ApiError>> {
            self.ack_count.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }
    }

    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(AckTrackingQueue {
        inner: MemoryJobQueue::new(),
        ack_count: AtomicUsize::new(0),
    });
    let worker = BuildWorker::new(store.clone(), queue.clone());

    let project_id = Uuid::new_v4();
    let build_id = Uuid::new_v4();

    // Simulate a build left in `building` state after a prior worker crash
    store
        .create_build(Build {
            id: build_id,
            project_id,
            commit_sha: "recover-sha-123".to_string(),
            branch: "main".to_string(),
            status: BuildStatus::Building,
            image_digest: None,
            created_at: chrono::Utc::now(),
            started_at: Some(chrono::Utc::now()),
            finished_at: None,
            failure_reason: None,
        })
        .await
        .unwrap();

    queue
        .enqueue(BuildJob::new(
            build_id,
            project_id,
            "recover-sha-123".to_string(),
            "main".to_string(),
            "https://github.com/org/repo".to_string(),
        ))
        .await
        .unwrap();

    let recovered = worker.process_one_job().await.unwrap().unwrap();
    assert_eq!(recovered.status, BuildStatus::Succeeded);
    assert!(recovered.image_digest.is_some());
    assert_eq!(queue.ack_count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_sqs_job_queue_enqueue_dequeue_and_ack_over_http() {
    use axum::{Json, Router, extract::State, http::HeaderMap, routing::post};
    use shipyard_api::queue::SqsJobQueue;
    use std::collections::VecDeque;
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    #[derive(Default)]
    struct MockSqsState {
        messages: Mutex<VecDeque<(String, String)>>,
        deleted_handles: Mutex<Vec<String>>,
    }

    async fn sqs_handler(
        State(state): State<Arc<MockSqsState>>,
        headers: HeaderMap,
        raw_body: axum::body::Bytes,
    ) -> Json<serde_json::Value> {
        let content_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert_eq!(content_type, "application/x-amz-json-1.0");

        let body: serde_json::Value = serde_json::from_slice(&raw_body).unwrap();
        let auth = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(auth.starts_with("AWS4-HMAC-SHA256 Credential=test-key/"));
        assert!(auth.contains("/ap-southeast-2/sqs/aws4_request"));

        let target = headers
            .get("x-amz-target")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");

        match target {
            "AmazonSQS.SendMessage" => {
                let msg_body = body["MessageBody"].as_str().unwrap().to_string();
                let handle = format!("rh-{}", Uuid::new_v4());
                state.messages.lock().await.push_back((msg_body, handle));
                Json(serde_json::json!({ "MessageId": "msg-1" }))
            }
            "AmazonSQS.ReceiveMessage" => {
                if let Some((msg_body, handle)) = state.messages.lock().await.pop_front() {
                    Json(serde_json::json!({
                        "Messages": [{
                            "MessageId": "msg-1",
                            "ReceiptHandle": handle,
                            "Body": msg_body
                        }]
                    }))
                } else {
                    Json(serde_json::json!({}))
                }
            }
            "AmazonSQS.DeleteMessage" => {
                let handle = body["ReceiptHandle"].as_str().unwrap().to_string();
                state.deleted_handles.lock().await.push(handle);
                Json(serde_json::json!({}))
            }
            other => panic!("Unexpected SQS target: {other}"),
        }
    }

    let sqs_state = Arc::new(MockSqsState::default());
    let app = Router::new()
        .route("/123456789012/shipyard-build-queue", post(sqs_handler))
        .with_state(sqs_state.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let queue_url = format!("http://{addr}/123456789012/shipyard-build-queue");
    let sqs = SqsJobQueue::new(queue_url, "ap-southeast-2", "test-key", "test-secret", None);

    let job = BuildJob::new(
        Uuid::new_v4(),
        Uuid::new_v4(),
        "sqs-sha-123".to_string(),
        "main".to_string(),
        "https://github.com/org/repo".to_string(),
    );

    sqs.enqueue(job.clone()).await.unwrap();

    let dequeued = sqs.dequeue().await.unwrap().unwrap();
    assert_eq!(dequeued.build_id, job.build_id);
    assert_eq!(dequeued.commit_sha, "sqs-sha-123");
    assert!(dequeued.receipt_handle.is_some());

    sqs.ack(&dequeued).await.unwrap();
    let deleted = sqs_state.deleted_handles.lock().await;
    assert_eq!(deleted.len(), 1);
    assert_eq!(deleted[0], dequeued.receipt_handle.unwrap());

    assert!(sqs.dequeue().await.unwrap().is_none());
}

#[test]
fn test_python_detector_fastapi_django_and_pyproject() {
    let fastapi = PythonDetector::detect(
        Some("fastapi==0.115.0\nuvicorn[standard]"),
        None,
        &["app/main.py"],
    )
    .unwrap();
    assert_eq!(fastapi.package_manager, PythonPackageManager::Pip);
    assert_eq!(
        fastapi.install_command,
        "pip install --no-cache-dir -r requirements.txt"
    );
    assert_eq!(
        fastapi.start_command,
        "uvicorn app.main:app --host 0.0.0.0 --port 3000"
    );

    let django = PythonDetector::detect(
        None,
        Some("[project]\nname = \"web\"\ndependencies = [\"django>=5.0\", \"gunicorn\"]"),
        &["manage.py", "mysite/wsgi.py"],
    )
    .unwrap();
    assert_eq!(django.package_manager, PythonPackageManager::Pyproject);
    assert_eq!(django.install_command, "pip install --no-cache-dir .");
    assert_eq!(
        django.start_command,
        "gunicorn mysite.wsgi:application --bind 0.0.0.0:3000"
    );

    assert!(PythonDetector::detect(None, None, &[]).is_err());
}

#[test]
fn test_dockerfile_generator_python_hardened() {
    let config = PythonProjectConfig {
        package_manager: PythonPackageManager::Pip,
        install_command: "pip install --no-cache-dir -r requirements.txt".to_string(),
        start_command: "uvicorn main:app --host 0.0.0.0 --port 3000".to_string(),
    };

    let dockerfile = DockerfileGenerator::generate_python(&config, None);
    assert!(dockerfile.contains("FROM python:3.12-slim AS builder"));
    assert!(dockerfile.contains("RUN python -m venv /opt/venv"));
    assert!(dockerfile.contains("USER appuser"));
    assert!(dockerfile.contains("EXPOSE 3000"));
    assert!(dockerfile.contains("HEALTHCHECK"));
    assert!(dockerfile.contains(
        "CMD [\"uvicorn\", \"main:app\", \"--host\", \"0.0.0.0\", \"--port\", \"3000\"]"
    ));
}

#[test]
fn test_detect_from_dir_custom_dockerfile_passthrough_node_python_and_unsupported() {
    let base = std::env::temp_dir().join(format!("shipyard-detect-{}", Uuid::new_v4()));

    // 1. Custom Dockerfile wins over package.json / requirements.txt
    let custom_dir = base.join("custom");
    std::fs::create_dir_all(&custom_dir).unwrap();
    std::fs::write(
        custom_dir.join("Dockerfile"),
        "FROM golang:1.23-alpine\nCMD [\"./server\"]\n",
    )
    .unwrap();
    std::fs::write(custom_dir.join("package.json"), r#"{"name":"ignored"}"#).unwrap();

    let detected = detect_from_dir(&custom_dir).unwrap();
    assert!(matches!(detected, DetectedRuntime::CustomDockerfile(_)));
    assert_eq!(
        DockerfileGenerator::resolve(&detected),
        "FROM golang:1.23-alpine\nCMD [\"./server\"]\n"
    );

    // 2. Node lockfile detection (pnpm-lock.yaml without packageManager field)
    let node_dir = base.join("node-pnpm");
    std::fs::create_dir_all(&node_dir).unwrap();
    std::fs::write(
        node_dir.join("package.json"),
        r#"{"name":"api","scripts":{"build":"tsc","start":"node dist/index.js"}}"#,
    )
    .unwrap();
    std::fs::write(node_dir.join("pnpm-lock.yaml"), "lockfileVersion: '9.0'").unwrap();

    let detected_node = detect_from_dir(&node_dir).unwrap();
    match &detected_node {
        DetectedRuntime::Node(cfg) => {
            assert_eq!(cfg.package_manager, PackageManager::Pnpm);
            assert_eq!(cfg.install_command, "pnpm install --frozen-lockfile");
            assert_eq!(cfg.start_command, "pnpm start");
        }
        other => panic!("Expected Node runtime, got {other:?}"),
    }
    assert!(DockerfileGenerator::resolve(&detected_node).contains("FROM node:20-alpine"));

    // 3. Python nested app/main.py detection
    let py_dir = base.join("py-fastapi");
    std::fs::create_dir_all(py_dir.join("app")).unwrap();
    std::fs::write(py_dir.join("requirements.txt"), "fastapi\nuvicorn\n").unwrap();
    std::fs::write(py_dir.join("app/main.py"), "app = object()\n").unwrap();

    let detected_py = detect_from_dir(&py_dir).unwrap();
    match &detected_py {
        DetectedRuntime::Python(cfg) => {
            assert_eq!(
                cfg.start_command,
                "uvicorn app.main:app --host 0.0.0.0 --port 3000"
            );
        }
        other => panic!("Expected Python runtime, got {other:?}"),
    }
    assert!(DockerfileGenerator::resolve(&detected_py).contains("FROM python:3.12-slim"));

    // 4. Unsupported empty dir returns BadRequest
    let empty_dir = base.join("empty");
    std::fs::create_dir_all(&empty_dir).unwrap();
    let err = detect_from_dir(&empty_dir).unwrap_err();
    assert!(err.to_string().contains("Unsupported repository"));

    let _ = std::fs::remove_dir_all(&base);
}
