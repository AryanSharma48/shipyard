use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use http_body_util::BodyExt;
use serde_json::Value;
use shipyard_api::adapter::MockRuntimeAdapter;
use shipyard_api::models::{Build, BuildStatus, Deployment, DeploymentStatus, TargetType};
use shipyard_api::{AppState, create_app};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

async fn response_json(body: Body) -> Value {
    let bytes = body.collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

async fn create_test_project(app: &axum::Router) -> String {
    let payload = serde_json::json!({
        "name": "test-service",
        "repo_url": "https://github.com/example/test-service"
    });

    let req = Request::builder()
        .uri("/projects")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();

    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);

    let json = response_json(res.into_body()).await;
    json["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn test_create_deployment_success() {
    let app = create_app(AppState::in_memory());
    let project_id = create_test_project(&app).await;

    let payload = serde_json::json!({
        "project_id": project_id,
        "commit_sha": "a1b2c3d4e5f6",
        "target_type": "aws_app_runner"
    });

    let req = Request::builder()
        .uri("/deployments")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();

    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);

    let json = response_json(res.into_body()).await;
    assert_eq!(json["project_id"], project_id);
    assert_eq!(json["commit_sha"], "a1b2c3d4e5f6");
    assert_eq!(json["environment"], "production");
    assert_eq!(json["target_type"], "aws_app_runner");
    assert_eq!(json["status"], "healthy");
    assert!(json["target_url"].as_str().unwrap().starts_with("https://"));
    assert!(json["id"].is_string());
    assert!(json["started_at"].is_string());
    assert!(json["finished_at"].is_string());
}

#[tokio::test]
async fn test_create_deployment_nonexistent_project() {
    let app = create_app(AppState::in_memory());

    let non_existent_project = Uuid::new_v4();
    let payload = serde_json::json!({
        "project_id": non_existent_project,
        "commit_sha": "a1b2c3d4e5f6"
    });

    let req = Request::builder()
        .uri("/deployments")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();

    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    let json = response_json(res.into_body()).await;
    assert!(json["error"].as_str().unwrap().contains("not found"));
}

#[tokio::test]
async fn test_create_deployment_empty_commit_sha() {
    let app = create_app(AppState::in_memory());
    let project_id = create_test_project(&app).await;

    let payload = serde_json::json!({
        "project_id": project_id,
        "commit_sha": "   "
    });

    let req = Request::builder()
        .uri("/deployments")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();

    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let json = response_json(res.into_body()).await;
    assert_eq!(json["error"], "Commit SHA cannot be empty");
}

#[tokio::test]
async fn test_get_deployment_by_id() {
    let app = create_app(AppState::in_memory());
    let project_id = create_test_project(&app).await;

    // 1. Create deployment
    let payload = serde_json::json!({
        "project_id": project_id,
        "commit_sha": "abcdef123456"
    });

    let create_req = Request::builder()
        .uri("/deployments")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();

    let create_res = app.clone().oneshot(create_req).await.unwrap();
    let created_json = response_json(create_res.into_body()).await;
    let deployment_id = created_json["id"].as_str().unwrap();

    // 2. Fetch deployment
    let get_req = Request::builder()
        .uri(format!("/deployments/{deployment_id}"))
        .method("GET")
        .body(Body::empty())
        .unwrap();

    let get_res = app.clone().oneshot(get_req).await.unwrap();
    assert_eq!(get_res.status(), StatusCode::OK);

    let get_json = response_json(get_res.into_body()).await;
    assert_eq!(get_json["id"], deployment_id);
    assert_eq!(get_json["status"], "healthy");

    // 3. Fetch non-existent deployment
    let non_existent_id = Uuid::new_v4();
    let not_found_req = Request::builder()
        .uri(format!("/deployments/{non_existent_id}"))
        .method("GET")
        .body(Body::empty())
        .unwrap();

    let not_found_res = app.oneshot(not_found_req).await.unwrap();
    assert_eq!(not_found_res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_list_project_deployments() {
    let app = create_app(AppState::in_memory());
    let project_id = create_test_project(&app).await;

    // Create 2 deployments
    for sha in &["sha-001", "sha-002"] {
        let payload = serde_json::json!({
            "project_id": project_id,
            "commit_sha": sha
        });

        let req = Request::builder()
            .uri("/deployments")
            .method("POST")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(payload.to_string()))
            .unwrap();

        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);
    }

    // List deployments for project
    let list_req = Request::builder()
        .uri(format!("/projects/{project_id}/deployments"))
        .method("GET")
        .body(Body::empty())
        .unwrap();

    let list_res = app.oneshot(list_req).await.unwrap();
    assert_eq!(list_res.status(), StatusCode::OK);

    let list_json = response_json(list_res.into_body()).await;
    let list = list_json.as_array().unwrap();
    assert_eq!(list.len(), 2);
}

#[tokio::test]
async fn test_create_deployment_with_adapter_failure() {
    let adapter = Arc::new(MockRuntimeAdapter::with_failure());
    let state = AppState::in_memory_with_adapter(adapter);
    let app = create_app(state);

    let project_id = create_test_project(&app).await;

    let payload = serde_json::json!({
        "project_id": project_id,
        "commit_sha": "fail-sha"
    });

    let req = Request::builder()
        .uri("/deployments")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();

    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);

    let json = response_json(res.into_body()).await;
    assert_eq!(json["status"], "failed");
    assert!(
        json["failure_reason"]
            .as_str()
            .unwrap()
            .contains("Mock adapter failed")
    );
}

#[tokio::test]
async fn test_deployment_state_transition_validation() {
    assert!(DeploymentStatus::Queued.can_transition_to(&DeploymentStatus::Deploying));
    assert!(DeploymentStatus::Deploying.can_transition_to(&DeploymentStatus::Verifying));
    assert!(DeploymentStatus::Verifying.can_transition_to(&DeploymentStatus::Healthy));
    assert!(DeploymentStatus::Deploying.can_transition_to(&DeploymentStatus::Failed));
    assert!(DeploymentStatus::Failed.can_transition_to(&DeploymentStatus::RollingBack));
    assert!(DeploymentStatus::RollingBack.can_transition_to(&DeploymentStatus::RolledBack));
    assert!(DeploymentStatus::Healthy.can_transition_to(&DeploymentStatus::Superseded));

    // Invalid jumps
    assert!(!DeploymentStatus::Queued.can_transition_to(&DeploymentStatus::Healthy));
    assert!(!DeploymentStatus::Healthy.can_transition_to(&DeploymentStatus::Deploying));
    assert!(!DeploymentStatus::RolledBack.can_transition_to(&DeploymentStatus::Healthy));
    assert!(!DeploymentStatus::Superseded.can_transition_to(&DeploymentStatus::Healthy));
}

#[tokio::test]
async fn test_subsequent_healthy_deployment_supersedes_previous() {
    let app = create_app(AppState::in_memory());
    let project_id = create_test_project(&app).await;

    let first_payload = serde_json::json!({
        "project_id": project_id,
        "commit_sha": "sha-release-1"
    });
    let first_req = Request::builder()
        .uri("/deployments")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(first_payload.to_string()))
        .unwrap();
    let first_res = app.clone().oneshot(first_req).await.unwrap();
    assert_eq!(first_res.status(), StatusCode::CREATED);
    let first_json = response_json(first_res.into_body()).await;
    let first_id = first_json["id"].as_str().unwrap();
    assert_eq!(first_json["status"], "healthy");

    let second_payload = serde_json::json!({
        "project_id": project_id,
        "commit_sha": "sha-release-2"
    });
    let second_req = Request::builder()
        .uri("/deployments")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(second_payload.to_string()))
        .unwrap();
    let second_res = app.clone().oneshot(second_req).await.unwrap();
    assert_eq!(second_res.status(), StatusCode::CREATED);
    let second_json = response_json(second_res.into_body()).await;
    assert_eq!(second_json["status"], "healthy");

    let get_first_req = Request::builder()
        .uri(format!("/deployments/{first_id}"))
        .method("GET")
        .body(Body::empty())
        .unwrap();
    let get_first_res = app.oneshot(get_first_req).await.unwrap();
    assert_eq!(get_first_res.status(), StatusCode::OK);
    let refreshed_first = response_json(get_first_res.into_body()).await;
    assert_eq!(refreshed_first["status"], "superseded");
}

#[tokio::test]
async fn test_overlapping_active_deployment_returns_conflict() {
    let state = AppState::in_memory();
    let app = create_app(state.clone());
    let project_id_str = create_test_project(&app).await;
    let project_id = Uuid::parse_str(&project_id_str).unwrap();

    // Seed an active deployment in progress
    let active = Deployment {
        id: Uuid::new_v4(),
        project_id,
        build_id: None,
        environment: "production".to_string(),
        commit_sha: "sha-in-progress".to_string(),
        target_type: TargetType::AwsAppRunner,
        status: DeploymentStatus::Deploying,
        target_url: None,
        frontend_deploy_prefix: None,
        created_at: chrono::Utc::now(),
        started_at: Some(chrono::Utc::now()),
        finished_at: None,
        failure_reason: None,
        eval_status: None,
        eval_pass_rate: None,
        eval_summary: None,
    };
    state.store.create_deployment(active).await.unwrap();

    let payload = serde_json::json!({
        "project_id": project_id,
        "commit_sha": "sha-overlapping"
    });
    let req = Request::builder()
        .uri("/deployments")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();

    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let json = response_json(res.into_body()).await;
    assert!(
        json["error"]
            .as_str()
            .unwrap()
            .contains("active deployment in progress")
    );
}

#[tokio::test]
async fn test_unhealthy_deployment_triggers_automatic_rollback_and_preserves_healthy_release() {
    let adapter = Arc::new(MockRuntimeAdapter::new());
    let state = AppState::in_memory_with_adapter(adapter.clone());
    let app = create_app(state);

    let project_id = create_test_project(&app).await;

    // 1. Deploy healthy release v1
    let v1_payload = serde_json::json!({
        "project_id": project_id,
        "commit_sha": "sha-good-v1"
    });
    let v1_req = Request::builder()
        .uri("/deployments")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(v1_payload.to_string()))
        .unwrap();
    let v1_res = app.clone().oneshot(v1_req).await.unwrap();
    assert_eq!(v1_res.status(), StatusCode::CREATED);
    let v1_json = response_json(v1_res.into_body()).await;
    let v1_id = v1_json["id"].as_str().unwrap();
    assert_eq!(v1_json["status"], "healthy");

    // 2. Simulate health verification failure on release v2
    adapter.set_should_fail_health(true);

    let v2_payload = serde_json::json!({
        "project_id": project_id,
        "commit_sha": "sha-bad-v2"
    });
    let v2_req = Request::builder()
        .uri("/deployments")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(v2_payload.to_string()))
        .unwrap();
    let v2_res = app.clone().oneshot(v2_req).await.unwrap();
    assert_eq!(v2_res.status(), StatusCode::CREATED);
    let v2_json = response_json(v2_res.into_body()).await;
    assert_eq!(v2_json["status"], "rolled_back");
    assert!(
        v2_json["failure_reason"]
            .as_str()
            .unwrap()
            .contains("Health check verification failed")
    );

    // 3. Verify v1 remained healthy (not superseded)
    let get_v1_req = Request::builder()
        .uri(format!("/deployments/{v1_id}"))
        .method("GET")
        .body(Body::empty())
        .unwrap();
    let get_v1_res = app.oneshot(get_v1_req).await.unwrap();
    assert_eq!(get_v1_res.status(), StatusCode::OK);
    let refreshed_v1 = response_json(get_v1_res.into_body()).await;
    assert_eq!(refreshed_v1["status"], "healthy");
}

#[tokio::test]
async fn test_manual_rollback_endpoint_transitions_failed_to_rolled_back() {
    let adapter = Arc::new(MockRuntimeAdapter::with_failure());
    let state = AppState::in_memory_with_adapter(adapter);
    let app = create_app(state);

    let project_id = create_test_project(&app).await;

    // Initial deployment fails without a prior healthy release -> remains in 'failed'
    let payload = serde_json::json!({
        "project_id": project_id,
        "commit_sha": "sha-initial-fail"
    });
    let create_req = Request::builder()
        .uri("/deployments")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();
    let create_res = app.clone().oneshot(create_req).await.unwrap();
    assert_eq!(create_res.status(), StatusCode::CREATED);
    let created = response_json(create_res.into_body()).await;
    assert_eq!(created["status"], "failed");
    let deployment_id = created["id"].as_str().unwrap();

    // Trigger explicit rollback endpoint
    let rollback_req = Request::builder()
        .uri(format!("/deployments/{deployment_id}/rollback"))
        .method("POST")
        .body(Body::empty())
        .unwrap();
    let rollback_res = app.clone().oneshot(rollback_req).await.unwrap();
    assert_eq!(rollback_res.status(), StatusCode::OK);
    let rolled_back = response_json(rollback_res.into_body()).await;
    assert_eq!(rolled_back["status"], "rolled_back");

    // Re-running rollback on already rolled-back deployment returns 409 Conflict
    let conflict_req = Request::builder()
        .uri(format!("/deployments/{deployment_id}/rollback"))
        .method("POST")
        .body(Body::empty())
        .unwrap();
    let conflict_res = app.oneshot(conflict_req).await.unwrap();
    assert_eq!(conflict_res.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn test_manual_rollback_to_superseded_release_redeploys_and_rejects_healthy() {
    let state = AppState::in_memory();
    let app = create_app(state.clone());
    let project_id = create_test_project(&app).await;
    let project_uuid = Uuid::parse_str(&project_id).unwrap();

    // Seed a real build for v1 so rollback exercises build_id preservation and validation
    let v1_build_id = Uuid::new_v4();
    let now = chrono::Utc::now();
    state
        .store
        .create_build(Build {
            id: v1_build_id,
            project_id: project_uuid,
            commit_sha: "sha-v1".to_string(),
            branch: "main".to_string(),
            status: BuildStatus::Succeeded,
            build_target: shipyard_api::models::BuildTarget::Backend,
            image_digest: Some("sha256:v1digest".to_string()),
            artifact_prefix: None,
            delivery_id: None,
            created_at: now,
            started_at: Some(now),
            finished_at: Some(now),
            failure_reason: None,
        })
        .await
        .unwrap();

    // 1. Deploy healthy release v1 with build_id
    let v1_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/deployments")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "project_id": project_id,
                        "commit_sha": "sha-v1",
                        "build_id": v1_build_id
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(v1_res.status(), StatusCode::CREATED);
    let v1 = response_json(v1_res.into_body()).await;
    let v1_id = v1["id"].as_str().unwrap().to_string();
    assert_eq!(v1["status"], "healthy");

    // 2. Deploy healthy release v2 (supersedes v1)
    let v2_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/deployments")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "project_id": project_id,
                        "commit_sha": "sha-v2"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(v2_res.status(), StatusCode::CREATED);
    let v2 = response_json(v2_res.into_body()).await;
    let v2_id = v2["id"].as_str().unwrap().to_string();
    assert_eq!(v2["status"], "healthy");

    // 3. Rolling back the currently Healthy release v2 returns 409 Conflict
    let healthy_conflict_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/deployments/{v2_id}/rollback"))
                .method("POST")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(healthy_conflict_res.status(), StatusCode::CONFLICT);

    // 4. Rolling back to Superseded release v1 creates a new Healthy deployment with v1's commit and build_id
    let rollback_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/deployments/{v1_id}/rollback"))
                .method("POST")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rollback_res.status(), StatusCode::OK);
    let restored = response_json(rollback_res.into_body()).await;
    assert_eq!(restored["status"], "healthy");
    assert_eq!(restored["commit_sha"], "sha-v1");
    assert_eq!(restored["build_id"], v1_build_id.to_string());
    assert_ne!(restored["id"].as_str().unwrap(), v1_id);

    // 5. Previous healthy release v2 is now superseded
    let v2_after_res = app
        .oneshot(
            Request::builder()
                .uri(format!("/deployments/{v2_id}"))
                .method("GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(v2_after_res.status(), StatusCode::OK);
    let v2_after = response_json(v2_after_res.into_body()).await;
    assert_eq!(v2_after["status"], "superseded");
}

#[tokio::test]
async fn test_manual_rollback_to_superseded_failure_preserves_healthy_release() {
    let adapter = Arc::new(MockRuntimeAdapter::new());
    let state = AppState::in_memory_with_adapter(adapter.clone());
    let app = create_app(state);
    let project_id = create_test_project(&app).await;

    // 1. Deploy healthy v1, then healthy v2 (superseding v1)
    let v1_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/deployments")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "project_id": project_id,
                        "commit_sha": "sha-v1"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(v1_res.status(), StatusCode::CREATED);
    let v1 = response_json(v1_res.into_body()).await;
    let v1_id = v1["id"].as_str().unwrap().to_string();

    let v2_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/deployments")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "project_id": project_id,
                        "commit_sha": "sha-v2"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(v2_res.status(), StatusCode::CREATED);
    let v2 = response_json(v2_res.into_body()).await;
    let v2_id = v2["id"].as_str().unwrap().to_string();

    // 2. Simulate health verification failure when redeploying v1
    adapter.set_should_fail_health(true);

    let rollback_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/deployments/{v1_id}/rollback"))
                .method("POST")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rollback_res.status(), StatusCode::OK);
    let attempt = response_json(rollback_res.into_body()).await;
    assert_eq!(attempt["status"], "rolled_back");
    assert!(
        attempt["failure_reason"]
            .as_str()
            .unwrap()
            .contains("Health check verification failed")
    );

    // 3. Current live release v2 remains Healthy
    let v2_after_res = app
        .oneshot(
            Request::builder()
                .uri(format!("/deployments/{v2_id}"))
                .method("GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(v2_after_res.status(), StatusCode::OK);
    let v2_after = response_json(v2_after_res.into_body()).await;
    assert_eq!(v2_after["status"], "healthy");
}

#[tokio::test]
async fn test_environments_do_not_conflict_with_each_other() {
    let state = AppState::in_memory();
    let app = create_app(state.clone());
    let project_id = Uuid::parse_str(&create_test_project(&app).await).unwrap();

    // Active deployment in staging should not block production
    state
        .store
        .create_deployment(Deployment {
            id: Uuid::new_v4(),
            project_id,
            build_id: None,
            environment: "staging".to_string(),
            commit_sha: "sha-staging".to_string(),
            target_type: TargetType::AwsAppRunner,
            status: DeploymentStatus::Deploying,
            target_url: None,
            frontend_deploy_prefix: None,
            created_at: chrono::Utc::now(),
            started_at: Some(chrono::Utc::now()),
            finished_at: None,
            failure_reason: None,
            eval_status: None,
            eval_pass_rate: None,
            eval_summary: None,
        })
        .await
        .unwrap();

    let payload = serde_json::json!({
        "project_id": project_id,
        "commit_sha": "sha-prod",
        "environment": "production"
    });
    let res = app
        .oneshot(
            Request::builder()
                .uri("/deployments")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let json = response_json(res.into_body()).await;
    assert_eq!(json["environment"], "production");
    assert_eq!(json["status"], "healthy");
}

#[tokio::test]
async fn test_api_key_guard_protects_control_plane_but_allows_health_and_webhooks() {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    let state = AppState::in_memory_with_secret("hook-secret".to_string())
        .with_api_key(Some("operator-secret-key".to_string()));
    let app = create_app(state);

    // 1. Protected route without Bearer token -> 401
    let unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // 2. Protected route with wrong Bearer token -> 401
    let bad = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects")
                .header(header::AUTHORIZATION, "Bearer wrong-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::UNAUTHORIZED);

    // 3. Protected route with valid Bearer token -> 200
    let ok = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects")
                .header(header::AUTHORIZATION, "Bearer operator-secret-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::OK);

    // 4. GET /health stays public
    let health = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(health.status(), StatusCode::OK);

    // 5. Signed POST /webhooks/github stays accessible without Bearer token
    let body = r#"{"zen":"ping"}"#;
    let mut mac = Hmac::<Sha256>::new_from_slice(b"hook-secret").unwrap();
    mac.update(body.as_bytes());
    let sig = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));

    let hook = app
        .oneshot(
            Request::builder()
                .uri("/webhooks/github")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-github-event", "ping")
                .header("x-hub-signature-256", sig)
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(hook.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_fail_stale_active_deployments_unblocks_new_deployments() {
    use chrono::Utc;
    use shipyard_api::models::{Deployment, DeploymentStatus, Project, TargetType};
    use shipyard_api::store::{MemoryProjectStore, ProjectStore};

    let store = MemoryProjectStore::new();
    let project_id = Uuid::new_v4();
    let now = Utc::now();
    store
        .create_project(Project {
            id: project_id,
            name: "Stuck Project".to_string(),
            repo_url: "https://github.com/org/stuck".to_string(),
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
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let stuck = Deployment {
        id: Uuid::new_v4(),
        project_id,
        build_id: None,
        environment: "production".to_string(),
        commit_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
        target_type: TargetType::default(),
        status: DeploymentStatus::Deploying,
        target_url: None,
        frontend_deploy_prefix: None,
        created_at: now,
        started_at: Some(now),
        finished_at: None,
        failure_reason: None,
        eval_status: None,
        eval_pass_rate: None,
        eval_summary: None,
    };
    store.create_deployment(stuck.clone()).await.unwrap();

    // Overlapping deploy is blocked while stuck row is active
    let blocked = Deployment {
        id: Uuid::new_v4(),
        status: DeploymentStatus::Queued,
        ..stuck.clone()
    };
    assert!(store.create_deployment(blocked.clone()).await.is_err());

    // Startup recovery marks stuck row failed and unblocks future deploys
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
    use axum::{Router, response::Redirect, routing::get};
    use shipyard_api::adapter::RuntimeAdapter;
    use shipyard_api::error::ApiError;
    use shipyard_api::models::Deployment;
    use shipyard_api::store::{BoxFuture, MemoryProjectStore};
    use tokio::net::TcpListener;

    struct StaticUpstreamAdapter(String);
    impl RuntimeAdapter for StaticUpstreamAdapter {
        fn deploy(
            &self,
            _deployment: &Deployment,
        ) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
            Box::pin(async { Ok(None) })
        }
        fn check_health(&self, _deployment: &Deployment) -> BoxFuture<'_, Result<bool, ApiError>> {
            Box::pin(async { Ok(true) })
        }
        fn rollback(
            &self,
            _failed: &Deployment,
            _previous: Option<&Deployment>,
        ) -> BoxFuture<'_, Result<(), ApiError>> {
            Box::pin(async { Ok(()) })
        }
        fn resolve_upstream(
            &self,
            _project_id: Uuid,
            _environment: &str,
        ) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
            let url = self.0.clone();
            Box::pin(async move { Ok(Some(url)) })
        }
    }

    let upstream_app = Router::new()
        .route(
            "/redir",
            get(|| async { Redirect::temporary("http://169.254.169.254/latest/meta-data/") }),
        )
        .route("/huge", get(|| async { vec![b'x'; 11 * 1024 * 1024] }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, upstream_app).await;
    });

    let store = Arc::new(MemoryProjectStore::new());
    let state = AppState::with_store(store)
        .with_adapter(Arc::new(StaticUpstreamAdapter(format!("http://{addr}"))));
    let app = create_app(state);
    let project_id = create_test_project(&app).await;

    // 1. Redirect is returned verbatim (307) instead of being followed server-side
    let redir_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/apps/{project_id}/redir"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let redir_status = redir_res.status();
    let redir_location = redir_res
        .headers()
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let redir_body = redir_res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        redir_status,
        StatusCode::TEMPORARY_REDIRECT,
        "unexpected body: {}",
        String::from_utf8_lossy(&redir_body)
    );
    assert_eq!(
        redir_location.as_deref(),
        Some("http://169.254.169.254/latest/meta-data/")
    );

    // 2. Oversized (>10 MiB) upstream response is rejected with 502 Bad Gateway
    let huge_res = app
        .oneshot(
            Request::builder()
                .uri(format!("/apps/{project_id}/huge"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(huge_res.status(), StatusCode::BAD_GATEWAY);
}
