use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use http_body_util::BodyExt;
use serde_json::Value;
use shipyard_api::models::MASKED_ENV_VALUE;
use shipyard_api::store::{MemoryProjectStore, ProjectStore};
use shipyard_api::{AppState, create_app};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

async fn response_json(body: Body) -> Value {
    let bytes = body.collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

async fn create_test_project(app: &axum::Router, name: &str) -> Uuid {
    let payload = serde_json::json!({
        "name": name,
        "repo_url": format!("https://github.com/example/{name}")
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
    Uuid::parse_str(json["id"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn test_env_vars_upsert_get_masked_isolation_and_delete() {
    let store = Arc::new(MemoryProjectStore::new());
    let app = create_app(AppState::with_store(store.clone()));

    let project_a = create_test_project(&app, "service-a").await;
    let project_b = create_test_project(&app, "service-b").await;

    // 1. PUT /projects/{id}/env defaults to "production" and returns masked values
    let put_prod = serde_json::json!({
        "variables": {
            "DATABASE_URL": "postgres://secret:pass@db.internal/app",
            "API_TOKEN": "super-secret-token-123",
            "EMPTY_FLAG": ""
        }
    });
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{project_a}/env"))
                .method("PUT")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(put_prod.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let raw_bytes = res.into_body().collect().await.unwrap().to_bytes();
    let raw_text = String::from_utf8(raw_bytes.to_vec()).unwrap();
    assert!(!raw_text.contains("super-secret-token-123"));
    assert!(!raw_text.contains("postgres://secret:pass"));
    let body: Value = serde_json::from_str(&raw_text).unwrap();
    assert_eq!(body["project_id"], project_a.to_string());
    assert_eq!(body["environment"], "production");
    let vars = body["variables"].as_array().unwrap();
    assert_eq!(vars.len(), 3);
    // Sorted alphabetically by key
    assert_eq!(vars[0]["key"], "API_TOKEN");
    assert_eq!(vars[0]["value"], MASKED_ENV_VALUE);
    assert_eq!(vars[1]["key"], "DATABASE_URL");
    assert_eq!(vars[1]["value"], MASKED_ENV_VALUE);
    assert_eq!(vars[2]["key"], "EMPTY_FLAG");
    assert_eq!(vars[2]["value"], "");

    // 2. PUT into "staging" environment for project A & "production" for project B
    let put_staging = serde_json::json!({
        "environment": "staging",
        "variables": {
            "API_TOKEN": "staging-secret-value"
        }
    });
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{project_a}/env"))
                .method("PUT")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(put_staging.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 3. GET /projects/{id}/env?environment=staging only returns staging vars
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{project_a}/env?environment=staging"))
                .method("GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let staging_body = response_json(res.into_body()).await;
    assert_eq!(staging_body["environment"], "staging");
    let staging_vars = staging_body["variables"].as_array().unwrap();
    assert_eq!(staging_vars.len(), 1);
    assert_eq!(staging_vars[0]["key"], "API_TOKEN");
    assert_eq!(staging_vars[0]["value"], MASKED_ENV_VALUE);

    // Project B has no leaked env vars from Project A
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{project_b}/env"))
                .method("GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let b_body = response_json(res.into_body()).await;
    assert_eq!(b_body["variables"].as_array().unwrap().len(), 0);

    // 4. Internal store still retains plaintext values for App Runner injection
    let internal_prod = store.list_env_vars(project_a, "production").await.unwrap();
    assert_eq!(internal_prod[0].key, "API_TOKEN");
    assert_eq!(internal_prod[0].value, "super-secret-token-123");

    // 5. Overwrite existing key in production
    let update_prod = serde_json::json!({
        "variables": {
            "API_TOKEN": "rotated-secret-456"
        }
    });
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{project_a}/env"))
                .method("PUT")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(update_prod.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let internal_after = store.list_env_vars(project_a, "production").await.unwrap();
    assert_eq!(internal_after[0].value, "rotated-secret-456");

    // 6. DELETE /projects/{id}/env/{key} deletes only in target environment
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{project_a}/env/API_TOKEN"))
                .method("DELETE")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    // Production now has 2 vars, staging still has 1
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{project_a}/env"))
                .method("GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let prod_after_delete = response_json(res.into_body()).await;
    assert_eq!(prod_after_delete["variables"].as_array().unwrap().len(), 2);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{project_a}/env?environment=staging"))
                .method("GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let staging_after_delete = response_json(res.into_body()).await;
    assert_eq!(
        staging_after_delete["variables"].as_array().unwrap().len(),
        1
    );

    // Deleting missing key returns 404
    let res = app
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{project_a}/env/API_TOKEN"))
                .method("DELETE")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_env_vars_validation_and_not_found() {
    let app = create_app(AppState::in_memory());
    let project_id = create_test_project(&app, "validated-app").await;

    // Empty variables map -> 400
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{project_id}/env"))
                .method("PUT")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"variables":{}}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    // Invalid keys -> 400
    for bad_key in ["123BAD", "FOO=BAR", "HAS SPACE"] {
        let payload = serde_json::json!({
            "variables": { bad_key: "val" }
        });
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/projects/{project_id}/env"))
                    .method("PUT")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    }

    // Empty environment query -> 400
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{project_id}/env?environment=%20%20"))
                .method("GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    // Unknown project -> 404
    let missing_id = Uuid::new_v4();
    let res = app
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{missing_id}/env"))
                .method("GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_env_vars_protected_by_api_key_guard() {
    let store = Arc::new(MemoryProjectStore::new());
    let state =
        AppState::with_store(store.clone()).with_api_key(Some("top-secret-key".to_string()));
    let app = create_app(state);

    let project_id = Uuid::new_v4();
    store
        .create_project(shipyard_api::models::Project {
            id: project_id,
            name: "guarded-app".to_string(),
            repo_url: "https://github.com/example/guarded-app".to_string(),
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
        })
        .await
        .unwrap();

    // Unauthenticated PUT / GET / DELETE return 401
    for (method, uri, body) in [
        (
            "PUT",
            format!("/projects/{project_id}/env"),
            Body::from(r#"{"variables":{"FOO":"bar"}}"#),
        ),
        ("GET", format!("/projects/{project_id}/env"), Body::empty()),
        (
            "DELETE",
            format!("/projects/{project_id}/env/FOO"),
            Body::empty(),
        ),
    ] {
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .method(method)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(body)
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    // Valid Bearer token succeeds
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{project_id}/env"))
                .method("PUT")
                .header(header::AUTHORIZATION, "Bearer top-secret-key")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"variables":{"FOO":"bar"}}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{project_id}/env"))
                .method("GET")
                .header(header::AUTHORIZATION, "Bearer top-secret-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = app
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{project_id}/env/FOO"))
                .method("DELETE")
                .header(header::AUTHORIZATION, "Bearer top-secret-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
}
