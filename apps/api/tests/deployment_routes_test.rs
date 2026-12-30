mod common;

use axum::{
    Router,
    http::{StatusCode, header},
    response::Redirect,
    routing::get as axum_get,
};
use common::{
    create_project_api, get, get_auth, make_build, make_deployment, make_project, post_empty,
    post_json, post_webhook, response_json, spawn_router,
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use shipyard_api::adapter::{MockRuntimeAdapter, RuntimeAdapter};
use shipyard_api::error::ApiError;
use shipyard_api::models::{BuildStatus, Deployment, DeploymentStatus, TargetType};
use shipyard_api::store::{BoxFuture, MemoryProjectStore, ProjectStore};
use shipyard_api::{AppState, create_app};
use std::sync::Arc;
use uuid::Uuid;

async fn create_service(app: &Router) -> String {
    create_project_api(
        app,
        json!({ "name": "test-service", "repo_url": "https://github.com/example/test-service" }),
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn deploy(app: &Router, project_id: &str, commit_sha: &str) -> Value {
    let res = post_json(
        app,
        "/deployments",
        json!({ "project_id": project_id, "commit_sha": commit_sha }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::CREATED);
    response_json(res).await
}

#[tokio::test]
async fn test_create_get_list_and_validate_deployments() {
    let app = create_app(AppState::in_memory());
    let project_id = create_service(&app).await;

    // 1. Create deployment with explicit target_type
    let res = post_json(
        &app,
        "/deployments",
        json!({
            "project_id": project_id,
            "commit_sha": "a1b2c3d4e5f6",
            "target_type": "aws_app_runner"
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::CREATED);
    let created = response_json(res).await;
    assert_eq!(created["project_id"], project_id);
    assert_eq!(created["commit_sha"], "a1b2c3d4e5f6");
    assert_eq!(created["environment"], "production");
    assert_eq!(created["target_type"], "aws_app_runner");
    assert_eq!(created["status"], "healthy");
    assert!(
        created["target_url"]
            .as_str()
            .unwrap()
            .starts_with("https://")
    );
    assert!(created["started_at"].is_string());
    assert!(created["finished_at"].is_string());
    let dep_id = created["id"].as_str().unwrap();

    // 2. Get by ID + 404 for unknown deployment
    let fetched = get(&app, &format!("/deployments/{dep_id}")).await;
    assert_eq!(fetched.status(), StatusCode::OK);
    assert_eq!(response_json(fetched).await["id"], dep_id);
    assert_eq!(
        get(&app, &format!("/deployments/{}", Uuid::new_v4()))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    // 3. Second deploy + list returns 2
    deploy(&app, &project_id, "sha-002").await;
    let list_res = get(&app, &format!("/projects/{project_id}/deployments")).await;
    assert_eq!(list_res.status(), StatusCode::OK);
    assert_eq!(response_json(list_res).await.as_array().unwrap().len(), 2);

    // 4. Validation: unknown project -> 404, empty commit_sha -> 400
    let missing_proj = post_json(
        &app,
        "/deployments",
        json!({ "project_id": Uuid::new_v4(), "commit_sha": "a1b2c3" }),
    )
    .await;
    assert_eq!(missing_proj.status(), StatusCode::NOT_FOUND);
    assert!(
        response_json(missing_proj).await["error"]
            .as_str()
            .unwrap()
            .contains("not found")
    );

    let empty_sha = post_json(
        &app,
        "/deployments",
        json!({ "project_id": project_id, "commit_sha": "   " }),
    )
    .await;
    assert_eq!(empty_sha.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(empty_sha).await["error"],
        "Commit SHA cannot be empty"
    );
}

#[test]
fn test_deployment_state_transition_validation() {
    use DeploymentStatus::*;
    for (from, to, allowed) in [
        (Queued, Deploying, true),
        (Deploying, Verifying, true),
        (Verifying, Healthy, true),
        (Deploying, Failed, true),
        (Failed, RollingBack, true),
        (RollingBack, RolledBack, true),
        (Healthy, Superseded, true),
        (Queued, Healthy, false),
        (Healthy, Deploying, false),
        (RolledBack, Healthy, false),
        (Superseded, Healthy, false),
    ] {
        assert_eq!(from.can_transition_to(&to), allowed, "{from:?} -> {to:?}");
    }
}

#[tokio::test]
async fn test_overlapping_deployment_conflicts_within_same_env_only() {
    let state = AppState::in_memory();
    let app = create_app(state.clone());
    let project_id_str = create_service(&app).await;
    let project_id = Uuid::parse_str(&project_id_str).unwrap();

    // Active deployment in production blocks another production deploy
    let mut active_prod =
        make_deployment(project_id, "sha-in-progress", DeploymentStatus::Deploying);
    active_prod.target_type = TargetType::AwsAppRunner;
    state.store.create_deployment(active_prod).await.unwrap();

    let conflict = post_json(
        &app,
        "/deployments",
        json!({ "project_id": project_id, "commit_sha": "sha-overlapping" }),
    )
    .await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert!(
        response_json(conflict).await["error"]
            .as_str()
            .unwrap()
            .contains("active deployment in progress")
    );

    // Different environment (staging) does not conflict
    let staging = post_json(
        &app,
        "/deployments",
        json!({ "project_id": project_id, "commit_sha": "sha-staging", "environment": "staging" }),
    )
    .await;
    assert_eq!(staging.status(), StatusCode::CREATED);
    let staging_json = response_json(staging).await;
    assert_eq!(staging_json["environment"], "staging");
    assert_eq!(staging_json["status"], "healthy");
}

#[tokio::test]
async fn test_unhealthy_deployment_triggers_automatic_rollback_and_preserves_healthy_release() {
    let adapter = Arc::new(MockRuntimeAdapter::new());
    let app = create_app(AppState::in_memory_with_adapter(adapter.clone()));
    let project_id = create_service(&app).await;

    let v1 = deploy(&app, &project_id, "sha-good-v1").await;
    assert_eq!(v1["status"], "healthy");
    let v1_id = v1["id"].as_str().unwrap();

    adapter.set_should_fail_health(true);
    let v2 = deploy(&app, &project_id, "sha-bad-v2").await;
    assert_eq!(v2["status"], "rolled_back");
    assert!(
        v2["failure_reason"]
            .as_str()
            .unwrap()
            .contains("Health check verification failed")
    );

    let refreshed_v1 = response_json(get(&app, &format!("/deployments/{v1_id}")).await).await;
    assert_eq!(refreshed_v1["status"], "healthy");
}

#[tokio::test]
async fn test_manual_rollback_endpoint_transitions_failed_to_rolled_back() {
    let adapter = Arc::new(MockRuntimeAdapter::with_failure());
    let app = create_app(AppState::in_memory_with_adapter(adapter));
    let project_id = create_service(&app).await;

    // Initial deployment fails without a prior healthy release -> remains 'failed'
    let created = deploy(&app, &project_id, "sha-initial-fail").await;
    assert_eq!(created["status"], "failed");
    assert!(
        created["failure_reason"]
            .as_str()
            .unwrap()
            .contains("Mock adapter failed")
    );
    let deployment_id = created["id"].as_str().unwrap();

    let rb = post_empty(&app, &format!("/deployments/{deployment_id}/rollback")).await;
    assert_eq!(rb.status(), StatusCode::OK);
    assert_eq!(response_json(rb).await["status"], "rolled_back");

    // Re-running rollback returns 409 Conflict
    assert_eq!(
        post_empty(&app, &format!("/deployments/{deployment_id}/rollback"))
            .await
            .status(),
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn test_manual_rollback_to_superseded_release_redeploys_and_rejects_healthy() {
    let state = AppState::in_memory();
    let app = create_app(state.clone());
    let project_id = create_service(&app).await;
    let project_uuid = Uuid::parse_str(&project_id).unwrap();

    let mut v1_build = make_build(project_uuid, "sha-v1");
    v1_build.status = BuildStatus::Succeeded;
    v1_build.image_digest = Some("sha256:v1digest".to_string());
    let v1_build_id = v1_build.id;
    state.store.create_build(v1_build).await.unwrap();

    // 1. Deploy v1 with build_id, then v2 (which supersedes v1)
    let v1_res = post_json(
        &app,
        "/deployments",
        json!({ "project_id": project_id, "commit_sha": "sha-v1", "build_id": v1_build_id }),
    )
    .await;
    assert_eq!(v1_res.status(), StatusCode::CREATED);
    let v1 = response_json(v1_res).await;
    let v1_id = v1["id"].as_str().unwrap().to_string();
    assert_eq!(v1["status"], "healthy");

    let v2 = deploy(&app, &project_id, "sha-v2").await;
    let v2_id = v2["id"].as_str().unwrap().to_string();
    assert_eq!(v2["status"], "healthy");
    assert_eq!(
        response_json(get(&app, &format!("/deployments/{v1_id}")).await).await["status"],
        "superseded"
    );

    // 2. Rolling back currently Healthy v2 returns 409 Conflict
    assert_eq!(
        post_empty(&app, &format!("/deployments/{v2_id}/rollback"))
            .await
            .status(),
        StatusCode::CONFLICT
    );

    // 3. Rolling back to Superseded v1 creates a new Healthy deployment preserving build_id
    let rb = post_empty(&app, &format!("/deployments/{v1_id}/rollback")).await;
    assert_eq!(rb.status(), StatusCode::OK);
    let restored = response_json(rb).await;
    assert_eq!(restored["status"], "healthy");
    assert_eq!(restored["commit_sha"], "sha-v1");
    assert_eq!(restored["build_id"], v1_build_id.to_string());
    assert_ne!(restored["id"].as_str().unwrap(), v1_id);

    // 4. Previous healthy release v2 is now superseded
    assert_eq!(
        response_json(get(&app, &format!("/deployments/{v2_id}")).await).await["status"],
        "superseded"
    );
}

#[tokio::test]
async fn test_manual_rollback_to_superseded_failure_preserves_healthy_release() {
    let adapter = Arc::new(MockRuntimeAdapter::new());
    let app = create_app(AppState::in_memory_with_adapter(adapter.clone()));
    let project_id = create_service(&app).await;

    let v1 = deploy(&app, &project_id, "sha-v1").await;
    let v1_id = v1["id"].as_str().unwrap();
    let v2 = deploy(&app, &project_id, "sha-v2").await;
    let v2_id = v2["id"].as_str().unwrap();

    adapter.set_should_fail_health(true);
    let rb = post_empty(&app, &format!("/deployments/{v1_id}/rollback")).await;
    assert_eq!(rb.status(), StatusCode::OK);
    let attempt = response_json(rb).await;
    assert_eq!(attempt["status"], "rolled_back");
    assert!(
        attempt["failure_reason"]
            .as_str()
            .unwrap()
            .contains("Health check verification failed")
    );

    assert_eq!(
        response_json(get(&app, &format!("/deployments/{v2_id}")).await).await["status"],
        "healthy"
    );
}

#[tokio::test]
async fn test_api_key_guard_protects_control_plane_but_allows_health_and_webhooks() {
    let state = AppState::in_memory_with_secret("hook-secret".to_string())
        .with_api_key(Some("operator-secret-key".to_string()));
    let app = create_app(state);

    assert_eq!(
        get(&app, "/projects").await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get_auth(&app, "/projects", "wrong-token").await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get_auth(&app, "/projects", "operator-secret-key")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(get(&app, "/health").await.status(), StatusCode::OK);
    assert_eq!(
        post_webhook(&app, "hook-secret", "ping", None, r#"{"zen":"ping"}"#)
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn test_fail_stale_active_deployments_unblocks_new_deployments() {
    let store = MemoryProjectStore::new();
    let project = store
        .create_project(make_project(
            "Stuck Project",
            "https://github.com/org/stuck",
        ))
        .await
        .unwrap();

    let stuck = make_deployment(
        project.id,
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        DeploymentStatus::Deploying,
    );
    store.create_deployment(stuck.clone()).await.unwrap();

    let blocked = Deployment {
        id: Uuid::new_v4(),
        status: DeploymentStatus::Queued,
        ..stuck.clone()
    };
    assert!(store.create_deployment(blocked.clone()).await.is_err());

    let recovered = store
        .fail_stale_active_deployments("Control plane restarted")
        .await
        .unwrap();
    assert_eq!(recovered, 1);

    let after = store.get_deployment(stuck.id).await.unwrap().unwrap();
    assert_eq!(after.status, DeploymentStatus::Failed);
    assert_eq!(
        after.failure_reason.as_deref(),
        Some("Control plane restarted")
    );
    assert!(store.create_deployment(blocked).await.is_ok());
}

#[tokio::test]
async fn test_proxy_does_not_follow_redirects_and_caps_response_size() {
    struct StaticUpstreamAdapter(String);
    impl RuntimeAdapter for StaticUpstreamAdapter {
        fn deploy(&self, _: &Deployment) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
            Box::pin(async { Ok(None) })
        }
        fn check_health(&self, _: &Deployment) -> BoxFuture<'_, Result<bool, ApiError>> {
            Box::pin(async { Ok(true) })
        }
        fn rollback(
            &self,
            _: &Deployment,
            _: Option<&Deployment>,
        ) -> BoxFuture<'_, Result<(), ApiError>> {
            Box::pin(async { Ok(()) })
        }
        fn resolve_upstream(
            &self,
            _: Uuid,
            _: &str,
        ) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
            let url = self.0.clone();
            Box::pin(async move { Ok(Some(url)) })
        }
    }

    let (upstream_url, _upstream) = spawn_router(
        Router::new()
            .route(
                "/redir",
                axum_get(|| async {
                    Redirect::temporary("http://169.254.169.254/latest/meta-data/")
                }),
            )
            .route("/huge", axum_get(|| async { vec![b'x'; 11 * 1024 * 1024] })),
    )
    .await;

    let state = AppState::with_store(Arc::new(MemoryProjectStore::new()))
        .with_adapter(Arc::new(StaticUpstreamAdapter(upstream_url)));
    let app = create_app(state);
    let project_id = create_service(&app).await;

    // 1. Redirect is returned verbatim (307) instead of being followed server-side
    let redir_res = get(&app, &format!("/apps/{project_id}/redir")).await;
    let status = redir_res.status();
    let location = redir_res
        .headers()
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body = redir_res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        status,
        StatusCode::TEMPORARY_REDIRECT,
        "unexpected body: {}",
        String::from_utf8_lossy(&body)
    );
    assert_eq!(
        location.as_deref(),
        Some("http://169.254.169.254/latest/meta-data/")
    );

    // 2. Oversized (>10 MiB) upstream response is rejected with 502 Bad Gateway
    assert_eq!(
        get(&app, &format!("/apps/{project_id}/huge"))
            .await
            .status(),
        StatusCode::BAD_GATEWAY
    );
}
