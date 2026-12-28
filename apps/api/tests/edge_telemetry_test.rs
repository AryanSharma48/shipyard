use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
};
use chrono::Utc;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use shipyard_api::adapter::RuntimeAdapter;
use shipyard_api::auth::{AuthUser, OAuthConfig, sign_jwt};
use shipyard_api::error::ApiError;
use shipyard_api::models::{
    DEFAULT_MONTHLY_FARGATE_SECONDS_LIMIT, Deployment, Project, ProjectMode,
};
use shipyard_api::routes::telemetry::INTERNAL_SECRET_HEADER;
use shipyard_api::store::BoxFuture;
use shipyard_api::{AppState, create_app};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
        eval_gate_enabled: true,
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

#[derive(Clone)]
struct WakeTrackingAdapter {
    awake: Arc<AtomicBool>,
    wake_calls: Arc<AtomicUsize>,
}

impl WakeTrackingAdapter {
    fn sleeping() -> Self {
        Self {
            awake: Arc::new(AtomicBool::new(false)),
            wake_calls: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl RuntimeAdapter for WakeTrackingAdapter {
    fn deploy(&self, _deployment: &Deployment) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
        Box::pin(async { Ok(None) })
    }

    fn check_health(&self, _deployment: &Deployment) -> BoxFuture<'_, Result<bool, ApiError>> {
        Box::pin(async { Ok(true) })
    }

    fn is_awake(&self, _project_id: Uuid, _environment: &str) -> BoxFuture<'_, bool> {
        let awake = self.awake.load(Ordering::SeqCst);
        Box::pin(async move { awake })
    }

    fn resolve_upstream(
        &self,
        _project_id: Uuid,
        _environment: &str,
    ) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
        self.wake_calls.fetch_add(1, Ordering::SeqCst);
        self.awake.store(true, Ordering::SeqCst);
        Box::pin(async { Ok(Some("http://127.0.0.1:9999".to_string())) })
    }
}

#[tokio::test]
async fn edge_wake_and_proxy_enforce_compute_caps_and_no_wake_guard() {
    let adapter = WakeTrackingAdapter::sleeping();
    let state = make_jwt_state("test-jwt-secret", Some("admin-user"))
        .with_adapter(Arc::new(adapter.clone()));

    let mut static_proj = make_project(
        "docs-site",
        "https://github.com/dev/docs-site",
        701,
        ProjectMode::Static,
    );
    static_proj.owner_username = Some("capped-dev".to_string());
    let static_proj = state.store.create_project(static_proj).await.unwrap();

    let mut backend_proj = make_project(
        "capped-api",
        "https://github.com/dev/capped-api",
        701,
        ProjectMode::Backend,
    );
    backend_proj.owner_username = Some("capped-dev".to_string());
    let backend_proj = state.store.create_project(backend_proj).await.unwrap();

    // Set user's cap to 0 seconds so any wake is over cap.
    state.store.set_user_limit(701, Some(0)).await.unwrap();

    let app = create_app(state.clone());

    // 1. Missing internal secret -> 401
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/internal/edge/wake/{}", backend_proj.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 2. Static project -> skipped (200) and never wakes Fargate
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/internal/edge/wake/{}", static_proj.id))
                .header(INTERNAL_SECRET_HEADER, "edge-secret-123")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = read_json(resp).await;
    assert_eq!(body["status"], "skipped");
    assert_eq!(adapter.wake_calls.load(Ordering::SeqCst), 0);

    // 3. Capped backend project -> 429 on wake endpoint
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/internal/edge/wake/{}", backend_proj.id))
                .header(INTERNAL_SECRET_HEADER, "edge-secret-123")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(adapter.wake_calls.load(Ordering::SeqCst), 0);

    // 4. Proxy /apps/{slug}/health on sleeping app -> 503 without waking
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/apps/capped-api/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(adapter.wake_calls.load(Ordering::SeqCst), 0);

    // 5. Proxy /apps/{slug}/hello on capped user -> 429 without waking
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/apps/capped-api/hello")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(adapter.wake_calls.load(Ordering::SeqCst), 0);

    // 6. Raise user cap -> internal wake succeeds (200) and calls resolve_upstream once
    state.store.set_user_limit(701, Some(3600)).await.unwrap();
    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/internal/edge/wake/{}", backend_proj.id))
                .header(INTERNAL_SECRET_HEADER, "edge-secret-123")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(adapter.wake_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn usage_and_admin_endpoints_aggregate_per_user_telemetry() {
    use shipyard_api::models::{AccessRequestStatus, EdgeTelemetryRollup, truncate_to_hour};

    let jwt_secret = "test-jwt-secret";
    let state = make_jwt_state(jwt_secret, Some("admin-user"));

    let alice = AuthUser {
        github_id: 801,
        username: "alice".to_string(),
        avatar_url: None,
        email: None,
    };
    let bob = AuthUser {
        github_id: 802,
        username: "bob".to_string(),
        avatar_url: None,
        email: None,
    };
    let admin = AuthUser {
        github_id: 1,
        username: "admin-user".to_string(),
        avatar_url: None,
        email: None,
    };

    // Approve Alice, leave Bob pending.
    state
        .store
        .upsert_access_request(&alice, None)
        .await
        .unwrap();
    state
        .store
        .update_access_request_status(alice.github_id, AccessRequestStatus::Approved)
        .await
        .unwrap();
    state.store.upsert_access_request(&bob, None).await.unwrap();

    let alice_p1 = state
        .store
        .create_project(make_project(
            "alice-web",
            "https://github.com/alice/web",
            alice.github_id,
            ProjectMode::Fullstack,
        ))
        .await
        .unwrap();
    let alice_p2 = state
        .store
        .create_project(make_project(
            "alice-api",
            "https://github.com/alice/api",
            alice.github_id,
            ProjectMode::Backend,
        ))
        .await
        .unwrap();
    let bob_p1 = state
        .store
        .create_project(make_project(
            "bob-site",
            "https://github.com/bob/site",
            bob.github_id,
            ProjectMode::Static,
        ))
        .await
        .unwrap();

    let bucket_hour = truncate_to_hour(Utc::now());
    state
        .store
        .upsert_edge_telemetry(&[
            EdgeTelemetryRollup {
                project_id: alice_p1.id,
                bucket_hour,
                request_count: 10,
                cache_hit_count: 6,
                status_2xx: 9,
                status_4xx: 1,
                status_5xx: 0,
                latency_sum_ms: 500,
                latency_max_ms: 90,
            },
            EdgeTelemetryRollup {
                project_id: alice_p2.id,
                bucket_hour,
                request_count: 10,
                cache_hit_count: 2,
                status_2xx: 8,
                status_4xx: 1,
                status_5xx: 1,
                latency_sum_ms: 1500,
                latency_max_ms: 300,
            },
            EdgeTelemetryRollup {
                project_id: bob_p1.id,
                bucket_hour,
                request_count: 99,
                cache_hit_count: 99,
                status_2xx: 99,
                status_4xx: 0,
                status_5xx: 0,
                latency_sum_ms: 990,
                latency_max_ms: 20,
            },
        ])
        .await
        .unwrap();

    state
        .store
        .record_compute_start(
            Some(alice.github_id),
            alice_p2.id,
            "production",
            None,
            "deploy",
        )
        .await
        .unwrap();

    let app = create_app(state);

    // 1. Alice's GET /usage aggregates only Alice's 2 projects (20 reqs, not Bob's 99).
    let alice_token = sign_jwt(&alice, jwt_secret, 3600).unwrap();
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/usage")
                .header("authorization", format!("Bearer {alice_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let usage = read_json(resp).await;
    assert_eq!(usage["edge_24h"]["request_count"], 20);
    assert_eq!(usage["edge_24h"]["cache_hit_count"], 8);
    assert_eq!(usage["edge_24h"]["avg_latency_ms"], 100.0);
    assert_eq!(usage["edge_24h"]["max_latency_ms"], 300);
    assert_eq!(usage["wake_count"], 1);
    assert_eq!(usage["active_tasks"], 1);

    // 2. Non-admin cannot read /admin/access-requests.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/admin/access-requests")
                .header("authorization", format!("Bearer {alice_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // 3. Admin gets per-user telemetry for approved Alice and none for pending Bob.
    let admin_token = sign_jwt(&admin, jwt_secret, 3600).unwrap();
    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/admin/access-requests")
                .header("authorization", format!("Bearer {admin_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let items = read_json(resp).await;
    let list = items.as_array().unwrap();
    let alice_item = list.iter().find(|i| i["username"] == "alice").unwrap();
    let bob_item = list.iter().find(|i| i["username"] == "bob").unwrap();

    assert_eq!(alice_item["telemetry"]["edge_24h"]["request_count"], 20);
    assert_eq!(alice_item["telemetry"]["wake_count"], 1);
    assert_eq!(alice_item["telemetry"]["active_tasks"], 1);
    assert_eq!(alice_item["projects"].as_array().unwrap().len(), 2);
    assert!(
        alice_item["projects"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["requests_24h"] == 10)
    );
    assert!(bob_item.get("telemetry").is_none());
}

#[tokio::test]
async fn edge_telemetry_buffer_merges_and_flushes_after_delay() {
    let state = AppState::in_memory()
        .with_edge_internal_secret(Some("edge-secret-123".to_string()))
        .with_edge_telemetry_flush_interval(std::time::Duration::from_millis(80));

    let project = make_project(
        "buffered-app",
        "https://github.com/alice/buffered-app",
        101,
        ProjectMode::Static,
    );
    let project = state.store.create_project(project).await.unwrap();
    let store = state.store.clone();
    let buffer = state.edge_telemetry_buffer.clone().unwrap();
    let app = create_app(state);

    let now = Utc::now().to_rfc3339();
    for (reqs, hits, sum_ms, max_ms) in [(2, 1, 100, 60), (3, 1, 240, 120)] {
        let payload = json!({
            "events": [
                {
                    "project_id": project.id,
                    "timestamp": now,
                    "request_count": reqs,
                    "cache_hit_count": hits,
                    "status_2xx": reqs,
                    "latency_sum_ms": sum_ms,
                    "latency_max_ms": max_ms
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
                    .body(Body::from(payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    // Nothing should have hit the store yet while the flush timer is pending.
    let before = store
        .list_edge_telemetry(project.id, Utc::now() - chrono::TimeDelta::hours(1))
        .await
        .unwrap();
    assert!(before.is_empty());

    // After the flush window elapses, both batches land as one merged hourly rollup.
    tokio::time::sleep(std::time::Duration::from_millis(160)).await;
    let after = store
        .list_edge_telemetry(project.id, Utc::now() - chrono::TimeDelta::hours(1))
        .await
        .unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].request_count, 5);
    assert_eq!(after[0].cache_hit_count, 2);
    assert_eq!(after[0].latency_sum_ms, 340);
    assert_eq!(after[0].latency_max_ms, 120);

    // Explicit shutdown flush persists immediately without waiting for the timer.
    let payload3 = json!({
        "events": [
            {
                "project_id": project.id,
                "timestamp": now,
                "request_count": 4,
                "status_2xx": 4,
                "latency_sum_ms": 80,
                "latency_max_ms": 25
            }
        ]
    });
    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/internal/edge/telemetry")
                .header("content-type", "application/json")
                .header(INTERNAL_SECRET_HEADER, "edge-secret-123")
                .body(Body::from(payload3.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let flushed = buffer.flush(store.as_ref()).await.unwrap();
    assert_eq!(flushed, 1);

    let final_rows = store
        .list_edge_telemetry(project.id, Utc::now() - chrono::TimeDelta::hours(1))
        .await
        .unwrap();
    assert_eq!(final_rows[0].request_count, 9);
}

#[tokio::test]
async fn deleting_project_preserves_monthly_compute_usage_and_closes_open_sessions() {
    let jwt_secret = "test-jwt-secret-delete-usage";
    let user = AuthUser {
        github_id: 7007,
        username: "builder".to_string(),
        avatar_url: None,
        email: None,
    };
    let state = make_jwt_state(jwt_secret, None)
        .with_default_monthly_fargate_seconds_limit(Some(DEFAULT_MONTHLY_FARGATE_SECONDS_LIMIT));

    let project = state
        .store
        .create_project(make_project(
            "ephemeral-api",
            "https://github.com/builder/ephemeral-api",
            user.github_id,
            ProjectMode::Backend,
        ))
        .await
        .unwrap();

    // Record a completed session + an active session, then delete the project.
    state
        .store
        .record_compute_start(
            Some(user.github_id),
            project.id,
            "production",
            None,
            "deploy",
        )
        .await
        .unwrap();
    state
        .store
        .record_compute_stop(project.id, "production", "idle_sleep")
        .await
        .unwrap();
    state
        .store
        .record_compute_start(Some(user.github_id), project.id, "production", None, "wake")
        .await
        .unwrap();

    let app = create_app(state.clone());
    let token = sign_jwt(&user, jwt_secret, 3600).unwrap();

    let del_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/projects/{}", project.id))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::NO_CONTENT);

    // Monthly usage & wake count must remain intact, while active_tasks drops to 0.
    let usage_resp = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/usage")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(usage_resp.status(), StatusCode::OK);
    let body = read_json(usage_resp).await;
    assert_eq!(body["wake_count"], 2);
    assert_eq!(body["active_tasks"], 0);
    assert_eq!(
        body["monthly_fargate_seconds_limit"],
        DEFAULT_MONTHLY_FARGATE_SECONDS_LIMIT
    );
}
