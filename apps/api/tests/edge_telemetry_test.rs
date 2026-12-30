mod common;

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode},
};
use chrono::Utc;
use common::{delete_auth, get, get_auth, make_project, make_user, response_json, send};
use serde_json::{Value, json};
use shipyard_api::adapter::RuntimeAdapter;
use shipyard_api::auth::{OAuthConfig, sign_jwt};
use shipyard_api::error::ApiError;
use shipyard_api::models::{
    AccessRequestStatus, DEFAULT_MONTHLY_FARGATE_SECONDS_LIMIT, Deployment, EdgeTelemetryRollup,
    Project, ProjectMode, truncate_to_hour,
};
use shipyard_api::routes::telemetry::INTERNAL_SECRET_HEADER;
use shipyard_api::store::BoxFuture;
use shipyard_api::{AppState, create_app};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use uuid::Uuid;

fn owned_project(name: &str, repo_url: &str, owner_github_id: i64, mode: ProjectMode) -> Project {
    let mut p = make_project(name, repo_url);
    p.project_mode = mode;
    p.owner_github_id = Some(owner_github_id);
    p
}

fn make_jwt_state(secret: &str, admin_user: Option<&str>) -> AppState {
    AppState::in_memory()
        .with_oauth_config(OAuthConfig {
            jwt_secret: Some(secret.to_string()),
            allowed_github_username: admin_user.map(str::to_string),
            ..OAuthConfig::default()
        })
        .with_edge_internal_secret(Some("edge-secret-123".to_string()))
}

async fn post_internal(
    app: &Router,
    uri: &str,
    secret: Option<&str>,
    body: Option<Value>,
) -> axum::response::Response {
    let mut req = Request::builder().method(Method::POST).uri(uri);
    if let Some(s) = secret {
        req = req.header(INTERNAL_SECRET_HEADER, s);
    }
    let body = match body {
        Some(v) => {
            req = req.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    send(app, req.body(body).unwrap()).await
}

#[tokio::test]
async fn internal_telemetry_requires_valid_secret() {
    let app_unconfigured = create_app(AppState::in_memory());
    assert_eq!(
        post_internal(
            &app_unconfigured,
            "/internal/edge/telemetry",
            Some("any"),
            Some(json!({ "events": [] })),
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );

    let app =
        create_app(AppState::in_memory().with_edge_internal_secret(Some("top-secret".to_string())));
    let bad = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/internal/edge/telemetry")
            .header("content-type", "application/json")
            .header(INTERNAL_SECRET_HEADER, "wrong-secret")
            .body(Body::from("{not-valid-json"))
            .unwrap(),
    )
    .await;
    assert_eq!(bad.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn edge_telemetry_ingests_aggregates_and_checks_ownership() {
    let jwt_secret = "test-jwt-secret";
    let state = make_jwt_state(jwt_secret, None);
    let owner = make_user(101, "alice");
    let other = make_user(202, "bob");

    let project = state
        .store
        .create_project(owned_project(
            "edge-app",
            "https://github.com/alice/edge-app",
            owner.github_id,
            ProjectMode::Fullstack,
        ))
        .await
        .unwrap();

    let app = create_app(state);
    let now = Utc::now().to_rfc3339();

    // First batch: 1 known project + 1 unknown project (ignored cleanly)
    let resp = post_internal(
        &app,
        "/internal/edge/telemetry",
        Some("edge-secret-123"),
        Some(json!({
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
                    "project_id": Uuid::new_v4(),
                    "timestamp": now,
                    "request_count": 5,
                    "status_2xx": 5
                }
            ]
        })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(response_json(resp).await["accepted"], 1);

    // Second batch in same hour accumulates counters and keeps max latency
    let resp = post_internal(
        &app,
        "/internal/edge/telemetry",
        Some("edge-secret-123"),
        Some(json!({
            "events": [{
                "project_id": project.id,
                "timestamp": now,
                "request_count": 2,
                "cache_hit_count": 1,
                "status_2xx": 1,
                "status_4xx": 0,
                "status_5xx": 1,
                "latency_sum_ms": 350,
                "latency_max_ms": 240
            }]
        })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // Owner reads aggregated telemetry summary
    let owner_token = sign_jwt(&owner, jwt_secret, 3600).unwrap();
    let resp = get_auth(
        &app,
        &format!("/projects/{}/telemetry?hours=24", project.id),
        &owner_token,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let telemetry = response_json(resp).await;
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
    assert_eq!(
        get_auth(
            &app,
            &format!("/projects/{}/telemetry", project.id),
            &other_token
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn usage_endpoint_tracks_compute_limits_and_admin_exemption() {
    let jwt_secret = "test-jwt-secret";
    let state = make_jwt_state(jwt_secret, Some("admin-user"));
    let normal_user = make_user(501, "regular-dev");
    let admin_user = make_user(1, "admin-user");

    let project = state
        .store
        .create_project(owned_project(
            "api-app",
            "https://github.com/dev/api-app",
            normal_user.github_id,
            ProjectMode::Backend,
        ))
        .await
        .unwrap();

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
    assert_eq!(
        state
            .store
            .record_compute_stop(project.id, "production", "idle_sleep")
            .await
            .unwrap(),
        1
    );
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

    let user_token = sign_jwt(&normal_user, jwt_secret, 3600).unwrap();
    let body = response_json(get_auth(&app, "/usage", &user_token).await).await;
    assert_eq!(
        body["monthly_fargate_seconds_limit"],
        DEFAULT_MONTHLY_FARGATE_SECONDS_LIMIT
    );
    assert_eq!(body["wake_count"], 2);
    assert_eq!(body["active_tasks"], 1);
    assert_eq!(body["is_admin"], false);

    // Custom per-user limit overrides default
    state
        .store
        .set_user_limit(normal_user.github_id, Some(3600))
        .await
        .unwrap();
    let body = response_json(get_auth(&app, "/usage", &user_token).await).await;
    assert_eq!(body["monthly_fargate_seconds_limit"], 3600);

    // Admin is uncapped by default
    let admin_token = sign_jwt(&admin_user, jwt_secret, 3600).unwrap();
    let body = response_json(get_auth(&app, "/usage", &admin_token).await).await;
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
    fn deploy(&self, _: &Deployment) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
        Box::pin(async { Ok(None) })
    }
    fn check_health(&self, _: &Deployment) -> BoxFuture<'_, Result<bool, ApiError>> {
        Box::pin(async { Ok(true) })
    }
    fn is_awake(&self, _: Uuid, _: &str) -> BoxFuture<'_, bool> {
        let awake = self.awake.load(Ordering::SeqCst);
        Box::pin(async move { awake })
    }
    fn resolve_upstream(
        &self,
        _: Uuid,
        _: &str,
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

    let mut static_proj = owned_project(
        "docs-site",
        "https://github.com/dev/docs-site",
        701,
        ProjectMode::Static,
    );
    static_proj.owner_username = Some("capped-dev".to_string());
    let static_proj = state.store.create_project(static_proj).await.unwrap();

    let mut backend_proj = owned_project(
        "capped-api",
        "https://github.com/dev/capped-api",
        701,
        ProjectMode::Backend,
    );
    backend_proj.owner_username = Some("capped-dev".to_string());
    let backend_proj = state.store.create_project(backend_proj).await.unwrap();

    // Set cap to 0s so any wake is over cap
    state.store.set_user_limit(701, Some(0)).await.unwrap();
    let app = create_app(state.clone());

    let wake_backend = format!("/internal/edge/wake/{}", backend_proj.id);
    let wake_static = format!("/internal/edge/wake/{}", static_proj.id);

    // 1. Missing secret -> 401
    assert_eq!(
        post_internal(&app, &wake_backend, None, None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // 2. Static project -> skipped without waking Fargate
    let resp = post_internal(&app, &wake_static, Some("edge-secret-123"), None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(response_json(resp).await["status"], "skipped");
    assert_eq!(adapter.wake_calls.load(Ordering::SeqCst), 0);

    // 3. Capped backend -> 429; sleeping /health -> 503; capped proxy -> 429 (all without waking)
    assert_eq!(
        post_internal(&app, &wake_backend, Some("edge-secret-123"), None)
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        get(&app, "/apps/capped-api/health").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        get(&app, "/apps/capped-api/hello").await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(adapter.wake_calls.load(Ordering::SeqCst), 0);

    // 4. Raise cap -> internal wake succeeds and calls resolve_upstream once
    state.store.set_user_limit(701, Some(3600)).await.unwrap();
    assert_eq!(
        post_internal(&app, &wake_backend, Some("edge-secret-123"), None)
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(adapter.wake_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn usage_and_admin_endpoints_aggregate_per_user_telemetry() {
    let jwt_secret = "test-jwt-secret";
    let state = make_jwt_state(jwt_secret, Some("admin-user"));
    let alice = make_user(801, "alice");
    let bob = make_user(802, "bob");
    let admin = make_user(1, "admin-user");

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
        .create_project(owned_project(
            "alice-web",
            "https://github.com/alice/web",
            alice.github_id,
            ProjectMode::Fullstack,
        ))
        .await
        .unwrap();
    let alice_p2 = state
        .store
        .create_project(owned_project(
            "alice-api",
            "https://github.com/alice/api",
            alice.github_id,
            ProjectMode::Backend,
        ))
        .await
        .unwrap();
    let bob_p1 = state
        .store
        .create_project(owned_project(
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

    // 1. Alice's /usage aggregates only Alice's 2 projects (20 reqs, not Bob's 99)
    let alice_token = sign_jwt(&alice, jwt_secret, 3600).unwrap();
    let usage = response_json(get_auth(&app, "/usage", &alice_token).await).await;
    assert_eq!(usage["edge_24h"]["request_count"], 20);
    assert_eq!(usage["edge_24h"]["cache_hit_count"], 8);
    assert_eq!(usage["edge_24h"]["avg_latency_ms"], 100.0);
    assert_eq!(usage["edge_24h"]["max_latency_ms"], 300);
    assert_eq!(usage["wake_count"], 1);
    assert_eq!(usage["active_tasks"], 1);

    // 2. Non-admin gets 403; admin gets per-user telemetry for approved Alice only
    assert_eq!(
        get_auth(&app, "/admin/access-requests", &alice_token)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let admin_token = sign_jwt(&admin, jwt_secret, 3600).unwrap();
    let items = response_json(get_auth(&app, "/admin/access-requests", &admin_token).await).await;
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
        .with_edge_telemetry_flush_interval(Duration::from_millis(80));
    let project = state
        .store
        .create_project(owned_project(
            "buffered-app",
            "https://github.com/alice/buffered-app",
            101,
            ProjectMode::Static,
        ))
        .await
        .unwrap();
    let store = state.store.clone();
    let buffer = state.edge_telemetry_buffer.clone().unwrap();
    let app = create_app(state);

    let now = Utc::now().to_rfc3339();
    for (reqs, hits, sum_ms, max_ms) in [(2, 1, 100, 60), (3, 1, 240, 120)] {
        assert_eq!(
            post_internal(
                &app,
                "/internal/edge/telemetry",
                Some("edge-secret-123"),
                Some(json!({
                    "events": [{
                        "project_id": project.id,
                        "timestamp": now,
                        "request_count": reqs,
                        "cache_hit_count": hits,
                        "status_2xx": reqs,
                        "latency_sum_ms": sum_ms,
                        "latency_max_ms": max_ms
                    }]
                })),
            )
            .await
            .status(),
            StatusCode::OK
        );
    }

    let since = Utc::now() - chrono::TimeDelta::hours(1);
    assert!(
        store
            .list_edge_telemetry(project.id, since)
            .await
            .unwrap()
            .is_empty()
    );

    tokio::time::sleep(Duration::from_millis(160)).await;
    let after = store.list_edge_telemetry(project.id, since).await.unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].request_count, 5);
    assert_eq!(after[0].cache_hit_count, 2);
    assert_eq!(after[0].latency_sum_ms, 340);
    assert_eq!(after[0].latency_max_ms, 120);

    // Explicit shutdown flush persists immediately
    assert_eq!(
        post_internal(
            &app,
            "/internal/edge/telemetry",
            Some("edge-secret-123"),
            Some(json!({
                "events": [{
                    "project_id": project.id,
                    "timestamp": now,
                    "request_count": 4,
                    "status_2xx": 4,
                    "latency_sum_ms": 80,
                    "latency_max_ms": 25
                }]
            })),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(buffer.flush(store.as_ref()).await.unwrap(), 1);
    assert_eq!(
        store.list_edge_telemetry(project.id, since).await.unwrap()[0].request_count,
        9
    );
}

#[tokio::test]
async fn deleting_project_preserves_monthly_compute_usage_and_closes_open_sessions() {
    let jwt_secret = "test-jwt-secret-delete-usage";
    let user = make_user(7007, "builder");
    let state = make_jwt_state(jwt_secret, None)
        .with_default_monthly_fargate_seconds_limit(Some(DEFAULT_MONTHLY_FARGATE_SECONDS_LIMIT));
    let project = state
        .store
        .create_project(owned_project(
            "ephemeral-api",
            "https://github.com/builder/ephemeral-api",
            user.github_id,
            ProjectMode::Backend,
        ))
        .await
        .unwrap();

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

    let app = create_app(state);
    let token = sign_jwt(&user, jwt_secret, 3600).unwrap();

    assert_eq!(
        delete_auth(&app, &format!("/projects/{}", project.id), &token)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );

    let body = response_json(get_auth(&app, "/usage", &token).await).await;
    assert_eq!(body["wake_count"], 2);
    assert_eq!(body["active_tasks"], 0);
    assert_eq!(
        body["monthly_fargate_seconds_limit"],
        DEFAULT_MONTHLY_FARGATE_SECONDS_LIMIT
    );
}
