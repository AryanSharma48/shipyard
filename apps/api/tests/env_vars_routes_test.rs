mod common;

use axum::http::StatusCode;
use common::{
    create_project_api, delete, delete_auth, get, get_auth, make_project, put_json, put_json_auth,
    response_json,
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use shipyard_api::builder::codebuild::{
    expand_frontend_env_placeholders, is_safe_static_build_env_key,
};
use shipyard_api::models::{BuildTarget, MASKED_ENV_VALUE};
use shipyard_api::store::{MemoryProjectStore, ProjectStore};
use shipyard_api::{AppState, create_app};
use std::sync::Arc;
use uuid::Uuid;

async fn create_named_project(app: &axum::Router, name: &str, mode: Option<&str>) -> Uuid {
    let mut payload = json!({
        "name": name,
        "repo_url": format!("https://github.com/example/{name}")
    });
    if let Some(m) = mode {
        payload["project_mode"] = json!(m);
    }
    let created = create_project_api(app, payload).await;
    Uuid::parse_str(created["id"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn test_env_vars_upsert_get_masked_isolation_and_delete() {
    let store = Arc::new(MemoryProjectStore::new());
    let app = create_app(AppState::with_store(store.clone()));

    let project_a = create_named_project(&app, "service-a", None).await;
    let project_b = create_named_project(&app, "service-b", None).await;

    // 1. PUT defaults to "production" and masks values in raw HTTP body
    let res = put_json(
        &app,
        &format!("/projects/{project_a}/env"),
        json!({
            "variables": {
                "DATABASE_URL": "postgres://secret:pass@db.internal/app",
                "API_TOKEN": "super-secret-token-123",
                "EMPTY_FLAG": ""
            }
        }),
    )
    .await;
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
    assert_eq!(vars[0]["key"], "API_TOKEN");
    assert_eq!(vars[0]["value"], MASKED_ENV_VALUE);
    assert_eq!(vars[1]["key"], "DATABASE_URL");
    assert_eq!(vars[1]["value"], MASKED_ENV_VALUE);
    assert_eq!(vars[2]["key"], "EMPTY_FLAG");
    assert_eq!(vars[2]["value"], "");

    // 2. Staging isolation & cross-project isolation
    let res = put_json(
        &app,
        &format!("/projects/{project_a}/env"),
        json!({ "environment": "staging", "variables": { "API_TOKEN": "staging-secret-value" } }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);

    let staging = response_json(
        get(
            &app,
            &format!("/projects/{project_a}/env?environment=staging"),
        )
        .await,
    )
    .await;
    assert_eq!(staging["environment"], "staging");
    assert_eq!(staging["variables"].as_array().unwrap().len(), 1);
    assert_eq!(staging["variables"][0]["key"], "API_TOKEN");
    assert_eq!(staging["variables"][0]["value"], MASKED_ENV_VALUE);

    let b_body = response_json(get(&app, &format!("/projects/{project_b}/env")).await).await;
    assert_eq!(b_body["variables"].as_array().unwrap().len(), 0);

    // 3. Internal store retains plaintext and supports rotation
    let internal_prod = store.list_env_vars(project_a, "production").await.unwrap();
    assert_eq!(internal_prod[0].key, "API_TOKEN");
    assert_eq!(internal_prod[0].value, "super-secret-token-123");

    let res = put_json(
        &app,
        &format!("/projects/{project_a}/env"),
        json!({ "variables": { "API_TOKEN": "rotated-secret-456" } }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        store.list_env_vars(project_a, "production").await.unwrap()[0].value,
        "rotated-secret-456"
    );

    // 4. DELETE removes only in target environment; second delete returns 404
    assert_eq!(
        delete(&app, &format!("/projects/{project_a}/env/API_TOKEN"))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        response_json(get(&app, &format!("/projects/{project_a}/env")).await).await["variables"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        response_json(
            get(
                &app,
                &format!("/projects/{project_a}/env?environment=staging")
            )
            .await
        )
        .await["variables"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        delete(&app, &format!("/projects/{project_a}/env/API_TOKEN"))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn test_env_vars_validation_and_not_found() {
    let app = create_app(AppState::in_memory());
    let project_id = create_named_project(&app, "validated-app", None).await;

    assert_eq!(
        put_json(
            &app,
            &format!("/projects/{project_id}/env"),
            json!({ "variables": {} })
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    for bad_key in ["123BAD", "FOO=BAR", "HAS SPACE"] {
        assert_eq!(
            put_json(
                &app,
                &format!("/projects/{project_id}/env"),
                json!({ "variables": { bad_key: "val" } }),
            )
            .await
            .status(),
            StatusCode::BAD_REQUEST
        );
    }

    assert_eq!(
        get(
            &app,
            &format!("/projects/{project_id}/env?environment=%20%20")
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        get(&app, &format!("/projects/{}/env", Uuid::new_v4()))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn test_env_vars_protected_by_api_key_guard() {
    let store = Arc::new(MemoryProjectStore::new());
    let app = create_app(
        AppState::with_store(store.clone()).with_api_key(Some("top-secret-key".to_string())),
    );
    let project = store
        .create_project(make_project(
            "guarded-app",
            "https://github.com/example/guarded-app",
        ))
        .await
        .unwrap();
    let base = format!("/projects/{}/env", project.id);

    // Unauthenticated PUT / GET / DELETE return 401
    assert_eq!(
        put_json(&app, &base, json!({ "variables": { "FOO": "bar" } }))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(get(&app, &base).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        delete(&app, &format!("{base}/FOO")).await.status(),
        StatusCode::UNAUTHORIZED
    );

    // Valid Bearer token succeeds
    assert_eq!(
        put_json_auth(
            &app,
            &base,
            json!({ "variables": { "FOO": "bar" } }),
            "top-secret-key"
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        get_auth(&app, &base, "top-secret-key").await.status(),
        StatusCode::OK
    );
    assert_eq!(
        delete_auth(&app, &format!("{base}/FOO"), "top-secret-key")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn test_fullstack_and_static_env_var_target_isolation_and_placeholders() {
    let store = Arc::new(MemoryProjectStore::new());
    let app = create_app(AppState::with_store(store.clone()));

    let fs_id = create_named_project(&app, "fs-isolated", Some("fullstack")).await;
    let static_id = create_named_project(&app, "static-isolated", Some("static")).await;
    let backend_id = create_named_project(&app, "backend-isolated", Some("backend")).await;

    // Static defaults to frontend and rejects backend; backend rejects frontend
    let static_put = put_json(
        &app,
        &format!("/projects/{static_id}/env"),
        json!({ "variables": { "CUSTOM_API": "${SHIPYARD_APP_URL}" } }),
    )
    .await;
    assert_eq!(static_put.status(), StatusCode::OK);
    assert_eq!(response_json(static_put).await["target"], "frontend");

    assert_eq!(
        get(&app, &format!("/projects/{static_id}/env?target=backend"))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        put_json(
            &app,
            &format!("/projects/{backend_id}/env"),
            json!({ "target": "frontend", "variables": { "VITE_X": "1" } }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // Fullstack isolates frontend vs backend vars completely
    assert_eq!(
        put_json(
            &app,
            &format!("/projects/{fs_id}/env"),
            json!({
                "target": "frontend",
                "variables": { "VITE_BACKEND_URL": "${SHIPYARD_APP_URL}", "SHARED_NAME": "fe-val" }
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        put_json(
            &app,
            &format!("/projects/{fs_id}/env"),
            json!({
                "target": "backend",
                "variables": { "DATABASE_URL": "postgres://db", "SHARED_NAME": "be-val" }
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let ecs_vars = store.list_env_vars(fs_id, "production").await.unwrap();
    assert_eq!(ecs_vars.len(), 2);
    assert!(ecs_vars.iter().all(|v| v.key != "VITE_BACKEND_URL"));
    assert_eq!(
        ecs_vars
            .iter()
            .find(|v| v.key == "SHARED_NAME")
            .unwrap()
            .value,
        "be-val"
    );

    let fe_vars = store
        .list_env_vars_for_target(fs_id, "production", BuildTarget::Frontend)
        .await
        .unwrap();
    assert_eq!(fe_vars.len(), 2);
    assert!(fe_vars.iter().all(|v| v.key != "DATABASE_URL"));

    assert_eq!(
        delete(
            &app,
            &format!("/projects/{fs_id}/env/SHARED_NAME?target=frontend")
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        store
            .list_env_vars(fs_id, "production")
            .await
            .unwrap()
            .len(),
        2
    );

    assert_eq!(
        expand_frontend_env_placeholders(
            "${SHIPYARD_API_URL}|${SHIPYARD_APP_URL}|${SHIPYARD_BACKEND_URL}",
            "https://buzzer.shipyardcloud.site",
            "https://buzzer.shipyardcloud.site/api"
        ),
        "https://buzzer.shipyardcloud.site/api|https://buzzer.shipyardcloud.site|https://buzzer.shipyardcloud.site/api"
    );
    for safe in ["VITE_BACKEND_URL", "NEXT_PUBLIC_API"] {
        assert!(is_safe_static_build_env_key(safe));
    }
    for blocked in [
        "R2_STAGING_PUT_URL",
        "SHIPYARD_INSTALL_CMD",
        "AWS_SECRET_ACCESS_KEY",
        "LD_PRELOAD",
    ] {
        assert!(!is_safe_static_build_env_key(blocked));
    }
}
