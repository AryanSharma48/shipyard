mod common;

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path as AxumPath, State},
    http::{HeaderMap, StatusCode, header},
    routing::{get, post},
};
use chrono::TimeZone;
use common::{
    create_project_api, get as http_get, make_build, make_project, post_webhook, response_json,
    spawn_router,
};
use serde_json::{Value, json};
use shipyard_api::adapter::MockRuntimeAdapter;
use shipyard_api::aws::{AwsCredentials, AwsSigV4Client, SigV4Request};
use shipyard_api::builder::codebuild::{parse_github_owner_repo, render_buildspec};
use shipyard_api::builder::{
    BuildWorker, CodeBuildConfig, CodeBuildContainerRunner, DetectedRuntime, DockerfileGenerator,
    NodeDetector, NodeProjectConfig, PackageManager, PythonDetector, PythonPackageManager,
    PythonProjectConfig, detect_from_dir, detect_from_dir_with_root, inspect_local_dir,
    inspect_repo_paths,
};
use shipyard_api::error::ApiError;
use shipyard_api::models::{
    Build, BuildStatus, DeploymentStatus, format_bounded_logs, normalize_root_dir,
};
use shipyard_api::queue::{BuildJob, JobQueue, MemoryJobQueue, SqsJobQueue};
use shipyard_api::store::{BoxFuture, MemoryProjectStore, ProjectStore};
use shipyard_api::{AppState, create_app};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::Mutex;
use uuid::Uuid;

async fn enqueue_backend_build(
    store: &Arc<MemoryProjectStore>,
    queue: &dyn JobQueue,
    project_id: Uuid,
    commit_sha: &str,
    repo_url: &str,
    root_dir: Option<&str>,
) -> Build {
    let build = store
        .create_build(make_build(project_id, commit_sha))
        .await
        .unwrap();
    let job = BuildJob::new(
        build.id,
        project_id,
        commit_sha.to_string(),
        "main".to_string(),
        repo_url.to_string(),
    )
    .with_root_dir(root_dir.map(str::to_string));
    queue.enqueue(job).await.unwrap();
    build
}

#[test]
fn test_node_detector_package_json_variants_and_lockfile_fallbacks() {
    // Full pnpm config
    let full = NodeDetector::detect_from_package_json(
        r#"{"name":"my-express-app","version":"1.0.0","packageManager":"pnpm@8.15.0","scripts":{"build":"tsc -b","start":"node dist/index.js"}}"#,
    )
    .unwrap();
    assert_eq!(full.package_manager, PackageManager::Pnpm);
    assert_eq!(full.install_command, "pnpm install --frozen-lockfile");
    assert_eq!(full.build_command.as_deref(), Some("pnpm run build"));
    assert_eq!(full.start_command, "pnpm start");

    // Minimal defaults
    let minimal =
        NodeDetector::detect_from_package_json(r#"{"name":"simple-api","main":"server.js"}"#)
            .unwrap();
    assert_eq!(minimal.package_manager, PackageManager::Npm);
    assert_eq!(minimal.install_command, "npm ci");
    assert_eq!(minimal.build_command, None);
    assert_eq!(minimal.start_command, "node server.js");

    // Invalid JSON rejected
    assert!(NodeDetector::detect_from_package_json("this is not json").is_err());

    // Lockfile presence vs fallback install commands
    let plain_npm = r#"{"name":"site","scripts":{"build":"next build","start":"next start"}}"#;
    let with_lock = NodeDetector::detect_with_lockfiles(plain_npm, true, false, false).unwrap();
    assert_eq!(with_lock.install_command, "npm ci");

    let without_lock = NodeDetector::detect_with_lockfiles(plain_npm, false, false, false).unwrap();
    assert_eq!(without_lock.install_command, "npm install");
    assert!(DockerfileGenerator::generate(&without_lock, None).contains("RUN npm install"));

    for (pkg, expected_pm, expected_install) in [
        (
            r#"{"name":"site","packageManager":"pnpm@9.0.0"}"#,
            PackageManager::Pnpm,
            "pnpm install",
        ),
        (
            r#"{"name":"site","packageManager":"yarn@4.0.0"}"#,
            PackageManager::Yarn,
            "yarn install",
        ),
    ] {
        let cfg = NodeDetector::detect_with_lockfiles(pkg, false, false, false).unwrap();
        assert_eq!(cfg.package_manager, expected_pm);
        assert_eq!(cfg.install_command, expected_install);
    }

    let dir = std::env::temp_dir().join(format!("shipyard-no-lock-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("package.json"), plain_npm).unwrap();
    let detected = detect_from_dir(&dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(matches!(detected, DetectedRuntime::Node(cfg) if cfg.install_command == "npm install"));
}

#[tokio::test]
async fn test_build_worker_end_to_end_success_and_failure() {
    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let worker = BuildWorker::new(store.clone(), queue.clone());
    let project_id = Uuid::new_v4();

    // Success case
    let ok_build = enqueue_backend_build(
        &store,
        queue.as_ref(),
        project_id,
        "commit-abc1234",
        "https://github.com/org/repo",
        None,
    )
    .await;
    let finished = worker.process_one_job().await.unwrap().unwrap();
    assert_eq!(finished.status, BuildStatus::Succeeded);
    assert!(
        finished
            .image_digest
            .as_deref()
            .unwrap()
            .starts_with("sha256:")
    );
    assert!(finished.started_at.is_some());
    assert!(finished.finished_at.is_some());
    assert_eq!(
        store.get_build(ok_build.id).await.unwrap().unwrap().status,
        BuildStatus::Succeeded
    );

    // Failure case
    enqueue_backend_build(
        &store,
        queue.as_ref(),
        project_id,
        "fail-compile-err",
        "https://github.com/org/repo",
        None,
    )
    .await;
    let failed = worker.process_one_job().await.unwrap().unwrap();
    assert_eq!(failed.status, BuildStatus::Failed);
    assert!(
        failed
            .failure_reason
            .unwrap()
            .contains("Build compilation failed")
    );
}

#[tokio::test]
async fn test_build_worker_automated_deployment_success_and_adapter_failure() {
    // 1. Successful build -> automated healthy deployment + persisted logs
    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let adapter = Arc::new(MockRuntimeAdapter::new());
    let worker = BuildWorker::with_adapter(store.clone(), queue.clone(), adapter);

    let project = store
        .create_project(make_project(
            "auto-deploy-app",
            "https://github.com/org/auto-deploy-app",
        ))
        .await
        .unwrap();
    let build = enqueue_backend_build(
        &store,
        queue.as_ref(),
        project.id,
        "commit-deploy-999",
        &project.repo_url,
        None,
    )
    .await;

    let (finished, triggered) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.status, BuildStatus::Succeeded);
    assert!(finished.image_digest.is_some());
    let dep = triggered.unwrap();
    assert_eq!(dep.project_id, project.id);
    assert_eq!(dep.build_id, Some(build.id));
    assert_eq!(dep.environment, "production");
    assert_eq!(dep.commit_sha, "commit-deploy-999");
    assert_eq!(dep.status, DeploymentStatus::Healthy);
    assert!(dep.target_url.as_deref().unwrap().starts_with("https://"));

    let logs = store.get_build_logs(build.id).await.unwrap().unwrap();
    assert!(!logs.truncated);
    assert!(logs.content.contains("Reading Dockerfile"));
    assert_eq!(
        store
            .list_deployments_by_project(project.id, 10)
            .await
            .unwrap()
            .len(),
        1
    );

    // 2. Adapter deploy failure on a fresh project keeps build Succeeded and records Failed deployment
    let failing_project = store
        .create_project(make_project(
            "failing-deploy-app",
            "https://github.com/org/failing-deploy-app",
        ))
        .await
        .unwrap();
    let failing_worker = BuildWorker::with_adapter(
        store.clone(),
        queue.clone(),
        Arc::new(MockRuntimeAdapter::with_failure()),
    );
    enqueue_backend_build(
        &store,
        queue.as_ref(),
        failing_project.id,
        "commit-good-adapter-error",
        &failing_project.repo_url,
        None,
    )
    .await;
    let (finished2, triggered2) = failing_worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished2.status, BuildStatus::Succeeded);
    let dep2 = triggered2.unwrap();
    assert_eq!(dep2.status, DeploymentStatus::Failed);
    assert!(
        dep2.failure_reason
            .unwrap()
            .contains("Mock adapter failed to deploy deployment")
    );
}

#[tokio::test]
async fn test_webhook_to_automated_deployment_full_loop() {
    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let adapter = Arc::new(MockRuntimeAdapter::new());
    let secret = "webhook-full-loop-secret";
    let app = create_app(AppState::new(
        store.clone(),
        adapter.clone(),
        queue.clone(),
        secret.to_string(),
    ));

    create_project_api(
        &app,
        json!({
            "name": "full-loop-service",
            "repo_url": "https://github.com/org/full-loop-service",
            "default_branch": "main"
        }),
    )
    .await;
    let project_id = store.list_projects().await.unwrap()[0].id;

    let push_body = json!({
        "ref": "refs/heads/main",
        "after": "full-loop-sha-456",
        "repository": { "full_name": "org/full-loop-service" }
    })
    .to_string();
    assert_eq!(
        post_webhook(&app, secret, "push", None, &push_body)
            .await
            .status(),
        StatusCode::ACCEPTED
    );
    assert_eq!(queue.len().await, 1);

    let worker = BuildWorker::with_adapter(store, queue.clone(), adapter);
    let (build, deployment) = worker
        .process_one_job_with_deployment()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(build.status, BuildStatus::Succeeded);
    assert_eq!(queue.len().await, 0);

    let dep = deployment.unwrap();
    assert_eq!(dep.project_id, project_id);
    assert_eq!(dep.commit_sha, "full-loop-sha-456");
    assert_eq!(dep.status, DeploymentStatus::Healthy);
    assert_eq!(
        http_get(&app, &format!("/deployments/{}", dep.id))
            .await
            .status(),
        StatusCode::OK
    );
}

#[test]
fn test_dockerfile_generator_node_package_managers_and_monorepo_root_dir() {
    let cases = [
        (
            NodeProjectConfig {
                package_manager: PackageManager::Npm,
                install_command: "npm ci".to_string(),
                build_command: Some("npm run build".to_string()),
                start_command: "node dist/index.js".to_string(),
            },
            Some("20-alpine"),
            vec![
                "FROM node:20-alpine AS deps",
                "COPY package.json package-lock.json* ./",
                "RUN npm ci",
                "FROM node:20-alpine AS builder",
                "RUN npm run build",
                "FROM node:20-alpine AS runner",
                "ENV NODE_ENV=production",
                "USER node",
                "EXPOSE 3000",
                "CMD [\"node\", \"dist/index.js\"]",
            ],
        ),
        (
            NodeProjectConfig {
                package_manager: PackageManager::Pnpm,
                install_command: "pnpm install --frozen-lockfile".to_string(),
                build_command: None,
                start_command: "pnpm start".to_string(),
            },
            None,
            vec![
                "pnpm-lock.yaml*",
                "RUN corepack enable && corepack prepare pnpm@latest --activate",
                "RUN pnpm install --frozen-lockfile",
                "CMD [\"pnpm\", \"start\"]",
            ],
        ),
        (
            NodeProjectConfig {
                package_manager: PackageManager::Yarn,
                install_command: "yarn install --frozen-lockfile".to_string(),
                build_command: Some("yarn run build".to_string()),
                start_command: "yarn start".to_string(),
            },
            Some("22-alpine"),
            vec![
                "FROM node:22-alpine AS deps",
                "yarn.lock*",
                "RUN corepack enable && corepack prepare yarn@stable --activate",
                "RUN yarn install --frozen-lockfile",
            ],
        ),
    ];
    for (cfg, tag, expected) in cases {
        let df = DockerfileGenerator::generate(&cfg, tag);
        for snippet in expected {
            assert!(df.contains(snippet), "missing '{snippet}' in:\n{df}");
        }
    }

    // Monorepo root_dir for Node and Python
    let node_df = DockerfileGenerator::resolve_for_root(
        &DetectedRuntime::Node(NodeProjectConfig {
            package_manager: PackageManager::Npm,
            install_command: "npm install".to_string(),
            build_command: Some("npm run build".to_string()),
            start_command: "npm start".to_string(),
        }),
        Some("website"),
    );
    assert!(node_df.contains("WORKDIR /app/website"));
    assert!(node_df.contains("COPY website/package.json website/package-lock.json* ./"));
    assert!(node_df.contains(
        "COPY . .\nWORKDIR /app/website\nCOPY --from=deps /app/website/node_modules ./node_modules"
    ));
    assert!(
        node_df.contains("COPY --from=builder --chown=node:node /app ./\nWORKDIR /app/website")
    );

    let py_df = DockerfileGenerator::resolve_for_root(
        &DetectedRuntime::Python(PythonProjectConfig {
            package_manager: PythonPackageManager::Pip,
            install_command: "pip install --no-cache-dir -r requirements.txt".to_string(),
            start_command: "gunicorn app:app --bind 0.0.0.0:3000".to_string(),
        }),
        Some("backend"),
    );
    assert!(py_df.contains("COPY backend/requirements.txt ./backend/requirements.txt"));
    assert!(py_df.contains("WORKDIR /app/backend"));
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
    let store = Arc::new(MemoryProjectStore::new());
    let app = create_app(AppState::with_store(store.clone()));
    let build = store
        .create_build(make_build(Uuid::new_v4(), "logs-sha"))
        .await
        .unwrap();

    // Queued build returns empty logs
    let res = http_get(&app, &format!("/builds/{}/logs", build.id)).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = response_json(res).await;
    assert_eq!(body["content"], "");
    assert_eq!(body["truncated"], false);

    // After saving logs, route returns them
    store
        .save_build_logs(
            build.id,
            &["step 1".to_string(), "step 2 complete".to_string()],
        )
        .await
        .unwrap();
    let res = http_get(&app, &format!("/builds/{}/logs", build.id)).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        response_json(res).await["content"],
        "step 1\nstep 2 complete"
    );

    // Non-existent build returns 404
    assert_eq!(
        http_get(&app, &format!("/builds/{}/logs", Uuid::new_v4()))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn test_build_worker_acknowledges_job_and_recovers_interrupted_building_state() {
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
        fn ack(&self, _: &BuildJob) -> BoxFuture<'_, Result<(), ApiError>> {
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
    let mut interrupted = make_build(project_id, "recover-sha-123");
    interrupted.status = BuildStatus::Building;
    interrupted.started_at = Some(chrono::Utc::now());
    let build_id = interrupted.id;
    store.create_build(interrupted).await.unwrap();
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
    #[derive(Default)]
    struct MockSqsState {
        messages: Mutex<VecDeque<(String, String)>>,
        deleted_handles: Mutex<Vec<String>>,
    }

    async fn sqs_handler(
        State(state): State<Arc<MockSqsState>>,
        headers: HeaderMap,
        raw_body: Bytes,
    ) -> Json<Value> {
        assert_eq!(
            headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/x-amz-json-1.0")
        );
        let auth = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(auth.starts_with("AWS4-HMAC-SHA256 Credential=test-key/"));
        assert!(auth.contains("/ap-southeast-2/sqs/aws4_request"));

        let body: Value = serde_json::from_slice(&raw_body).unwrap();
        match headers
            .get("x-amz-target")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
        {
            "AmazonSQS.SendMessage" => {
                let handle = format!("rh-{}", Uuid::new_v4());
                state
                    .messages
                    .lock()
                    .await
                    .push_back((body["MessageBody"].as_str().unwrap().to_string(), handle));
                Json(json!({ "MessageId": "msg-1" }))
            }
            "AmazonSQS.ReceiveMessage" => match state.messages.lock().await.pop_front() {
                Some((msg_body, handle)) => Json(json!({
                    "Messages": [{ "MessageId": "msg-1", "ReceiptHandle": handle, "Body": msg_body }]
                })),
                None => Json(json!({})),
            },
            "AmazonSQS.DeleteMessage" => {
                state
                    .deleted_handles
                    .lock()
                    .await
                    .push(body["ReceiptHandle"].as_str().unwrap().to_string());
                Json(json!({}))
            }
            other => panic!("Unexpected SQS target: {other}"),
        }
    }

    let sqs_state = Arc::new(MockSqsState::default());
    let (base_url, _srv) = spawn_router(
        Router::new()
            .route("/123456789012/shipyard-build-queue", post(sqs_handler))
            .with_state(sqs_state.clone()),
    )
    .await;

    let sqs = SqsJobQueue::new(
        format!("{base_url}/123456789012/shipyard-build-queue"),
        "ap-southeast-2",
        "test-key",
        "test-secret",
        None,
    );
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
    assert_eq!(
        sqs_state.deleted_handles.lock().await.as_slice(),
        &[dequeued.receipt_handle.unwrap()]
    );
    assert!(sqs.dequeue().await.unwrap().is_none());
}

#[test]
fn test_python_detector_and_hardened_dockerfile() {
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

    // SocketIO + eventlet vs plain gunicorn
    assert_eq!(
        PythonDetector::detect(
            Some("flask\nflask-socketio\neventlet\ngunicorn\n"),
            None,
            &["app.py"]
        )
        .unwrap()
        .start_command,
        "gunicorn -k eventlet -w 1 app:app --bind 0.0.0.0:3000"
    );
    assert_eq!(
        PythonDetector::detect(Some("flask\ngunicorn\n"), None, &["app.py"])
            .unwrap()
            .start_command,
        "gunicorn app:app --bind 0.0.0.0:3000"
    );
    assert!(PythonDetector::detect(None, None, &[]).is_err());

    let df = DockerfileGenerator::generate_python(
        &PythonProjectConfig {
            package_manager: PythonPackageManager::Pip,
            install_command: "pip install --no-cache-dir -r requirements.txt".to_string(),
            start_command: "uvicorn main:app --host 0.0.0.0 --port 3000".to_string(),
        },
        None,
    );
    for snippet in [
        "FROM python:3.12-slim AS builder",
        "RUN python -m venv /opt/venv",
        "USER appuser",
        "EXPOSE 3000",
        "HEALTHCHECK",
        "CMD [\"uvicorn\", \"main:app\", \"--host\", \"0.0.0.0\", \"--port\", \"3000\"]",
    ] {
        assert!(df.contains(snippet), "missing '{snippet}'");
    }
}

#[test]
fn test_detect_from_dir_custom_dockerfile_passthrough_node_python_and_unsupported() {
    let base = std::env::temp_dir().join(format!("shipyard-detect-{}", Uuid::new_v4()));

    // 1. Custom Dockerfile wins over package.json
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

    // 2. Node lockfile detection (pnpm-lock.yaml)
    let node_dir = base.join("node-pnpm");
    std::fs::create_dir_all(&node_dir).unwrap();
    std::fs::write(
        node_dir.join("package.json"),
        r#"{"name":"api","scripts":{"build":"tsc","start":"node dist/index.js"}}"#,
    )
    .unwrap();
    std::fs::write(node_dir.join("pnpm-lock.yaml"), "lockfileVersion: '9.0'").unwrap();
    let detected_node = detect_from_dir(&node_dir).unwrap();
    assert!(matches!(
        &detected_node,
        DetectedRuntime::Node(cfg)
            if cfg.package_manager == PackageManager::Pnpm
                && cfg.install_command == "pnpm install --frozen-lockfile"
                && cfg.start_command == "pnpm start"
    ));
    assert!(DockerfileGenerator::resolve(&detected_node).contains("FROM node:22-alpine"));

    // 3. Python nested app/main.py
    let py_dir = base.join("py-fastapi");
    std::fs::create_dir_all(py_dir.join("app")).unwrap();
    std::fs::write(py_dir.join("requirements.txt"), "fastapi\nuvicorn\n").unwrap();
    std::fs::write(py_dir.join("app/main.py"), "app = object()\n").unwrap();
    let detected_py = detect_from_dir(&py_dir).unwrap();
    assert!(matches!(
        &detected_py,
        DetectedRuntime::Python(cfg) if cfg.start_command == "uvicorn app.main:app --host 0.0.0.0 --port 3000"
    ));
    assert!(DockerfileGenerator::resolve(&detected_py).contains("FROM python:3.12-slim"));

    // 4. Unsupported empty dir returns BadRequest
    let empty_dir = base.join("empty");
    std::fs::create_dir_all(&empty_dir).unwrap();
    assert!(
        detect_from_dir(&empty_dir)
            .unwrap_err()
            .to_string()
            .contains("Unsupported repository")
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn test_shared_aws_sigv4_signer_headers_and_services() {
    let fixed_now = chrono::Utc
        .with_ymd_and_hms(2026, 11, 29, 12, 0, 0)
        .unwrap();

    // Missing credentials returns explicit error
    let unconfigured = AwsSigV4Client::new(AwsCredentials::new("ap-southeast-2", "", "", None));
    assert!(
        unconfigured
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
            .unwrap_err()
            .to_string()
            .contains("AWS credentials")
    );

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

    // S3/R2 requests must include and sign x-amz-content-sha256 (even on empty-body GET)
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
    assert!(
        r2_headers
            .get(header::AUTHORIZATION)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("SignedHeaders=content-type;host;x-amz-content-sha256;x-amz-date")
    );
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
fn test_parse_github_owner_repo_and_normalize_root_dir() {
    for input in [
        "https://github.com/acme/web-app",
        "https://github.com/acme/web-app.git/",
        "git@github.com:acme/web-app.git",
        "acme/web-app",
    ] {
        assert_eq!(
            parse_github_owner_repo(input).unwrap(),
            ("acme".to_string(), "web-app".to_string()),
            "{input}"
        );
    }
    for bad in ["https://gitlab.com/acme/web-app", "acme/.."] {
        assert!(parse_github_owner_repo(bad).is_err(), "{bad}");
    }

    for (input, expected) in [
        (None, None),
        (Some(""), None),
        (Some("  .  "), None),
        (Some("./"), None),
        (Some("/"), None),
        (Some("./backend/"), Some("backend")),
        (Some("apps\\api\\"), Some("apps/api")),
    ] {
        assert_eq!(normalize_root_dir(input).unwrap().as_deref(), expected);
    }
    for bad in ["../outside", "backend/../etc", "backend//api", "bad dir"] {
        assert!(normalize_root_dir(Some(bad)).is_err(), "{bad}");
    }
}

type MockRepoTree = (Vec<&'static str>, HashMap<&'static str, &'static str>);

#[derive(Clone)]
struct MockCodeBuildState {
    repos: Arc<HashMap<String, MockRepoTree>>,
    start_build_envs: Arc<Mutex<Vec<HashMap<String, String>>>>,
    poll_counts: Arc<Mutex<HashMap<String, usize>>>,
    fail_build: Arc<AtomicBool>,
}

async fn spawn_codebuild_mock(
    repos: HashMap<String, MockRepoTree>,
) -> (Arc<CodeBuildContainerRunner>, MockCodeBuildState) {
    async fn github_tree(
        State(st): State<MockCodeBuildState>,
        AxumPath((owner, repo, _sha)): AxumPath<(String, String, String)>,
        headers: HeaderMap,
    ) -> Json<Value> {
        assert!(headers.get(header::USER_AGENT).is_some());
        let (files, _) = st
            .repos
            .get(&format!("{owner}/{repo}"))
            .expect("unknown mock repo");
        let tree: Vec<Value> = files
            .iter()
            .map(|p| json!({ "path": p, "type": "blob" }))
            .collect();
        Json(json!({ "tree": tree }))
    }

    async fn github_contents(
        State(st): State<MockCodeBuildState>,
        AxumPath((owner, repo, file_path)): AxumPath<(String, String, String)>,
    ) -> (StatusCode, String) {
        let (_, contents) = st
            .repos
            .get(&format!("{owner}/{repo}"))
            .expect("unknown mock repo");
        match contents.get(file_path.as_str()) {
            Some(text) => (StatusCode::OK, (*text).to_string()),
            None => (StatusCode::NOT_FOUND, "not found".to_string()),
        }
    }

    async fn aws_rpc(
        State(st): State<MockCodeBuildState>,
        headers: HeaderMap,
        raw_body: Bytes,
    ) -> Json<Value> {
        let auth = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(auth.starts_with("AWS4-HMAC-SHA256 Credential=test-ak/"));
        let body: Value = serde_json::from_slice(&raw_body).unwrap();
        match headers
            .get("x-amz-target")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
        {
            "CodeBuild_20161006.StartBuild" => {
                assert_eq!(body["projectName"], "shipyard-builder");
                let env_map: HashMap<String, String> = body["environmentVariablesOverride"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|i| {
                        (
                            i["name"].as_str().unwrap().to_string(),
                            i["value"].as_str().unwrap().to_string(),
                        )
                    })
                    .collect();
                let mut guard = st.start_build_envs.lock().await;
                guard.push(env_map);
                Json(json!({ "build": { "id": format!("shipyard-builder:cb-{}", guard.len()) } }))
            }
            "CodeBuild_20161006.BatchGetBuilds" => {
                let id = body["ids"][0].as_str().unwrap().to_string();
                let mut counts = st.poll_counts.lock().await;
                let count = counts.entry(id.clone()).or_insert(0);
                *count += 1;
                let status = if *count == 1 {
                    "IN_PROGRESS"
                } else if st.fail_build.load(Ordering::SeqCst) {
                    "FAILED"
                } else {
                    "SUCCEEDED"
                };
                Json(json!({
                    "builds": [{
                        "id": id,
                        "buildStatus": status,
                        "logs": { "groupName": "/aws/codebuild/shipyard-builder", "streamName": "cb-stream-1" }
                    }]
                }))
            }
            "Logs_20140328.GetLogEvents" => {
                if body.get("nextToken").is_none() {
                    Json(
                        json!({ "events": [{ "message": "[Container] Running docker build\n" }], "nextForwardToken": "f/page-2" }),
                    )
                } else if body["nextToken"] == "f/page-2" {
                    Json(
                        json!({ "events": [{ "message": "[Container] Build phase complete\n" }], "nextForwardToken": "f/page-2" }),
                    )
                } else {
                    Json(json!({ "events": [] }))
                }
            }
            "AmazonEC2ContainerRegistry_V20150921.DescribeImages" => {
                assert_eq!(body["repositoryName"], "shipyard-apps");
                assert!(!body["imageIds"][0]["imageTag"].as_str().unwrap().is_empty());
                Json(json!({
                    "imageDetails": [{
                        "imageDigest": "sha256:abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"
                    }]
                }))
            }
            other => panic!("Unexpected AWS RPC target: {other}"),
        }
    }

    let state = MockCodeBuildState {
        repos: Arc::new(repos),
        start_build_envs: Arc::new(Mutex::new(Vec::new())),
        poll_counts: Arc::new(Mutex::new(HashMap::new())),
        fail_build: Arc::new(AtomicBool::new(false)),
    };
    let router = Router::new()
        .route("/repos/{owner}/{repo}/git/trees/{sha}", get(github_tree))
        .route(
            "/repos/{owner}/{repo}/contents/{*path}",
            get(github_contents),
        )
        .route("/", post(aws_rpc))
        .with_state(state.clone());
    let (base_url, _srv) = spawn_router(router).await;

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
    (
        Arc::new(CodeBuildContainerRunner::new(aws, config).unwrap()),
        state,
    )
}

#[tokio::test]
async fn test_codebuild_ecr_runner_custom_node_python_monorepo_and_failure_logs() {
    let buildspec = render_buildspec();
    for snippet in [
        "ROOT_DIR",
        "CODEBUILD_SRC_DIR/src",
        "CODEBUILD_BUILD_SUCCEEDING",
        "unset GITHUB_INSTALLATION_TOKEN",
        "git checkout --detach \"$COMMIT_SHA\"",
        "SHIPYARD_BUILD_ARG_KEYS",
        "--build-arg \"$k\"",
    ] {
        assert!(buildspec.contains(snippet), "missing '{snippet}'");
    }
    assert!(!buildspec.contains("- cd src"));
    assert!(
        buildspec.find("SHIPYARD_DOCKERFILE_HEX").unwrap()
            < buildspec.find("cd -- \"$ROOT_DIR\"").unwrap()
    );
    assert!(buildspec.find("docker build").unwrap() < buildspec.find("docker login").unwrap());

    let repos = HashMap::from([
        (
            "acme/custom-go".to_string(),
            (
                vec!["Dockerfile", "main.go"],
                HashMap::from([("Dockerfile", "FROM golang:1.23-alpine\nCMD [\"./app\"]\n")]),
            ),
        ),
        (
            "acme/node-pnpm".to_string(),
            (
                vec!["package.json", "pnpm-lock.yaml"],
                HashMap::from([(
                    "package.json",
                    r#"{"name":"api","scripts":{"build":"tsc","start":"node dist/index.js"}}"#,
                )]),
            ),
        ),
        (
            "acme/py-fastapi".to_string(),
            (
                vec!["requirements.txt", "app/main.py"],
                HashMap::from([
                    ("requirements.txt", "fastapi==0.115.0\nuvicorn\n"),
                    ("app/main.py", "app = object()\n"),
                ]),
            ),
        ),
        (
            "AryanSharma48/Online-Buzzer".to_string(),
            (
                vec![
                    "README.md",
                    "backend/app.py",
                    "backend/requirements.txt",
                    "frontend/package.json",
                ],
                HashMap::from([
                    (
                        "backend/requirements.txt",
                        "flask\nflask-socketio\neventlet\ngunicorn\n",
                    ),
                    ("backend/app.py", "app = object()\n"),
                ]),
            ),
        ),
    ]);

    let (runner, mock_state) = spawn_codebuild_mock(repos).await;
    let store = Arc::new(MemoryProjectStore::new());
    let queue = Arc::new(MemoryJobQueue::new());
    let worker = BuildWorker::with_runner(store.clone(), queue.clone(), None, runner);

    let run = |repo: &'static str, sha: &'static str, root: Option<&'static str>| {
        let store = store.clone();
        let queue = queue.clone();
        let worker = &worker;
        async move {
            enqueue_backend_build(&store, queue.as_ref(), Uuid::new_v4(), sha, repo, root).await;
            worker.process_one_job().await.unwrap().unwrap()
        }
    };

    // 1. Custom Dockerfile passthrough
    let custom = run(
        "https://github.com/acme/custom-go",
        "1111111111111111111111111111111111111111",
        None,
    )
    .await;
    assert_eq!(custom.status, BuildStatus::Succeeded);
    assert_eq!(
        custom.image_digest.as_deref(),
        Some("sha256:abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789")
    );
    let custom_logs = store.get_build_logs(custom.id).await.unwrap().unwrap();
    for s in [
        "custom Dockerfile passthrough",
        "[Container] Running docker build",
        "[Container] Build phase complete",
        "Published ECR image",
    ] {
        assert!(custom_logs.content.contains(s));
    }

    // 2. Auto-detected Node.js (pnpm) & Python (FastAPI)
    assert_eq!(
        run(
            "https://github.com/acme/node-pnpm",
            "2222222222222222222222222222222222222222",
            None
        )
        .await
        .status,
        BuildStatus::Succeeded
    );
    assert_eq!(
        run(
            "https://github.com/acme/py-fastapi",
            "3333333333333333333333333333333333333333",
            None
        )
        .await
        .status,
        BuildStatus::Succeeded
    );

    // 3. Monorepo without root_dir fails listing deployable dirs; with root_dir="backend" succeeds
    let missing_root = run(
        "https://github.com/AryanSharma48/Online-Buzzer",
        "4444444444444444444444444444444444444444",
        None,
    )
    .await;
    assert_eq!(missing_root.status, BuildStatus::Failed);
    let reason = missing_root.failure_reason.unwrap();
    assert!(reason.contains("backend (python)") && reason.contains("frontend (node)"));

    let mono_ok = run(
        "https://github.com/AryanSharma48/Online-Buzzer",
        "5555555555555555555555555555555555555555",
        Some("backend"),
    )
    .await;
    assert_eq!(mono_ok.status, BuildStatus::Succeeded);
    assert!(
        store
            .get_build_logs(mono_ok.id)
            .await
            .unwrap()
            .unwrap()
            .content
            .contains("(root_dir: backend)")
    );

    // Verify StartBuild env vars for all 4 succeeded builds
    let envs = mock_state.start_build_envs.lock().await;
    assert!(!envs[0].contains_key("SHIPYARD_DOCKERFILE_HEX"));
    let decode_df = |idx: usize| {
        String::from_utf8(hex::decode(envs[idx].get("SHIPYARD_DOCKERFILE_HEX").unwrap()).unwrap())
            .unwrap()
    };
    let node_df = decode_df(1);
    assert!(
        node_df.contains("FROM node:22-alpine AS deps")
            && node_df.contains("pnpm install --frozen-lockfile")
            && node_df.contains("USER node")
    );
    let py_df = decode_df(2);
    assert!(
        py_df.contains("FROM python:3.12-slim AS builder")
            && py_df.contains("USER appuser")
            && py_df.contains(
                "CMD [\"uvicorn\", \"app.main:app\", \"--host\", \"0.0.0.0\", \"--port\", \"3000\"]"
            )
    );
    assert_eq!(envs[3].get("ROOT_DIR").map(String::as_str), Some("backend"));
    let mono_df = decode_df(3);
    assert!(mono_df.contains("COPY backend/requirements.txt ./backend/requirements.txt") && mono_df.contains("WORKDIR /app/backend") && mono_df.contains("CMD [\"gunicorn\", \"-k\", \"eventlet\", \"-w\", \"1\", \"app:app\", \"--bind\", \"0.0.0.0:3000\"]"));
    drop(envs);

    // 4. Failed CodeBuild preserves CloudWatch logs
    mock_state.fail_build.store(true, Ordering::SeqCst);
    let failed = run(
        "https://github.com/acme/node-pnpm",
        "6666666666666666666666666666666666666666",
        None,
    )
    .await;
    assert_eq!(failed.status, BuildStatus::Failed);
    assert!(failed.failure_reason.as_deref().unwrap().contains("FAILED"));
    let failed_logs = store.get_build_logs(failed.id).await.unwrap().unwrap();
    assert!(
        failed_logs
            .content
            .contains("[Container] Running docker build")
            && failed_logs
                .content
                .contains("[Container] Build phase complete")
    );
}

#[test]
fn test_inspect_repo_paths_and_local_dir() {
    // 1. Monorepo without root manifest
    let monorepo = inspect_repo_paths(
        "https://github.com/AryanSharma48/Online-Buzzer",
        "main",
        &[
            "README.md".into(),
            ".gitignore".into(),
            "backend/app.py".into(),
            "backend/requirements.txt".into(),
            "frontend/package.json".into(),
            "frontend/src/App.jsx".into(),
        ],
    );
    assert!(
        !monorepo.root_has_dockerfile
            && monorepo.root_lockfiles.is_empty()
            && !monorepo.root_deployable
    );
    assert!(monorepo.needs_root_dir_selection && monorepo.suggested_root_dir.is_none());
    assert_eq!(monorepo.directories.len(), 2);
    assert_eq!(monorepo.directories[0].path, "backend");
    assert_eq!(monorepo.directories[0].runtime.as_deref(), Some("python"));
    assert!(monorepo.directories[0].deployable);
    assert_eq!(monorepo.directories[1].path, "frontend");
    assert_eq!(monorepo.directories[1].runtime.as_deref(), Some("node"));
    assert!(monorepo.directories[1].deployable);

    // 2. Root Dockerfile + lockfile + non-deployable subdir
    let root_app = inspect_repo_paths(
        "https://github.com/acme/root-app",
        "main",
        &[
            "Dockerfile".into(),
            "package.json".into(),
            "package-lock.json".into(),
            "docs/guide.md".into(),
        ],
    );
    assert!(
        root_app.root_has_dockerfile
            && root_app.root_deployable
            && !root_app.needs_root_dir_selection
    );
    assert_eq!(root_app.root_lockfiles, vec!["package-lock.json"]);
    assert_eq!(root_app.suggested_root_dir.as_deref(), Some("."));
    assert_eq!(root_app.directories.len(), 1);
    assert!(!root_app.directories[0].deployable);

    // 3. Single deployable subdir suggests that subdir
    let base = std::env::temp_dir().join(format!("shipyard-inspect-{}", Uuid::new_v4()));
    std::fs::create_dir_all(base.join("service")).unwrap();
    std::fs::write(base.join("README.md"), "# mono\n").unwrap();
    std::fs::write(base.join("service/Dockerfile"), "FROM alpine:3.20\n").unwrap();
    std::fs::write(base.join("service/yarn.lock"), "# yarn\n").unwrap();
    let local = inspect_local_dir(&base).unwrap();
    assert!(!local.root_deployable && local.needs_root_dir_selection);
    assert_eq!(local.suggested_root_dir.as_deref(), Some("service"));
    assert!(local.directories[0].has_dockerfile);
    assert_eq!(local.directories[0].lockfiles, vec!["yarn.lock"]);
    let _ = std::fs::remove_dir_all(&base);

    // 4. Deeply nested monorepo discovers nested manifests while skipping node_modules and hidden dirs
    let nested = inspect_repo_paths(
        "https://github.com/acme/deep-monorepo",
        "main",
        &[
            "README.md".into(),
            "apps/backend/api/Dockerfile".into(),
            "apps/frontend/web/package.json".into(),
            "apps/frontend/web/node_modules/pkg/package.json".into(),
            "services/ml/worker/requirements.txt".into(),
            ".github/workflows/ci.yml".into(),
            "docs/architecture/overview.md".into(),
        ],
    );
    assert!(
        !nested.root_deployable
            && nested.needs_root_dir_selection
            && nested.suggested_root_dir.is_none()
    );
    let deployable: Vec<(&str, Option<&str>)> = nested
        .directories
        .iter()
        .filter(|d| d.deployable)
        .map(|d| (d.path.as_str(), d.runtime.as_deref()))
        .collect();
    assert_eq!(
        deployable,
        vec![
            ("apps/backend/api", Some("dockerfile")),
            ("apps/frontend/web", Some("node")),
            ("services/ml/worker", Some("python")),
        ]
    );
    assert!(
        nested
            .directories
            .iter()
            .all(|d| !d.path.contains("node_modules") && d.path != "apps" && d.path != "services")
    );
    assert_eq!(nested.directories.last().unwrap().path, "docs");
    assert!(!nested.directories.last().unwrap().deployable);

    // 5. Local directory inspection recurses deeply and ignores node_modules
    let deep_base = std::env::temp_dir().join(format!("shipyard-deep-inspect-{}", Uuid::new_v4()));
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

    let err = detect_from_dir_with_root(&base, None)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("Unsupported repository")
            && err.contains("backend (python)")
            && err.contains("frontend (node)")
    );
    assert!(
        detect_from_dir_with_root(&base, Some("worker"))
            .unwrap_err()
            .to_string()
            .contains("does not exist")
    );
    assert!(matches!(
        detect_from_dir_with_root(&base, Some("backend")).unwrap(),
        DetectedRuntime::Python(cfg) if cfg.start_command == "gunicorn -k eventlet -w 1 app:app --bind 0.0.0.0:3000"
    ));
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn test_live_build_logs_cache_offset_and_cold_archive_transition() {
    #[derive(Clone)]
    struct MockCwState {
        calls: Arc<AtomicUsize>,
        mode: Arc<Mutex<&'static str>>,
    }

    async fn mock_cw(State(st): State<MockCwState>, _: String) -> (StatusCode, Json<Value>) {
        st.calls.fetch_add(1, Ordering::SeqCst);
        match *st.mode.lock().await {
            "not_found" => (
                StatusCode::BAD_REQUEST,
                Json(
                    json!({ "__type": "ResourceNotFoundException", "message": "Stream does not exist." }),
                ),
            ),
            "throttled" => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "__type": "ThrottlingException", "message": "Rate exceeded" })),
            ),
            _ => (
                StatusCode::OK,
                Json(json!({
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
        mode: Arc::new(Mutex::new("ok")),
    };
    let (cw_url, _cw) = spawn_router(
        Router::new()
            .route("/", post(mock_cw))
            .with_state(cw_state.clone()),
    )
    .await;

    let store = Arc::new(MemoryProjectStore::new());
    let state = AppState::with_store(store.clone()).with_cloudwatch_logs(
        "/ecs/shipyard-apps",
        Some(format!("{cw_url}/")),
        Some(AwsCredentials::new(
            "us-east-1",
            "AKIA_TEST",
            "SECRET_TEST",
            None,
        )),
    );
    let app = create_app(state);

    let project_id = Uuid::new_v4();
    let mut b1 = make_build(project_id, "live-sha");
    b1.status = BuildStatus::Building;
    b1.started_at = Some(chrono::Utc::now());
    let build_id = b1.id;
    store.create_build(b1).await.unwrap();
    store
        .set_build_log_stream(
            build_id,
            "/aws/codebuild/shipyard".into(),
            "stream-1".into(),
        )
        .await
        .unwrap();

    // 1. First live poll hits CloudWatch
    let body = response_json(http_get(&app, &format!("/builds/{build_id}/logs")).await).await;
    assert_eq!(body["is_live"], true);
    assert_eq!(body["next_offset"], 2);
    assert_eq!(body["content"], "step 1: clone\nstep 2: docker build");
    assert_eq!(cw_state.calls.load(Ordering::SeqCst), 1);

    // 2. Immediate second poll with ?offset=1 hits 3s RAM cache
    let body =
        response_json(http_get(&app, &format!("/builds/{build_id}/logs?offset=1")).await).await;
    assert_eq!(body["is_live"], true);
    assert_eq!(body["next_offset"], 2);
    assert_eq!(body["content"], "step 2: docker build");
    assert_eq!(cw_state.calls.load(Ordering::SeqCst), 1);

    // 3. Finished build serves archived Postgres snapshot (no CloudWatch call)
    store
        .save_build_logs(
            build_id,
            &[
                "[shipyard] Detected Node.js".into(),
                "step 1: clone".into(),
                "step 2: docker build".into(),
                "[shipyard] Published ECR image".into(),
            ],
        )
        .await
        .unwrap();
    store
        .update_build_status(
            build_id,
            BuildStatus::Succeeded,
            Some("sha256:abc".into()),
            None,
        )
        .await
        .unwrap();
    let body = response_json(http_get(&app, &format!("/builds/{build_id}/logs")).await).await;
    assert_eq!(body["is_live"], false);
    assert_eq!(body["next_offset"], 4);
    assert!(
        body["content"]
            .as_str()
            .unwrap()
            .contains("Published ECR image")
    );
    assert_eq!(cw_state.calls.load(Ordering::SeqCst), 1);

    // 4. ResourceNotFoundException & ThrottlingException degrade softly on active builds
    for (idx, mode) in ["not_found", "throttled"].iter().enumerate() {
        let mut b = make_build(project_id, &format!("live-sha-{idx}"));
        b.status = BuildStatus::Building;
        b.started_at = Some(chrono::Utc::now());
        let bid = b.id;
        store.create_build(b).await.unwrap();
        store
            .set_build_log_stream(
                bid,
                "/aws/codebuild/shipyard".into(),
                format!("stream-{idx}"),
            )
            .await
            .unwrap();
        *cw_state.mode.lock().await = mode;

        let res = http_get(&app, &format!("/builds/{bid}/logs")).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = response_json(res).await;
        assert_eq!(body["is_live"], true);
        assert_eq!(body["content"], "");
        assert_eq!(body["next_offset"], 0);
    }
}

#[test]
fn test_static_site_detection_whitelist_and_dockerfile() {
    let base = std::env::temp_dir().join(format!("shipyard-static-test-{}", Uuid::new_v4()));
    let write_pkg = |name: &str, pkg: &str| {
        let dir = base.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("package.json"), pkg).unwrap();
        dir
    };

    // Static frameworks -> StaticSite
    let vite_dir = write_pkg(
        "vite-app",
        r#"{"scripts":{"dev":"vite","build":"tsc -b && vite build"},"devDependencies":{"vite":"^6.0.0"}}"#,
    );
    let vite_rt = detect_from_dir(&vite_dir).unwrap();
    assert!(
        matches!(&vite_rt, DetectedRuntime::StaticSite { output_dir, .. } if output_dir == "dist")
    );

    for (name, pkg, expected_out) in [
        (
            "cra-app",
            r#"{"scripts":{"start":"react-scripts start","build":"react-scripts build"},"dependencies":{"react-scripts":"5.0.1"}}"#,
            "build",
        ),
        (
            "astro-static",
            r#"{"scripts":{"build":"astro build","start":"astro dev"},"dependencies":{"astro":"^5.0.0"}}"#,
            "dist",
        ),
    ] {
        let dir = write_pkg(name, pkg);
        assert!(
            matches!(detect_from_dir(&dir).unwrap(), DetectedRuntime::StaticSite { output_dir, .. } if output_dir == expected_out)
        );
    }

    // SSR / server frameworks stay Node
    for (name, pkg) in [
        (
            "astro-ssr",
            r#"{"scripts":{"build":"astro build"},"dependencies":{"astro":"^5.0.0","@astrojs/node":"^9.0.0"},"devDependencies":{"vite":"^6.0.0"}}"#,
        ),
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
        unreachable!()
    };
    let df = DockerfileGenerator::generate_static_for_root(
        &node,
        &output_dir,
        Some("apps/web"),
        &["VITE_API_BASE_URL".into()],
    );
    for snippet in [
        "FROM node:22-alpine AS deps",
        "FROM node:22-alpine AS builder",
        "ARG VITE_API_BASE_URL",
        "FROM nginxinc/nginx-unprivileged:1.27-alpine AS runner",
        "listen 3000;",
        "try_files $uri $uri/ /index.html;",
        "COPY --from=builder --chown=nginx:nginx /app/apps/web/dist /usr/share/nginx/html",
        "HEALTHCHECK",
    ] {
        assert!(df.contains(snippet), "missing '{snippet}'");
    }

    let _ = std::fs::remove_dir_all(&base);
}
