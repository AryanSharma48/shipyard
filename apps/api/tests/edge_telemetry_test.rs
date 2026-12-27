use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
};
use chrono::Utc;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use shipyard_api::auth::{AuthUser, OAuthConfig, sign_jwt};
use shipyard_api::models::{DEFAULT_MONTHLY_FARGATE_SECONDS_LIMIT, Project, ProjectMode};
use shipyard_api::routes::telemetry::INTERNAL_SECRET_HEADER;
use shipyard_api::{AppState, create_app};
use tower::ServiceExt;
use uuid::Uuid;

fn make_project(name: &str, repo_url: &str, owner_github_id: i64, mode: ProjectMode) -> Project {
    let now = Utc::now();
    Project {
        id: Uuid::new_v4(),
        name: name.to_string(),
        repo_url: repo_url.to_string(),
        default_branch: "main".to_string(),
        root_dir: None,
        project_mode: mode,
        frontend_repo_url: None,
        frontend_root_dir: None,
        frontend_build_output: None,
        backend_root_dir: None,
        strip_api_prefix: false,
        edge_cache_enabled: true,
        subdomain: None,
        owner_github_id: Some(owner_github_id),
        owner_username: None,
        github_installation_id: None,
        created_at: now,
        updated_at: now,
    }
}

fn make_jwt_state(secret: &str, admin_user: Option<&str>) -> AppState {
    let oauth = OAuthConfig {
        jwt_secret: Some(secret.to_string()),
        allowed_github_username: admin_user.map(str::to_string),
        ..OAuthConfig::default()
    };
    AppState::in_memory()
        .with_oauth_config(oauth)
        .with_edge_internal_secret(Some("edge-secret-123".to_string()))
}

async fn read_json(resp: axum::response::Response) -> Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn internal_telemetry_requires_valid_secret() {
    let app_unconfigured = create_app(AppState::in_memory());
    let req = Request::builder()
        .method(Method::POST)
        .uri("/internal/edge/telemetry")
        .header("content-type", "application/json")
        .header(INTERNAL_SECRET_HEADER, "any")
        .body(Body::from(json!({ "events": [] }).to_string()))
        .unwrap();
    let resp = app_unconfigured.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let state = AppState::in_memory().with_edge_internal_secret(Some("top-secret".to_string()));
    let app = create_app(state);
    let bad_req = Request::builder()
        .method(Method::POST)
        .uri("/internal/edge/telemetry")
        .header("content-type", "application/json")
        .header(INTERNAL_SECRET_HEADER, "wrong-secret")
        .body(Body::from("{not-valid-json"))
        .unwrap();
    let resp = app.oneshot(bad_req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn edge_telemetry_ingests_aggregates_and_checks_ownership() {
    let jwt_secret = "test-jwt-secret";
    let state = make_jwt_state(jwt_secret, None);

    let owner = AuthUser {
        github_id: 101,
        username: "alice".to_string(),
        avatar_url: None,
        email: None,
    };
    let other = AuthUser {
        github_id: 202,
        username: "bob".to_string(),
        avatar_url: None,
        email: None,
    };

    let project = make_project(
        "edge-app",
        "https://github.com/alice/edge-app",
        owner.github_id,
        ProjectMode::Fullstack,
    );
    let project = state.store.create_project(project).await.unwrap();

    let app = create_app(state);
    let now = Utc::now().to_rfc3339();
    let unknown_id = Uuid::new_v4();

    // First batch: 1 known project + 1 unknown project (ignored cleanly)
    let batch1 = json!({
        "events": [
            {
                "project_id": project.id,
                "timestamp": now,
                "request_count": 3,
                "cache_hit_count": 1,
                "status_2xx": 2,
                "status_4xx": 1,
                "status_5xx": 0,
                "latency_sum_ms": 150,
                "latency_max_ms": 80
            },
            {
                "project_id": unknown_id,
                "timestamp": now,
                "request_count": 5,
                "status_2xx": 5
            }
        ]
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/internal/edge/telemetry")
                .header("content-type", "application/json")
                .header(INTERNAL_SECRET_HEADER, "edge-secret-123")
                .body(Body::from(batch1.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = read_json(resp).await;
    assert_eq!(body["accepted"], 1);

    // Second batch in same hour accumulates counters and keeps max latency
    let batch2 = json!({
        "events": [
            {
                "project_id": project.id,
                "timestamp": now,
                "request_count": 2,
                "cache_hit_count": 1,
                "status_2xx": 1,
                "status_4xx": 0,
                "status_5xx": 1,
                "latency_sum_ms": 350,
                "latency_max_ms": 240
            }
        ]
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/internal/edge/telemetry")
                .header("content-type", "application/json")
                .header(INTERNAL_SECRET_HEADER, "edge-secret-123")
                .body(Body::from(batch2.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Owner can read telemetry summary
    let owner_token = sign_jwt(&owner, jwt_secret, 3600).unwrap();
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/projects/{}/telemetry?hours=24", project.id))
                .header("authorization", format!("Bearer {owner_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let telemetry = read_json(resp).await;
    assert_eq!(telemetry["summary"]["request_count"], 5);
    assert_eq!(telemetry["summary"]["cache_hit_count"], 2);
    assert_eq!(telemetry["summary"]["status_2xx"], 3);
    assert_eq!(telemetry["summary"]["status_4xx"], 1);
    assert_eq!(telemetry["summary"]["status_5xx"], 1);
    assert_eq!(telemetry["summary"]["max_latency_ms"], 240);
    assert_eq!(telemetry["summary"]["avg_latency_ms"], 100.0);
    assert_eq!(telemetry["summary"]["error_rate"], 40.0);
    assert_eq!(telemetry["buckets"].as_array().unwrap().len(), 1);

    // Non-owner gets 404
    let other_token = sign_jwt(&other, jwt_secret, 3600).unwrap();
    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/projects/{}/telemetry", project.id))
                .header("authorization", format!("Bearer {other_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn usage_endpoint_tracks_compute_limits_and_admin_exemption() {
    let jwt_secret = "test-jwt-secret";
    let state = make_jwt_state(jwt_secret, Some("admin-user"));

    let normal_user = AuthUser {
        github_id: 501,
        username: "regular-dev".to_string(),
        avatar_url: None,
        email: None,
    };
    let admin_user = AuthUser {
        github_id: 1,
        username: "admin-user".to_string(),
        avatar_url: None,
        email: None,
    };

    let project = make_project(
        "api-app",
        "https://github.com/dev/api-app",
        normal_user.github_id,
        ProjectMode::Backend,
    );
    let project = state.store.create_project(project).await.unwrap();

    // Start then stop, then start again so 1 active task & 2 wakes exist.
    state
        .store
        .record_compute_start(
            Some(normal_user.github_id),
            project.id,
            "production",
            None,
            "deploy",
        )
        .await
        .unwrap();
    let closed = state
        .store
        .record_compute_stop(project.id, "production", "idle_sleep")
        .await
        .unwrap();
    assert_eq!(closed, 1);

    state
        .store
        .record_compute_start(
            Some(normal_user.github_id),
            project.id,
            "production",
            None,
            "wake",
        )
        .await
        .unwrap();

    let app = create_app(state.clone());

    // Normal user gets default 50h cap (180,000s)
    let user_token = sign_jwt(&normal_user, jwt_secret, 3600).unwrap();
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/usage")
                .header("authorization", format!("Bearer {user_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = read_json(resp).await;
    assert_eq!(
        body["monthly_fargate_seconds_limit"],
        DEFAULT_MONTHLY_FARGATE_SECONDS_LIMIT
    );
    assert_eq!(body["wake_count"], 2);
    assert_eq!(body["active_tasks"], 1);
    assert_eq!(body["is_admin"], false);

    // Custom per-user limit overrides the default
    state
        .store
        .set_user_limit(normal_user.github_id, Some(3600))
        .await
        .unwrap();
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/usage")
                .header("authorization", format!("Bearer {user_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = read_json(resp).await;
    assert_eq!(body["monthly_fargate_seconds_limit"], 3600);

    // Admin is uncapped by default
    let admin_token = sign_jwt(&admin_user, jwt_secret, 3600).unwrap();
    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/usage")
                .header("authorization", format!("Bearer {admin_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = read_json(resp).await;
    assert!(body["monthly_fargate_seconds_limit"].is_null());
    assert_eq!(body["is_admin"], true);
}
use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
};
use chrono::Utc;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use shipyard_api::auth::{AuthUser, OAuthConfig, sign_jwt};
use shipyard_api::models::{DEFAULT_MONTHLY_FARGATE_SECONDS_LIMIT, Project, ProjectMode};
use shipyard_api::routes::telemetry::INTERNAL_SECRET_HEADER;
use shipyard_api::{AppState, create_app};
use tower::ServiceExt;
use uuid::Uuid;

fn make_project(name: &str, repo_url: &str, owner_github_id: i64, mode: ProjectMode) -> Project {
    let now = Utc::now();
    Project {
        id: Uuid::new_v4(),
        name: name.to_string(),
        repo_url: repo_url.to_string(),
        default_branch: "main".to_string(),
        root_dir: None,
        project_mode: mode,
        frontend_repo_url: None,
        frontend_root_dir: None,
        frontend_build_output: None,
        backend_root_dir: None,
        strip_api_prefix: false,
        edge_cache_enabled: true,
        subdomain: None,
        owner_github_id: Some(owner_github_id),
        owner_username: None,
        github_installation_id: None,
        created_at: now,
        updated_at: now,
    }
}

fn make_jwt_state(secret: &str, admin_user: Option<&str>) -> AppState {
    let oauth = OAuthConfig {
        jwt_secret: Some(secret.to_string()),
        allowed_github_username: admin_user.map(str::to_string),
        ..OAuthConfig::default()
    };
    AppState::in_memory()
        .with_oauth_config(oauth)
        .with_edge_internal_secret(Some("edge-secret-123".to_string()))
}

async fn read_json(resp: axum::response::Response) -> Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn internal_telemetry_requires_valid_secret() {
    let app_unconfigured = create_app(AppState::in_memory());
    let req = Request::builder()
        .method(Method::POST)
        .uri("/internal/edge/telemetry")
        .header("content-type", "application/json")
        .header(INTERNAL_SECRET_HEADER, "any")
        .body(Body::from(json!({ "events": [] }).to_string()))
        .unwrap();
    let resp = app_unconfigured.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let state = AppState::in_memory().with_edge_internal_secret(Some("top-secret".to_string()));
    let app = create_app(state);
    let bad_req = Request::builder()
        .method(Method::POST)
        .uri("/internal/edge/telemetry")
        .header("content-type", "application/json")
        .header(INTERNAL_SECRET_HEADER, "wrong-secret")
        .body(Body::from(json!({ "events": [] }).to_string()))
        .unwrap();
    let resp = app.oneshot(bad_req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn edge_telemetry_ingests_aggregates_and_checks_ownership() {
    let jwt_secret = "test-jwt-secret";
    let state = make_jwt_state(jwt_secret, None);

    let owner = AuthUser {
        github_id: 101,
        username: "alice".to_string(),
        avatar_url: None,
        email: None,
    };
    let other = AuthUser {
        github_id: 202,
        username: "bob".to_string(),
        avatar_url: None,
        email: None,
    };

    let project = make_project(
        "edge-app",
        "https://github.com/alice/edge-app",
        owner.github_id,
        ProjectMode::Fullstack,
    );
    let project = state.store.create_project(project).await.unwrap();

    let app = create_app(state);
    let now = Utc::now().to_rfc3339();
    let unknown_id = Uuid::new_v4();

    // First batch: 1 known project + 1 unknown project (ignored cleanly)
    let batch1 = json!({
        "events": [
            {
                "project_id": project.id,
                "timestamp": now,
                "request_count": 3,
                "cache_hit_count": 1,
                "status_2xx": 2,
                "status_4xx": 1,
                "status_5xx": 0,
                "latency_sum_ms": 150,
                "latency_max_ms": 80
            },
            {
                "project_id": unknown_id,
                "timestamp": now,
                "request_count": 5,
                "status_2xx": 5
            }
        ]
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/internal/edge/telemetry")
                .header("content-type", "application/json")
                .header(INTERNAL_SECRET_HEADER, "edge-secret-123")
                .body(Body::from(batch1.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = read_json(resp).await;
    assert_eq!(body["accepted"], 1);

    // Second batch in same hour accumulates counters and keeps max latency
    let batch2 = json!({
        "events": [
            {
                "project_id": project.id,
                "timestamp": now,
                "request_count": 2,
                "cache_hit_count": 1,
                "status_2xx": 1,
                "status_4xx": 0,
                "status_5xx": 1,
                "latency_sum_ms": 350,
                "latency_max_ms": 240
            }
        ]
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/internal/edge/telemetry")
                .header("content-type", "application/json")
                .header(INTERNAL_SECRET_HEADER, "edge-secret-123")
                .body(Body::from(batch2.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Owner can read telemetry summary
    let owner_token = sign_jwt(&owner, jwt_secret, 3600).unwrap();
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/projects/{}/telemetry?hours=24", project.id))
                .header("authorization", format!("Bearer {owner_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let telemetry = read_json(resp).await;
    assert_eq!(telemetry["summary"]["request_count"], 5);
    assert_eq!(telemetry["summary"]["cache_hit_count"], 2);
    assert_eq!(telemetry["summary"]["status_2xx"], 3);
    assert_eq!(telemetry["summary"]["status_4xx"], 1);
    assert_eq!(telemetry["summary"]["status_5xx"], 1);
    assert_eq!(telemetry["summary"]["max_latency_ms"], 240);
    assert_eq!(telemetry["summary"]["avg_latency_ms"], 100.0);
    assert_eq!(telemetry["summary"]["error_rate"], 40.0);
    assert_eq!(telemetry["buckets"].as_array().unwrap().len(), 1);

    // Non-owner gets 404
    let other_token = sign_jwt(&other, jwt_secret, 3600).unwrap();
    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/projects/{}/telemetry", project.id))
                .header("authorization", format!("Bearer {other_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn usage_endpoint_tracks_compute_limits_and_admin_exemption() {
    let jwt_secret = "test-jwt-secret";
    let state = make_jwt_state(jwt_secret, Some("admin-user"));

    let normal_user = AuthUser {
        github_id: 501,
        username: "regular-dev".to_string(),
        avatar_url: None,
        email: None,
    };
    let admin_user = AuthUser {
        github_id: 1,
        username: "admin-user".to_string(),
        avatar_url: None,
        email: None,
    };

    let project = make_project(
        "api-app",
        "https://github.com/dev/api-app",
        normal_user.github_id,
        ProjectMode::Backend,
    );
    let project = state.store.create_project(project).await.unwrap();

    // Start then stop, then start again so 1 active task & 2 wakes exist.
    state
        .store
        .record_compute_start(
            Some(normal_user.github_id),
            project.id,
            "production",
            None,
            "deploy",
        )
        .await
        .unwrap();
    let closed = state
        .store
        .record_compute_stop(project.id, "production", "idle_sleep")
        .await
        .unwrap();
    assert_eq!(closed, 1);

    state
        .store
        .record_compute_start(
            Some(normal_user.github_id),
            project.id,
            "production",
            None,
            "wake",
        )
        .await
        .unwrap();

    let app = create_app(state.clone());

    // Normal user gets default 50h cap (180,000s)
    let user_token = sign_jwt(&normal_user, jwt_secret, 3600).unwrap();
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/usage")
                .header("authorization", format!("Bearer {user_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = read_json(resp).await;
    assert_eq!(
        body["monthly_fargate_seconds_limit"],
        DEFAULT_MONTHLY_FARGATE_SECONDS_LIMIT
    );
    assert_eq!(body["wake_count"], 2);
    assert_eq!(body["active_tasks"], 1);
    assert_eq!(body["is_admin"], false);

    // Custom per-user limit overrides the default
    state
        .store
        .set_user_limit(normal_user.github_id, Some(3600))
        .await
        .unwrap();
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/usage")
                .header("authorization", format!("Bearer {user_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = read_json(resp).await;
    assert_eq!(body["monthly_fargate_seconds_limit"], 3600);

    // Admin is uncapped by default
    let admin_token = sign_jwt(&admin_user, jwt_secret, 3600).unwrap();
    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/usage")
                .header("authorization", format!("Bearer {admin_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = read_json(resp).await;
    assert!(body["monthly_fargate_seconds_limit"].is_null());
    assert_eq!(body["is_admin"], true);
}
