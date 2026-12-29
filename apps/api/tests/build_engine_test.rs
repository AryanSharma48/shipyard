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

#[test]
fn test_node_detector_lockfile_install_fallbacks() {
    let plain_npm = r#"{"name":"site","scripts":{"build":"next build","start":"next start"}}"#;

    let with_lock = NodeDetector::detect_with_lockfiles(plain_npm, true, false, false).unwrap();
    assert_eq!(with_lock.package_manager, PackageManager::Npm);
    assert_eq!(with_lock.install_command, "npm ci");

    let without_lock = NodeDetector::detect_with_lockfiles(plain_npm, false, false, false).unwrap();
    assert_eq!(without_lock.package_manager, PackageManager::Npm);
    assert_eq!(without_lock.install_command, "npm install");
    assert!(DockerfileGenerator::generate(&without_lock, None).contains("RUN npm install"));

    let pnpm_no_lock = r#"{"name":"site","packageManager":"pnpm@9.0.0"}"#;
    let pnpm_cfg = NodeDetector::detect_with_lockfiles(pnpm_no_lock, false, false, false).unwrap();
    assert_eq!(pnpm_cfg.package_manager, PackageManager::Pnpm);
    assert_eq!(pnpm_cfg.install_command, "pnpm install");

    let yarn_no_lock = r#"{"name":"site","packageManager":"yarn@4.0.0"}"#;
    let yarn_cfg = NodeDetector::detect_with_lockfiles(yarn_no_lock, false, false, false).unwrap();
    assert_eq!(yarn_cfg.package_manager, PackageManager::Yarn);
    assert_eq!(yarn_cfg.install_command, "yarn install");

    let dir = std::env::temp_dir().join(format!("shipyard-no-lock-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("package.json"), plain_npm).unwrap();
    let detected = detect_from_dir(&dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    match detected {
        DetectedRuntime::Node(cfg) => assert_eq!(cfg.install_command, "npm install"),
        other => panic!("Expected Node runtime, got {other:?}"),
    }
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
        build_target: shipyard_api::models::BuildTarget::Backend,
        image_digest: None,
        artifact_prefix: None,
        delivery_id: None,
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
        build_target: shipyard_api::models::BuildTarget::Backend,
        image_digest: None,
        artifact_prefix: None,
        delivery_id: None,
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
        root_dir: None,
        project_mode: shipyard_api::models::ProjectMode::Backend,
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
        build_target: shipyard_api::models::BuildTarget::Backend,
        image_digest: None,
        artifact_prefix: None,
        delivery_id: None,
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
    let deployments = store
        .list_deployments_by_project(project_id, 10)
        .await
        .unwrap();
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
        root_dir: None,
        project_mode: shipyard_api::models::ProjectMode::Backend,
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
        build_target: shipyard_api::models::BuildTarget::Backend,
        image_digest: None,
        artifact_prefix: None,
        delivery_id: None,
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

#[test]
fn test_dockerfile_generator_monorepo_root_dir_node_and_python() {
    let node_cfg = NodeProjectConfig {
        package_manager: PackageManager::Npm,
        install_command: "npm install".to_string(),
        build_command: Some("npm run build".to_string()),
        start_command: "npm start".to_string(),
    };
    let node_df =
        DockerfileGenerator::resolve_for_root(&DetectedRuntime::Node(node_cfg), Some("website"));
    assert!(node_df.contains("WORKDIR /app/website"));
    assert!(node_df.contains("COPY website/package.json website/package-lock.json* ./"));
    assert!(node_df.contains(
        "COPY . .\nWORKDIR /app/website\nCOPY --from=deps /app/website/node_modules ./node_modules"
    ));
    assert!(
        node_df.contains("COPY --from=builder --chown=node:node /app ./\nWORKDIR /app/website")
    );

    let py_cfg = PythonProjectConfig {
        package_manager: PythonPackageManager::Pip,
        install_command: "pip install --no-cache-dir -r requirements.txt".to_string(),
        start_command: "gunicorn app:app --bind 0.0.0.0:3000".to_string(),
    };
    let py_df =
        DockerfileGenerator::resolve_for_root(&DetectedRuntime::Python(py_cfg), Some("backend"));
    assert!(py_df.contains("COPY backend/requirements.txt ./backend/requirements.txt"));
    assert!(py_df.contains("WORKDIR /app/backend"));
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
        build_target: shipyard_api::models::BuildTarget::Backend,
        image_digest: None,
        artifact_prefix: None,
        delivery_id: None,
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
            build_target: shipyard_api::models::BuildTarget::Backend,
            image_digest: None,
            artifact_prefix: None,
            delivery_id: None,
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
            build_target: shipyard_api::models::BuildTarget::Backend,
            image_digest: None,
            artifact_prefix: None,
            delivery_id: None,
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
    assert!(DockerfileGenerator::resolve(&detected_node).contains("FROM node:22-alpine"));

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

#[test]
fn test_shared_aws_sigv4_signer_headers_and_services() {
    use chrono::TimeZone;
    use shipyard_api::aws::{AwsCredentials, AwsSigV4Client, SigV4Request};

    let fixed_now = chrono::Utc
        .with_ymd_and_hms(2026, 11, 29, 12, 0, 0)
        .unwrap();

    // Missing credentials returns explicit error
    let unconfigured = AwsSigV4Client::new(AwsCredentials::new("ap-southeast-2", "", "", None));
    let err = unconfigured
        .sign_headers(
            &SigV4Request {
                method: "POST",
                url: "https://codebuild.ap-southeast-2.amazonaws.com/",
                service: "codebuild",
                content_type: "application/x-amz-json-1.1",
                target: Some("CodeBuild_20161006.StartBuild"),
                body: b"{}",
            },
            fixed_now,
        )
        .unwrap_err();
    assert!(err.to_string().contains("AWS credentials"));

    // Signing across services without and with session token
    for (service, url, target, token) in [
        (
            "sqs",
            "https://sqs.ap-southeast-2.amazonaws.com/123456789012/shipyard-build-queue",
            "AmazonSQS.SendMessage",
            None,
        ),
        (
            "codebuild",
            "https://codebuild.ap-southeast-2.amazonaws.com/",
            "CodeBuild_20161006.StartBuild",
            Some("sess-token-xyz".to_string()),
        ),
        (
            "ecr",
            "https://api.ecr.ap-southeast-2.amazonaws.com/",
            "AmazonEC2ContainerRegistry_V20150921.DescribeImages",
            None,
        ),
        (
            "logs",
            "https://logs.ap-southeast-2.amazonaws.com/",
            "Logs_20140328.GetLogEvents",
            None,
        ),
        (
            "apprunner",
            "https://apprunner.ap-southeast-2.amazonaws.com/",
            "AppRunner.UpdateService",
            None,
        ),
    ] {
        let client = AwsSigV4Client::new(AwsCredentials::new(
            "ap-southeast-2",
            "AKIAIOSFODNN7EXAMPLE",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            token.clone(),
        ));
        let headers = client
            .sign_headers(
                &SigV4Request {
                    method: "POST",
                    url,
                    service,
                    content_type: "application/x-amz-json-1.1",
                    target: Some(target),
                    body: b"{\"ok\":true}",
                },
                fixed_now,
            )
            .unwrap();

        let auth = headers
            .get(header::AUTHORIZATION)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(auth.starts_with(&format!(
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20261129/ap-southeast-2/{service}/aws4_request, "
        )));
        if token.is_some() {
            assert!(auth.contains(
                "SignedHeaders=content-type;host;x-amz-date;x-amz-security-token;x-amz-target"
            ));
            assert_eq!(
                headers
                    .get("x-amz-security-token")
                    .unwrap()
                    .to_str()
                    .unwrap(),
                "sess-token-xyz"
            );
        } else {
            assert!(auth.contains("SignedHeaders=content-type;host;x-amz-date;x-amz-target"));
            assert!(headers.get("x-amz-security-token").is_none());
        }
    }

    // S3/R2 requests must include and sign x-amz-content-sha256 (including empty-body GETs)
    let r2_client = AwsSigV4Client::new(AwsCredentials::new(
        "auto",
        "AKIAIOSFODNN7EXAMPLE",
        "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        None,
    ));
    let r2_headers = r2_client
        .sign_headers(
            &SigV4Request {
                method: "GET",
                url: "https://acct.r2.cloudflarestorage.com/bucket/_staging/p/b.tar",
                service: "s3",
                content_type: "application/octet-stream",
                target: None,
                body: b"",
            },
            fixed_now,
        )
        .unwrap();
    let r2_auth = r2_headers
        .get(header::AUTHORIZATION)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(r2_auth.contains("SignedHeaders=content-type;host;x-amz-content-sha256;x-amz-date"));
    assert_eq!(
        r2_headers
            .get("x-amz-content-sha256")
            .unwrap()
            .to_str()
            .unwrap(),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn test_parse_github_owner_repo_variants() {
    use shipyard_api::builder::codebuild::parse_github_owner_repo;

    assert_eq!(
        parse_github_owner_repo("https://github.com/acme/web-app").unwrap(),
        ("acme".to_string(), "web-app".to_string())
    );
    assert_eq!(
        parse_github_owner_repo("https://github.com/acme/web-app.git/").unwrap(),
        ("acme".to_string(), "web-app".to_string())
    );
    assert_eq!(
        parse_github_owner_repo("git@github.com:acme/web-app.git").unwrap(),
        ("acme".to_string(), "web-app".to_string())
    );
    assert_eq!(
        parse_github_owner_repo("acme/web-app").unwrap(),
        ("acme".to_string(), "web-app".to_string())
    );
    assert!(parse_github_owner_repo("https://gitlab.com/acme/web-app").is_err());
    assert!(parse_github_owner_repo("acme/..").is_err());
}

#[tokio::test]
async fn test_codebuild_ecr_runner_custom_node_python_and_failure_logs() {
    use axum::{
        Json, Router,
        extract::{Path as AxumPath, State},
        http::HeaderMap,
        routing::{get, post},
    };
    use shipyard_api::aws::{AwsCredentials, AwsSigV4Client};
    use shipyard_api::builder::{CodeBuildConfig, CodeBuildContainerRunner};
    use std::collections::HashMap;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    type MockRepoTree = (Vec<&'static str>, HashMap<&'static str, &'static str>);

    #[derive(Clone)]
    struct MockAwsAndGithubState {
        repos: Arc<HashMap<String, MockRepoTree>>,
        start_build_envs: Arc<Mutex<Vec<HashMap<String, String>>>>,
        poll_counts: Arc<Mutex<HashMap<String, usize>>>,
        fail_build: Arc<AtomicBoolWrapper>,
    }

    #[derive(Default)]
    struct AtomicBoolWrapper(std::sync::atomic::AtomicBool);

    async fn github_tree(
        State(state): State<MockAwsAndGithubState>,
        AxumPath((owner, repo, _sha)): AxumPath<(String, String, String)>,
        headers: HeaderMap,
    ) -> Json<serde_json::Value> {
        assert!(headers.get(header::USER_AGENT).is_some());
        let key = format!("{owner}/{repo}");
        let (files, _) = state.repos.get(&key).expect("unknown mock repo");
        let tree: Vec<serde_json::Value> = files
            .iter()
            .map(|p| serde_json::json!({ "path": p, "type": "blob" }))
            .collect();
        Json(serde_json::json!({ "tree": tree }))
    }

    async fn github_contents(
        State(state): State<MockAwsAndGithubState>,
        AxumPath((owner, repo, file_path)): AxumPath<(String, String, String)>,
    ) -> (StatusCode, String) {
        let key = format!("{owner}/{repo}");
        let (_, contents) = state.repos.get(&key).expect("unknown mock repo");
        match contents.get(file_path.as_str()) {
            Some(text) => (StatusCode::OK, (*text).to_string()),
            None => (StatusCode::NOT_FOUND, "not found".to_string()),
        }
    }

    async fn aws_rpc_handler(
        State(state): State<MockAwsAndGithubState>,
        headers: HeaderMap,
        raw_body: axum::body::Bytes,
    ) -> Json<serde_json::Value> {
        let auth = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(auth.starts_with("AWS4-HMAC-SHA256 Credential=test-ak/"));

        let target = headers
            .get("x-amz-target")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let body: serde_json::Value = serde_json::from_slice(&raw_body).unwrap();

        match target {
            "CodeBuild_20161006.StartBuild" => {
                assert_eq!(body["projectName"], "shipyard-builder");
                let mut env_map = HashMap::new();
                for item in body["environmentVariablesOverride"].as_array().unwrap() {
                    env_map.insert(
                        item["name"].as_str().unwrap().to_string(),
                        item["value"].as_str().unwrap().to_string(),
                    );
                }
                let idx = {
                    let mut guard = state.start_build_envs.lock().await;
                    guard.push(env_map);
                    guard.len()
                };
                Json(serde_json::json!({
                    "build": { "id": format!("shipyard-builder:cb-{idx}") }
                }))
            }
            "CodeBuild_20161006.BatchGetBuilds" => {
                let id = body["ids"][0].as_str().unwrap().to_string();
                let mut counts = state.poll_counts.lock().await;
                let count = counts.entry(id.clone()).or_insert(0);
                *count += 1;
                let status = if *count == 1 {
                    "IN_PROGRESS"
                } else if state.fail_build.0.load(std::sync::atomic::Ordering::SeqCst) {
                    "FAILED"
                } else {
                    "SUCCEEDED"
                };
                Json(serde_json::json!({
                    "builds": [{
                        "id": id,
                        "buildStatus": status,
                        "logs": {
                            "groupName": "/aws/codebuild/shipyard-builder",
                            "streamName": "cb-stream-1"
                        }
                    }]
                }))
            }
            "Logs_20140328.GetLogEvents" => {
                if body.get("nextToken").is_none() {
                    Json(serde_json::json!({
                        "events": [
                            { "message": "[Container] Running docker build\n" }
                        ],
                        "nextForwardToken": "f/page-2"
                    }))
                } else if body["nextToken"] == "f/page-2" {
                    Json(serde_json::json!({
                        "events": [
                            { "message": "[Container] Build phase complete\n" }
                        ],
                        "nextForwardToken": "f/page-2"
                    }))
                } else {
                    Json(serde_json::json!({ "events": [] }))
                }
            }
            "AmazonEC2ContainerRegistry_V20150921.DescribeImages" => {
                assert_eq!(body["repositoryName"], "shipyard-apps");
                let tag = body["imageIds"][0]["imageTag"].as_str().unwrap();
                assert!(!tag.is_empty());
                Json(serde_json::json!({
                    "imageDetails": [{
                        "imageDigest": "sha256:abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"
                    }]
                }))
            }
            other => panic!("Unexpected AWS RPC target: {other}"),
        }
    }

    let mut repos = HashMap::new();
    repos.insert(
        "acme/custom-go".to_string(),
        (
            vec!["Dockerfile", "main.go"],
            HashMap::from([("Dockerfile", "FROM golang:1.23-alpine\nCMD [\"./app\"]\n")]),
        ),
    );
    repos.insert(
        "acme/node-pnpm".to_string(),
        (
            vec!["package.json", "pnpm-lock.yaml"],
            HashMap::from([(
                "package.json",
                r#"{"name":"api","scripts":{"build":"tsc","start":"node dist/index.js"}}"#,
            )]),
        ),
    );
    repos.insert(
        "acme/py-fastapi".to_string(),
        (
            vec!["requirements.txt", "app/main.py"],
            HashMap::from([
                ("requirements.txt", "fastapi==0.115.0\nuvicorn\n"),
                ("app/main.py", "app = object()\n"),
            ]),
        ),
    );

    let mock_state = MockAwsAndGithubState {
        repos: Arc::new(repos),
        start_build_envs: Arc::new(Mutex::new(Vec::new())),
        poll_counts: Arc::new(Mutex::new(HashMap::new())),
        fail_build: Arc::new(AtomicBoolWrapper::default()),
    };

    let router = Router::new()
        .route("/repos/{owner}/{repo}/git/trees/{sha}", get(github_tree))
        .route(
            "/repos/{owner}/{repo}/contents/{*path}",
            get(github_contents),
        )
        .route("/", post(aws_rpc_handler))
        .with_state(mock_state.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let base_url = format!("http://{addr}");
    let aws = AwsSigV4Client::new(AwsCredentials::new(
        "ap-southeast-2",
        "test-ak",
        "test-sk",
        None,
    ));
    let config = CodeBuildConfig {
        project_name: "shipyard-builder".to_string(),
        ecr_repository_url: "123456789012.dkr.ecr.ap-southeast-2.amazonaws.com/shipyard-apps"
            .to_string(),
        codebuild_endpoint: format!("{base_url}/"),
        ecr_endpoint: format!("{base_url}/"),
        logs_endpoint: format!("{base_url}/"),
        github_api_base: base_url,
        poll_interval: Duration::from_millis(10),
        build_timeout: Duration::from_secs(5),
    };
    let runner = Arc::new(CodeBuildContainerRunner::new(aws, config).unwrap());

    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let worker = BuildWorker::with_runner(store.clone(), queue.clone(), None, runner);

    // Helper to enqueue and run one build job
    async fn run_case(
        store: &Arc<MemoryProjectStore>,
        queue: &Arc<MemoryJobQueue>,
        worker: &BuildWorker,
        repo_url: &str,
        commit_sha: &str,
    ) -> Build {
        let project_id = Uuid::new_v4();
        let build_id = Uuid::new_v4();
        store
            .create_build(Build {
                id: build_id,
                project_id,
                commit_sha: commit_sha.to_string(),
                branch: "main".to_string(),
                status: BuildStatus::Queued,
                build_target: shipyard_api::models::BuildTarget::Backend,
                image_digest: None,
                artifact_prefix: None,
                delivery_id: None,
                created_at: chrono::Utc::now(),
                started_at: None,
                finished_at: None,
                failure_reason: None,
            })
            .await
            .unwrap();
        queue
            .enqueue(BuildJob::new(
                build_id,
                project_id,
                commit_sha.to_string(),
                "main".to_string(),
                repo_url.to_string(),
            ))
            .await
            .unwrap();
        worker.process_one_job().await.unwrap().unwrap()
    }

    // 1. Custom Dockerfile passthrough
    let custom_build = run_case(
        &store,
        &queue,
        &worker,
        "https://github.com/acme/custom-go",
        "1111111111111111111111111111111111111111",
    )
    .await;
    assert_eq!(custom_build.status, BuildStatus::Succeeded);
    assert_eq!(
        custom_build.image_digest.as_deref(),
        Some("sha256:abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789")
    );
    let custom_logs = store
        .get_build_logs(custom_build.id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        custom_logs
            .content
            .contains("custom Dockerfile passthrough")
    );
    assert!(
        custom_logs
            .content
            .contains("[Container] Running docker build")
    );
    assert!(
        custom_logs
            .content
            .contains("[Container] Build phase complete")
    );
    assert!(custom_logs.content.contains("Published ECR image"));

    // 2. Auto-detected Node.js (pnpm)
    let node_build = run_case(
        &store,
        &queue,
        &worker,
        "https://github.com/acme/node-pnpm",
        "2222222222222222222222222222222222222222",
    )
    .await;
    assert_eq!(node_build.status, BuildStatus::Succeeded);

    // 3. Auto-detected Python (FastAPI)
    let py_build = run_case(
        &store,
        &queue,
        &worker,
        "https://github.com/acme/py-fastapi",
        "3333333333333333333333333333333333333333",
    )
    .await;
    assert_eq!(py_build.status, BuildStatus::Succeeded);

    // Verify StartBuild env vars for all 3 cases
    let recorded_envs = mock_state.start_build_envs.lock().await;
    assert!(!recorded_envs[0].contains_key("SHIPYARD_DOCKERFILE_HEX"));
    let node_df = String::from_utf8(
        hex::decode(recorded_envs[1].get("SHIPYARD_DOCKERFILE_HEX").unwrap()).unwrap(),
    )
    .unwrap();
    assert!(node_df.contains("FROM node:22-alpine AS deps"));
    assert!(node_df.contains("pnpm install --frozen-lockfile"));
    assert!(node_df.contains("USER node"));

    let py_df = String::from_utf8(
        hex::decode(recorded_envs[2].get("SHIPYARD_DOCKERFILE_HEX").unwrap()).unwrap(),
    )
    .unwrap();
    assert!(py_df.contains("FROM python:3.12-slim AS builder"));
    assert!(py_df.contains(
        "CMD [\"uvicorn\", \"app.main:app\", \"--host\", \"0.0.0.0\", \"--port\", \"3000\"]"
    ));
    assert!(py_df.contains("USER appuser"));
    drop(recorded_envs);

    // 4. Failed CodeBuild preserves CloudWatch logs in Postgres/store
    mock_state
        .fail_build
        .0
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let failed_build = run_case(
        &store,
        &queue,
        &worker,
        "https://github.com/acme/node-pnpm",
        "4444444444444444444444444444444444444444",
    )
    .await;
    assert_eq!(failed_build.status, BuildStatus::Failed);
    assert!(
        failed_build
            .failure_reason
            .as_deref()
            .unwrap()
            .contains("FAILED")
    );
    let failed_logs = store
        .get_build_logs(failed_build.id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        failed_logs
            .content
            .contains("[Container] Running docker build")
    );
    assert!(
        failed_logs
            .content
            .contains("[Container] Build phase complete")
    );
}

#[test]
fn test_normalize_root_dir_and_validation() {
    use shipyard_api::models::normalize_root_dir;

    assert_eq!(normalize_root_dir(None).unwrap(), None);
    assert_eq!(normalize_root_dir(Some("")).unwrap(), None);
    assert_eq!(normalize_root_dir(Some("  .  ")).unwrap(), None);
    assert_eq!(normalize_root_dir(Some("./")).unwrap(), None);
    assert_eq!(normalize_root_dir(Some("/")).unwrap(), None);
    assert_eq!(
        normalize_root_dir(Some("./backend/")).unwrap(),
        Some("backend".to_string())
    );
    assert_eq!(
        normalize_root_dir(Some("apps\\api\\")).unwrap(),
        Some("apps/api".to_string())
    );

    assert!(normalize_root_dir(Some("../outside")).is_err());
    assert!(normalize_root_dir(Some("backend/../etc")).is_err());
    assert!(normalize_root_dir(Some("backend//api")).is_err());
    assert!(normalize_root_dir(Some("bad dir")).is_err());
}

#[test]
fn test_inspect_repo_paths_and_local_dir() {
    use shipyard_api::builder::{inspect_local_dir, inspect_repo_paths};

    // 1. Monorepo (Online-Buzzer style): backend (python) + frontend (node), no root manifest
    let monorepo = inspect_repo_paths(
        "https://github.com/AryanSharma48/Online-Buzzer",
        "main",
        &[
            "README.md".to_string(),
            ".gitignore".to_string(),
            "backend/app.py".to_string(),
            "backend/requirements.txt".to_string(),
            "frontend/package.json".to_string(),
            "frontend/src/App.jsx".to_string(),
        ],
    );
    assert!(!monorepo.root_has_dockerfile);
    assert!(monorepo.root_lockfiles.is_empty());
    assert!(!monorepo.root_deployable);
    assert!(monorepo.needs_root_dir_selection);
    assert_eq!(monorepo.suggested_root_dir, None);
    assert_eq!(monorepo.directories.len(), 2);
    assert_eq!(monorepo.directories[0].path, "backend");
    assert_eq!(monorepo.directories[0].runtime.as_deref(), Some("python"));
    assert!(monorepo.directories[0].deployable);
    assert_eq!(monorepo.directories[1].path, "frontend");
    assert_eq!(monorepo.directories[1].runtime.as_deref(), Some("node"));
    assert!(monorepo.directories[1].deployable);

    // 2. Root Dockerfile + lockfile + non-deployable subdir -> no selection needed
    let root_app = inspect_repo_paths(
        "https://github.com/acme/root-app",
        "main",
        &[
            "Dockerfile".to_string(),
            "package.json".to_string(),
            "package-lock.json".to_string(),
            "docs/guide.md".to_string(),
        ],
    );
    assert!(root_app.root_has_dockerfile);
    assert_eq!(root_app.root_lockfiles, vec!["package-lock.json"]);
    assert!(root_app.root_deployable);
    assert!(!root_app.needs_root_dir_selection);
    assert_eq!(root_app.suggested_root_dir.as_deref(), Some("."));
    assert_eq!(root_app.directories.len(), 1);
    assert!(!root_app.directories[0].deployable);

    // 3. Single deployable subdir with empty root -> suggests that subdir
    let base = std::env::temp_dir().join(format!("shipyard-inspect-{}", Uuid::new_v4()));
    std::fs::create_dir_all(base.join("service")).unwrap();
    std::fs::write(base.join("README.md"), "# mono\n").unwrap();
    std::fs::write(base.join("service/Dockerfile"), "FROM alpine:3.20\n").unwrap();
    std::fs::write(base.join("service/yarn.lock"), "# yarn\n").unwrap();

    let local = inspect_local_dir(&base).unwrap();
    assert!(!local.root_deployable);
    assert!(local.needs_root_dir_selection);
    assert_eq!(local.suggested_root_dir.as_deref(), Some("service"));
    assert_eq!(local.directories.len(), 1);
    assert!(local.directories[0].has_dockerfile);
    assert_eq!(local.directories[0].lockfiles, vec!["yarn.lock"]);

    let _ = std::fs::remove_dir_all(&base);

    // 4. Deeply nested monorepo (2+ levels deep) discovers Dockerfile, package.json, requirements.txt
    //    while skipping excluded directories like node_modules and hidden dirs.
    let nested = inspect_repo_paths(
        "https://github.com/acme/deep-monorepo",
        "main",
        &[
            "README.md".to_string(),
            "apps/backend/api/Dockerfile".to_string(),
            "apps/frontend/web/package.json".to_string(),
            "apps/frontend/web/node_modules/pkg/package.json".to_string(),
            "services/ml/worker/requirements.txt".to_string(),
            ".github/workflows/ci.yml".to_string(),
            "docs/architecture/overview.md".to_string(),
        ],
    );
    assert!(!nested.root_deployable);
    assert!(nested.needs_root_dir_selection);
    assert_eq!(nested.suggested_root_dir, None);
    let deployable_paths: Vec<(&str, Option<&str>)> = nested
        .directories
        .iter()
        .filter(|d| d.deployable)
        .map(|d| (d.path.as_str(), d.runtime.as_deref()))
        .collect();
    assert_eq!(
        deployable_paths,
        vec![
            ("apps/backend/api", Some("dockerfile")),
            ("apps/frontend/web", Some("node")),
            ("services/ml/worker", Some("python")),
        ]
    );
    // Excluded paths and intermediate container dirs ("apps", "services") should not appear
    assert!(
        nested
            .directories
            .iter()
            .all(|d| !d.path.contains("node_modules"))
    );
    assert!(
        nested
            .directories
            .iter()
            .all(|d| d.path != "apps" && d.path != "services")
    );
    // Non-deployable top-level dir ("docs") still appears after deployable dirs
    assert_eq!(nested.directories.last().unwrap().path, "docs");
    assert!(!nested.directories.last().unwrap().deployable);

    // 5. Local directory inspection also recurses deeply
    let deep_base = std::env::temp_dir().join(format!("shipyard-deep-inspect-{}", Uuid::new_v4()));
    std::fs::create_dir_all(deep_base.join("packages/services/billing")).unwrap();
    std::fs::create_dir_all(deep_base.join("packages/services/billing/node_modules/dep")).unwrap();
    std::fs::write(
        deep_base.join("packages/services/billing/requirements.txt"),
        "fastapi\n",
    )
    .unwrap();
    std::fs::write(
        deep_base.join("packages/services/billing/node_modules/dep/package.json"),
        "{}",
    )
    .unwrap();

    let deep_local = inspect_local_dir(&deep_base).unwrap();
    assert_eq!(
        deep_local.suggested_root_dir.as_deref(),
        Some("packages/services/billing")
    );
    assert_eq!(deep_local.directories.len(), 1);
    assert_eq!(deep_local.directories[0].path, "packages/services/billing");
    assert_eq!(
        deep_local.directories[0].manifests,
        vec!["requirements.txt"]
    );
    let _ = std::fs::remove_dir_all(&deep_base);

    // 4. Deeply nested monorepo (2+ levels deep) discovers Dockerfile, package.json, requirements.txt
    //    while skipping excluded directories like node_modules and hidden dirs.
    let nested = inspect_repo_paths(
        "https://github.com/acme/deep-monorepo",
        "main",
        &[
            "README.md".to_string(),
            "apps/backend/api/Dockerfile".to_string(),
            "apps/frontend/web/package.json".to_string(),
            "apps/frontend/web/node_modules/pkg/package.json".to_string(),
            "services/ml/worker/requirements.txt".to_string(),
            ".github/workflows/ci.yml".to_string(),
            "docs/architecture/overview.md".to_string(),
        ],
    );
    assert!(!nested.root_deployable);
    assert!(nested.needs_root_dir_selection);
    assert_eq!(nested.suggested_root_dir, None);
    let deployable_paths: Vec<(&str, Option<&str>)> = nested
        .directories
        .iter()
        .filter(|d| d.deployable)
        .map(|d| (d.path.as_str(), d.runtime.as_deref()))
        .collect();
    assert_eq!(
        deployable_paths,
        vec![
            ("apps/backend/api", Some("dockerfile")),
            ("apps/frontend/web", Some("node")),
            ("services/ml/worker", Some("python")),
        ]
    );
    // Excluded paths and intermediate container dirs ("apps", "services") should not appear
    assert!(
        nested
            .directories
            .iter()
            .all(|d| !d.path.contains("node_modules"))
    );
    assert!(
        nested
            .directories
            .iter()
            .all(|d| d.path != "apps" && d.path != "services")
    );
    // Non-deployable top-level dir ("docs") still appears after deployable dirs
    assert_eq!(nested.directories.last().unwrap().path, "docs");
    assert!(!nested.directories.last().unwrap().deployable);

    // 5. Local directory inspection also recurses deeply
    let deep_base = std::env::temp_dir().join(format!("shipyard-deep-inspect-{}", Uuid::new_v4()));
    std::fs::create_dir_all(deep_base.join("packages/services/billing")).unwrap();
    std::fs::create_dir_all(deep_base.join("packages/services/billing/node_modules/dep")).unwrap();
    std::fs::write(
        deep_base.join("packages/services/billing/requirements.txt"),
        "fastapi\n",
    )
    .unwrap();
    std::fs::write(
        deep_base.join("packages/services/billing/node_modules/dep/package.json"),
        "{}",
    )
    .unwrap();

    let deep_local = inspect_local_dir(&deep_base).unwrap();
    assert_eq!(
        deep_local.suggested_root_dir.as_deref(),
        Some("packages/services/billing")
    );
    assert_eq!(deep_local.directories.len(), 1);
    assert_eq!(deep_local.directories[0].path, "packages/services/billing");
    assert_eq!(
        deep_local.directories[0].manifests,
        vec!["requirements.txt"]
    );
    let _ = std::fs::remove_dir_all(&deep_base);
}

#[test]
fn test_detect_from_dir_with_root_and_monorepo_errors() {
    use shipyard_api::builder::detect_from_dir_with_root;

    let base = std::env::temp_dir().join(format!("shipyard-root-detect-{}", Uuid::new_v4()));
    std::fs::create_dir_all(base.join("backend")).unwrap();
    std::fs::create_dir_all(base.join("frontend")).unwrap();
    std::fs::write(
        base.join("backend/requirements.txt"),
        "flask\neventlet\ngunicorn\n",
    )
    .unwrap();
    std::fs::write(base.join("backend/app.py"), "app = object()\n").unwrap();
    std::fs::write(
        base.join("frontend/package.json"),
        r#"{"name":"web","scripts":{"build":"vite build"}}"#,
    )
    .unwrap();

    // Without root_dir -> BadRequest surfacing deployable directories
    let err = detect_from_dir_with_root(&base, None)
        .unwrap_err()
        .to_string();
    assert!(err.contains("Unsupported repository"));
    assert!(err.contains("backend (python)"));
    assert!(err.contains("frontend (node)"));

    // Nonexistent root_dir -> explicit BadRequest
    let missing_err = detect_from_dir_with_root(&base, Some("worker"))
        .unwrap_err()
        .to_string();
    assert!(missing_err.contains("does not exist"));

    // Selecting backend -> Python + eventlet gunicorn worker command
    let detected = detect_from_dir_with_root(&base, Some("backend")).unwrap();
    match detected {
        DetectedRuntime::Python(cfg) => {
            assert_eq!(
                cfg.start_command,
                "gunicorn -k eventlet -w 1 app:app --bind 0.0.0.0:3000"
            );
        }
        other => panic!("Expected Python runtime, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn test_python_detector_gunicorn_selects_eventlet_for_socketio_and_default_otherwise() {
    let cfg = PythonDetector::detect(
        Some("flask\nflask-socketio\neventlet\ngunicorn\n"),
        None,
        &["app.py"],
    )
    .unwrap();
    assert_eq!(
        cfg.start_command,
        "gunicorn -k eventlet -w 1 app:app --bind 0.0.0.0:3000"
    );

    let plain = PythonDetector::detect(Some("flask\ngunicorn\n"), None, &["app.py"]).unwrap();
    assert_eq!(plain.start_command, "gunicorn app:app --bind 0.0.0.0:3000");
}

#[tokio::test]
async fn test_codebuild_monorepo_root_dir_and_missing_root_dir_error() {
    use axum::{
        Json, Router,
        extract::{Path as AxumPath, State},
        http::HeaderMap,
        routing::{get, post},
    };
    use shipyard_api::aws::{AwsCredentials, AwsSigV4Client};
    use shipyard_api::builder::codebuild::render_buildspec;
    use shipyard_api::builder::{CodeBuildConfig, CodeBuildContainerRunner};
    use std::collections::HashMap;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    let buildspec = render_buildspec();
    assert!(buildspec.contains("ROOT_DIR"));
    assert!(buildspec.contains("CODEBUILD_SRC_DIR/src"));
    assert!(buildspec.contains("CODEBUILD_BUILD_SUCCEEDING"));
    assert!(!buildspec.contains("- cd src"));
    assert!(
        buildspec.find("SHIPYARD_DOCKERFILE_HEX").unwrap()
            < buildspec.find("cd -- \"$ROOT_DIR\"").unwrap()
    );
    assert!(buildspec.find("docker build").unwrap() < buildspec.find("docker login").unwrap());
    assert!(buildspec.contains("unset GITHUB_INSTALLATION_TOKEN"));
    assert!(buildspec.find("docker build").unwrap() < buildspec.find("docker login").unwrap());
    assert!(buildspec.contains("unset GITHUB_INSTALLATION_TOKEN"));

    #[derive(Clone, Default)]
    struct MockState {
        start_build_envs: Arc<Mutex<Vec<HashMap<String, String>>>>,
    }

    async fn github_tree(
        AxumPath((_owner, _repo, _sha)): AxumPath<(String, String, String)>,
    ) -> Json<serde_json::Value> {
        let files = [
            "README.md",
            "backend/app.py",
            "backend/requirements.txt",
            "frontend/package.json",
        ];
        let tree: Vec<serde_json::Value> = files
            .iter()
            .map(|p| serde_json::json!({ "path": p, "type": "blob" }))
            .collect();
        Json(serde_json::json!({ "tree": tree }))
    }

    async fn github_contents(
        AxumPath((_owner, _repo, file_path)): AxumPath<(String, String, String)>,
    ) -> (StatusCode, String) {
        match file_path.as_str() {
            "backend/requirements.txt" => (
                StatusCode::OK,
                "flask\nflask-socketio\neventlet\ngunicorn\n".to_string(),
            ),
            "backend/app.py" => (StatusCode::OK, "app = object()\n".to_string()),
            _ => (StatusCode::NOT_FOUND, "not found".to_string()),
        }
    }

    async fn aws_rpc(
        State(state): State<MockState>,
        headers: HeaderMap,
        raw_body: axum::body::Bytes,
    ) -> Json<serde_json::Value> {
        let target = headers
            .get("x-amz-target")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let body: serde_json::Value = serde_json::from_slice(&raw_body).unwrap();
        match target {
            "CodeBuild_20161006.StartBuild" => {
                let mut env_map = HashMap::new();
                for item in body["environmentVariablesOverride"].as_array().unwrap() {
                    env_map.insert(
                        item["name"].as_str().unwrap().to_string(),
                        item["value"].as_str().unwrap().to_string(),
                    );
                }
                state.start_build_envs.lock().await.push(env_map);
                Json(serde_json::json!({ "build": { "id": "shipyard-builder:cb-mono-1" } }))
            }
            "CodeBuild_20161006.BatchGetBuilds" => Json(serde_json::json!({
                "builds": [{
                    "id": "shipyard-builder:cb-mono-1",
                    "buildStatus": "SUCCEEDED",
                    "logs": { "groupName": "/aws/codebuild/shipyard", "streamName": "s1" }
                }]
            })),
            "Logs_20140328.GetLogEvents" => Json(serde_json::json!({ "events": [] })),
            "AmazonEC2ContainerRegistry_V20150921.DescribeImages" => Json(serde_json::json!({
                "imageDetails": [{
                    "imageDigest": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                }]
            })),
            other => panic!("Unexpected AWS RPC target: {other}"),
        }
    }

    let mock_state = MockState::default();
    let router = Router::new()
        .route("/repos/{owner}/{repo}/git/trees/{sha}", get(github_tree))
        .route(
            "/repos/{owner}/{repo}/contents/{*path}",
            get(github_contents),
        )
        .route("/", post(aws_rpc))
        .with_state(mock_state.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let base_url = format!("http://{addr}");
    let aws = AwsSigV4Client::new(AwsCredentials::new(
        "ap-southeast-2",
        "test-ak",
        "test-sk",
        None,
    ));
    let config = CodeBuildConfig {
        project_name: "shipyard-builder".to_string(),
        ecr_repository_url: "123456789012.dkr.ecr.ap-southeast-2.amazonaws.com/shipyard-apps"
            .to_string(),
        codebuild_endpoint: format!("{base_url}/"),
        ecr_endpoint: format!("{base_url}/"),
        logs_endpoint: format!("{base_url}/"),
        github_api_base: base_url,
        poll_interval: Duration::from_millis(10),
        build_timeout: Duration::from_secs(5),
    };
    let runner = Arc::new(CodeBuildContainerRunner::new(aws, config).unwrap());
    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let worker = BuildWorker::with_runner(store.clone(), queue.clone(), None, runner);

    // 1. Without root_dir -> fails cleanly listing deployable directories
    let p_id = Uuid::new_v4();
    let b_fail_id = Uuid::new_v4();
    store
        .create_build(Build {
            id: b_fail_id,
            project_id: p_id,
            commit_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
            branch: "main".to_string(),
            status: BuildStatus::Queued,
            build_target: shipyard_api::models::BuildTarget::Backend,
            image_digest: None,
            artifact_prefix: None,
            delivery_id: None,
            created_at: chrono::Utc::now(),
            started_at: None,
            finished_at: None,
            failure_reason: None,
        })
        .await
        .unwrap();
    queue
        .enqueue(BuildJob::new(
            b_fail_id,
            p_id,
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
            "main".to_string(),
            "https://github.com/AryanSharma48/Online-Buzzer".to_string(),
        ))
        .await
        .unwrap();
    let failed_build = worker.process_one_job().await.unwrap().unwrap();
    assert_eq!(failed_build.status, BuildStatus::Failed);
    let reason = failed_build.failure_reason.unwrap();
    assert!(reason.contains("backend (python)"));
    assert!(reason.contains("frontend (node)"));

    // 2. With root_dir = "backend" -> succeeds with ROOT_DIR=backend and eventlet gunicorn CMD
    let b_ok_id = Uuid::new_v4();
    store
        .create_build(Build {
            id: b_ok_id,
            project_id: p_id,
            commit_sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string(),
            branch: "main".to_string(),
            status: BuildStatus::Queued,
            build_target: shipyard_api::models::BuildTarget::Backend,
            image_digest: None,
            artifact_prefix: None,
            delivery_id: None,
            created_at: chrono::Utc::now(),
            started_at: None,
            finished_at: None,
            failure_reason: None,
        })
        .await
        .unwrap();
    queue
        .enqueue(
            BuildJob::new(
                b_ok_id,
                p_id,
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string(),
                "main".to_string(),
                "https://github.com/AryanSharma48/Online-Buzzer".to_string(),
            )
            .with_root_dir(Some("backend".to_string())),
        )
        .await
        .unwrap();
    let ok_build = worker.process_one_job().await.unwrap().unwrap();
    assert_eq!(ok_build.status, BuildStatus::Succeeded);

    let envs = mock_state.start_build_envs.lock().await;
    assert_eq!(envs.len(), 1);
    assert_eq!(envs[0].get("ROOT_DIR").map(String::as_str), Some("backend"));
    let generated_df =
        String::from_utf8(hex::decode(envs[0].get("SHIPYARD_DOCKERFILE_HEX").unwrap()).unwrap())
            .unwrap();
    assert!(generated_df.contains("COPY backend/requirements.txt ./backend/requirements.txt"));
    assert!(generated_df.contains("WORKDIR /app/backend"));
    assert!(generated_df.contains(
        "CMD [\"gunicorn\", \"-k\", \"eventlet\", \"-w\", \"1\", \"app:app\", \"--bind\", \"0.0.0.0:3000\"]"
    ));

    let logs = store.get_build_logs(b_ok_id).await.unwrap().unwrap();
    assert!(logs.content.contains("(root_dir: backend)"));
}

#[tokio::test]
async fn test_live_build_logs_cache_offset_and_cold_archive_transition() {
    use axum::{Json, Router, extract::State, routing::post};
    use http_body_util::BodyExt;
    use shipyard_api::aws::AwsCredentials;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;

    #[derive(Clone)]
    struct MockCwState {
        calls: Arc<AtomicUsize>,
        mode: Arc<tokio::sync::Mutex<&'static str>>,
    }

    async fn mock_cw_handler(
        State(state): State<MockCwState>,
        _body: String,
    ) -> (StatusCode, Json<serde_json::Value>) {
        state.calls.fetch_add(1, Ordering::SeqCst);
        let mode = *state.mode.lock().await;
        match mode {
            "not_found" => (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "__type": "ResourceNotFoundException",
                    "message": "The specified log stream does not exist."
                })),
            ),
            "throttled" => (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "__type": "ThrottlingException",
                    "message": "Rate exceeded"
                })),
            ),
            _ => (
                StatusCode::OK,
                Json(serde_json::json!({
                    "events": [
                        { "timestamp": 1, "message": "step 1: clone\n" },
                        { "timestamp": 2, "message": "step 2: docker build\n" }
                    ],
                    "nextForwardToken": "tok-2"
                })),
            ),
        }
    }

    let cw_state = MockCwState {
        calls: Arc::new(AtomicUsize::new(0)),
        mode: Arc::new(tokio::sync::Mutex::new("ok")),
    };
    let cw_app = Router::new()
        .route("/", post(mock_cw_handler))
        .with_state(cw_state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, cw_app).await.unwrap();
    });

    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let creds = AwsCredentials {
        access_key_id: "AKIA_TEST".to_string(),
        secret_access_key: "SECRET_TEST".to_string(),
        session_token: None,
        region: "us-east-1".to_string(),
    };
    let state = AppState::new(
        store.clone(),
        Arc::new(MockRuntimeAdapter::new()),
        queue,
        "secret".to_string(),
    )
    .with_cloudwatch_logs(
        "/ecs/shipyard-apps",
        Some(format!("http://{addr}/")),
        Some(creds),
    );
    let app = create_app(state);

    let project_id = Uuid::new_v4();
    let build_id = Uuid::new_v4();
    store
        .create_build(Build {
            id: build_id,
            project_id,
            commit_sha: "live-sha".to_string(),
            branch: "main".to_string(),
            status: BuildStatus::Building,
            build_target: shipyard_api::models::BuildTarget::Backend,
            image_digest: None,
            artifact_prefix: None,
            delivery_id: None,
            created_at: chrono::Utc::now(),
            started_at: Some(chrono::Utc::now()),
            finished_at: None,
            failure_reason: None,
        })
        .await
        .unwrap();
    store
        .set_build_log_stream(
            build_id,
            "/aws/codebuild/shipyard".to_string(),
            "stream-1".to_string(),
        )
        .await
        .unwrap();

    // 1. First live poll fetches from CloudWatch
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
    assert_eq!(body["is_live"], true);
    assert_eq!(body["next_offset"], 2);
    assert_eq!(body["content"], "step 1: clone\nstep 2: docker build");
    assert_eq!(cw_state.calls.load(Ordering::SeqCst), 1);

    // 2. Immediate second poll with ?offset=1 hits 3s RAM cache (no extra CloudWatch call)
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/builds/{build_id}/logs?offset=1"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(body["is_live"], true);
    assert_eq!(body["next_offset"], 2);
    assert_eq!(body["content"], "step 2: docker build");
    assert_eq!(cw_state.calls.load(Ordering::SeqCst), 1);

    // 3. Build finishes -> serves archived Postgres snapshot (no CloudWatch call)
    store
        .save_build_logs(
            build_id,
            &[
                "[shipyard] Detected Node.js".to_string(),
                "step 1: clone".to_string(),
                "step 2: docker build".to_string(),
                "[shipyard] Published ECR image".to_string(),
            ],
        )
        .await
        .unwrap();
    store
        .update_build_status(
            build_id,
            BuildStatus::Succeeded,
            Some("sha256:abc".to_string()),
            None,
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
    assert_eq!(body["is_live"], false);
    assert_eq!(body["next_offset"], 4);
    assert!(
        body["content"]
            .as_str()
            .unwrap()
            .contains("Published ECR image")
    );
    assert_eq!(cw_state.calls.load(Ordering::SeqCst), 1);

    // 4. ResourceNotFoundException / ThrottlingException on a fresh active build degrade softly
    let build2_id = Uuid::new_v4();
    store
        .create_build(Build {
            id: build2_id,
            project_id,
            commit_sha: "live-sha-2".to_string(),
            branch: "main".to_string(),
            status: BuildStatus::Building,
            build_target: shipyard_api::models::BuildTarget::Backend,
            image_digest: None,
            artifact_prefix: None,
            delivery_id: None,
            created_at: chrono::Utc::now(),
            started_at: Some(chrono::Utc::now()),
            finished_at: None,
            failure_reason: None,
        })
        .await
        .unwrap();
    store
        .set_build_log_stream(
            build2_id,
            "/aws/codebuild/shipyard".to_string(),
            "stream-2".to_string(),
        )
        .await
        .unwrap();

    *cw_state.mode.lock().await = "throttled";
    let res = app
        .oneshot(
            Request::builder()
                .uri(format!("/builds/{build2_id}/logs"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(body["is_live"], true);
    assert_eq!(body["content"], "");
    assert_eq!(body["next_offset"], 0);
}

#[test]
fn test_static_site_detection_whitelist_and_dockerfile() {
    use shipyard_api::builder::codebuild::render_buildspec;

    let base = std::env::temp_dir().join(format!("shipyard-static-test-{}", Uuid::new_v4()));
    let write_pkg = |name: &str, pkg: &str| {
        let dir = base.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("package.json"), pkg).unwrap();
        dir
    };

    // Vite SPA -> StaticSite (dist)
    let vite_dir = write_pkg(
        "vite-app",
        r#"{"scripts":{"dev":"vite","build":"tsc -b && vite build"},"devDependencies":{"vite":"^6.0.0"}}"#,
    );
    let vite_rt = detect_from_dir(&vite_dir).unwrap();
    assert!(matches!(
        &vite_rt,
        DetectedRuntime::StaticSite { output_dir, .. } if output_dir == "dist"
    ));

    // CRA with dev start script -> StaticSite (build)
    let cra_dir = write_pkg(
        "cra-app",
        r#"{"scripts":{"start":"react-scripts start","build":"react-scripts build"},"dependencies":{"react-scripts":"5.0.1"}}"#,
    );
    assert!(matches!(
        detect_from_dir(&cra_dir).unwrap(),
        DetectedRuntime::StaticSite { output_dir, .. } if output_dir == "build"
    ));

    // Static Astro -> StaticSite (dist); SSR Astro -> Node
    let astro_static = write_pkg(
        "astro-static",
        r#"{"scripts":{"build":"astro build","start":"astro dev"},"dependencies":{"astro":"^5.0.0"}}"#,
    );
    assert!(matches!(
        detect_from_dir(&astro_static).unwrap(),
        DetectedRuntime::StaticSite { output_dir, .. } if output_dir == "dist"
    ));
    let astro_ssr = write_pkg(
        "astro-ssr",
        r#"{"scripts":{"build":"astro build"},"dependencies":{"astro":"^5.0.0","@astrojs/node":"^9.0.0"},"devDependencies":{"vite":"^6.0.0"}}"#,
    );
    assert!(matches!(
        detect_from_dir(&astro_ssr).unwrap(),
        DetectedRuntime::Node(_)
    ));

    // Unsupported or server frameworks stay Node
    for (name, pkg) in [
        (
            "angular",
            r#"{"scripts":{"build":"ng build"},"devDependencies":{"@angular/cli":"^19.0.0"}}"#,
        ),
        (
            "gatsby",
            r#"{"scripts":{"build":"gatsby build"},"dependencies":{"gatsby":"^5.0.0"}}"#,
        ),
        (
            "nuxt",
            r#"{"scripts":{"build":"nuxt build"},"dependencies":{"nuxt":"^3.0.0"}}"#,
        ),
        (
            "nextjs",
            r#"{"scripts":{"build":"next build","start":"next start"},"dependencies":{"next":"^15.0.0"}}"#,
        ),
        (
            "express",
            r#"{"scripts":{"build":"tsc","start":"node dist/server.js"},"dependencies":{"express":"^4.0.0"}}"#,
        ),
        (
            "serve",
            r#"{"scripts":{"build":"vite build","start":"serve -s dist"},"devDependencies":{"vite":"^6.0.0"}}"#,
        ),
    ] {
        let dir = write_pkg(name, pkg);
        assert!(
            matches!(detect_from_dir(&dir).unwrap(), DetectedRuntime::Node(_)),
            "expected {name} to stay Node"
        );
    }

    // Monorepo static Dockerfile with public build args
    let DetectedRuntime::StaticSite { node, output_dir } = vite_rt else {
        unreachable!();
    };
    let df = DockerfileGenerator::generate_static_for_root(
        &node,
        &output_dir,
        Some("apps/web"),
        &["VITE_API_BASE_URL".to_string()],
    );
    assert!(df.contains("FROM node:22-alpine AS deps"));
    assert!(df.contains("FROM node:22-alpine AS builder"));
    assert!(df.contains("ARG VITE_API_BASE_URL"));
    assert!(df.contains("FROM nginxinc/nginx-unprivileged:1.27-alpine AS runner"));
    assert!(df.contains("listen 3000;"));
    assert!(df.contains("try_files $uri $uri/ /index.html;"));
    assert!(df.contains(
        "COPY --from=builder --chown=nginx:nginx /app/apps/web/dist /usr/share/nginx/html"
    ));
    assert!(df.contains("HEALTHCHECK"));

    let buildspec = render_buildspec();
    assert!(buildspec.contains("git checkout --detach \"$COMMIT_SHA\""));
    assert!(buildspec.contains("SHIPYARD_BUILD_ARG_KEYS"));
    assert!(buildspec.contains("--build-arg \"$k\""));

    let _ = std::fs::remove_dir_all(&base);
}
