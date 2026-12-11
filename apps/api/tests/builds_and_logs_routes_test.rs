use axum::{
    Json, Router,
    body::{Body, Bytes},
    http::{Request, StatusCode},
    routing::{get, post},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use shipyard_api::{
    AppState, aws::AwsCredentials, create_app, models::Project, queue::MemoryJobQueue,
};
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceExt;

async fn create_test_project(app: &Router) -> Project {
    let req = Request::builder()
        .method("POST")
        .uri("/projects")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "orders-api",
                "repo_url": "https://github.com/acme/orders-api",
                "default_branch": "main",
                "root_dir": "apps/orders"
            })
            .to_string(),
        ))
        .unwrap();

    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn trigger_project_build_resolves_commit_from_github_and_enqueues_job() {
    // Spin up a mock GitHub API server
    let mock_gh = Router::new().route(
        "/repos/acme/orders-api/commits/main",
        get(|| async { Json(json!({ "sha": "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2" })) }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, mock_gh).await.unwrap();
    });

    let queue = Arc::new(MemoryJobQueue::new());
    let state = AppState::in_memory_with_queue(queue.clone())
        .with_github_config(format!("http://{addr}"), None);
    let app = create_app(state);

    let project = create_test_project(&app).await;

    let req = Request::builder()
        .method("POST")
        .uri(format!("/projects/{}/builds", project.id))
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap();

    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let build: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(build["project_id"], project.id.to_string());
    assert_eq!(build["branch"], "main");
    assert_eq!(
        build["commit_sha"],
        "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2"
    );
    assert_eq!(build["status"], "queued");

    // Verify a BuildJob was enqueued with the project's root_dir
    let job = shipyard_api::queue::JobQueue::dequeue(queue.as_ref())
        .await
        .unwrap()
        .expect("expected queued BuildJob");
    assert_eq!(job.project_id, project.id);
    assert_eq!(job.commit_sha, "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2");
    assert_eq!(job.root_dir.as_deref(), Some("apps/orders"));
}

#[tokio::test]
async fn trigger_project_build_accepts_explicit_commit_sha() {
    let queue = Arc::new(MemoryJobQueue::new());
    let state = AppState::in_memory_with_queue(queue.clone());
    let app = create_app(state);

    let project = create_test_project(&app).await;

    let req = Request::builder()
        .method("POST")
        .uri(format!("/projects/{}/builds", project.id))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "branch": "release/v2",
                "commit_sha": "deadbeef1234"
            })
            .to_string(),
        ))
        .unwrap();

    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let build: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(build["branch"], "release/v2");
    assert_eq!(build["commit_sha"], "deadbeef1234");
}

#[tokio::test]
async fn list_builds_respects_limit() {
    let app = create_app(AppState::in_memory());
    let project = create_test_project(&app).await;

    for sha in ["1111111111", "2222222222", "3333333333"] {
        let req = Request::builder()
            .method("POST")
            .uri(format!("/projects/{}/builds", project.id))
            .header("content-type", "application/json")
            .body(Body::from(json!({ "commit_sha": sha }).to_string()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::ACCEPTED);
    }

    let limited = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/projects/{}/builds?limit=2", project.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(limited.status(), StatusCode::OK);
    let body = limited.into_body().collect().await.unwrap().to_bytes();
    let builds: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(builds.as_array().unwrap().len(), 2);

    let all = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/projects/{}/builds", project.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = all.into_body().collect().await.unwrap().to_bytes();
    let builds: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(builds.as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn project_logs_returns_unconfigured_gracefully_without_aws_creds() {
    let state = AppState::in_memory().with_cloudwatch_logs(
        "/ecs/shipyard-apps",
        None,
        Some(AwsCredentials::new("ap-southeast-2", "", "", None)),
    );
    let app = create_app(state);
    let project = create_test_project(&app).await;

    let req = Request::builder()
        .method("GET")
        .uri(format!("/projects/{}/logs", project.id))
        .body(Body::empty())
        .unwrap();

    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let logs: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(logs["configured"], false);
    assert_eq!(logs["log_group"], "/ecs/shipyard-apps");
    assert_eq!(logs["events"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn project_logs_fetches_events_from_cloudwatch_filter_log_events() {
    let mock_cw = Router::new().route(
        "/",
        post(|body: Bytes| async move {
            let payload: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(payload["logGroupName"], "/ecs/shipyard-apps");
            assert!(
                payload["logStreamNamePrefix"]
                    .as_str()
                    .unwrap()
                    .starts_with("shipyard-")
            );
            Json(json!({
                "events": [
                    {
                        "timestamp": 1730000001000i64,
                        "message": "Server listening on 0.0.0.0:3000\n",
                        "logStreamName": "shipyard-orders/app/abc123",
                        "eventId": "ev-1"
                    },
                    {
                        "timestamp": 1730000002500i64,
                        "message": "GET /health 200 OK 1.2ms",
                        "logStreamName": "shipyard-orders/app/abc123",
                        "eventId": "ev-2"
                    }
                ],
                "nextToken": "tok-next"
            }))
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, mock_cw).await.unwrap();
    });

    let state = AppState::in_memory().with_cloudwatch_logs(
        "/ecs/shipyard-apps",
        Some(format!("http://{addr}/")),
        Some(AwsCredentials::new(
            "ap-southeast-2",
            "AKIAIOSFODNN7EXAMPLE",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            None,
        )),
    );
    let app = create_app(state);
    let project = create_test_project(&app).await;

    let req = Request::builder()
        .method("GET")
        .uri(format!(
            "/projects/{}/logs?environment=production&limit=50",
            project.id
        ))
        .body(Body::empty())
        .unwrap();

    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let logs: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(logs["configured"], true);
    assert_eq!(logs["next_token"], "tok-next");
    let events = logs["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["message"], "Server listening on 0.0.0.0:3000");
    assert_eq!(events[1]["message"], "GET /health 200 OK 1.2ms");
}
