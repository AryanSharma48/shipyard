mod common;

use axum::{Json, Router, extract::Path as AxumPath, http::StatusCode, routing::get as axum_get};
use common::{
    delete_auth, get, get_auth, jwt_for, patch_json, patch_json_auth, post_json, post_json_auth,
    req_empty, req_json, response_json, send, spawn_router,
};
use serde_json::{Value, json};
use shipyard_api::adapter::ecs::format_app_url;
use shipyard_api::auth::OAuthConfig;
use shipyard_api::{AppState, create_app};
use uuid::Uuid;

const JWT_SECRET: &str = "phase1-test-jwt-secret";

fn jwt_app() -> Router {
    let state = AppState::in_memory().with_oauth_config(OAuthConfig {
        jwt_secret: Some(JWT_SECRET.to_string()),
        ..OAuthConfig::default()
    });
    create_app(state)
}

#[tokio::test]
async fn test_health_check() {
    let app = create_app(AppState::in_memory());
    let res = get(&app, "/health").await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = response_json(res).await;
    assert_eq!(body["status"], "ok");
    assert_eq!(body["service"], "shipyard-api");
}

#[tokio::test]
async fn test_create_list_get_and_validate_projects() {
    let app = create_app(AppState::in_memory());

    // Empty name -> 400
    let bad = post_json(
        &app,
        "/projects",
        json!({ "name": "   ", "repo_url": "https://github.com/example/backend" }),
    )
    .await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(bad).await["error"],
        "Project name cannot be empty"
    );

    // Default branch = main
    let created_res = post_json(
        &app,
        "/projects",
        json!({ "name": "my-service", "repo_url": "https://github.com/example/my-service" }),
    )
    .await;
    assert_eq!(created_res.status(), StatusCode::CREATED);
    let created = response_json(created_res).await;
    assert_eq!(created["name"], "my-service");
    assert_eq!(created["repo_url"], "https://github.com/example/my-service");
    assert_eq!(created["default_branch"], "main");
    assert!(created["created_at"].is_string());
    let project_id = created["id"].as_str().unwrap();

    // Custom branch
    let custom_res = post_json(
        &app,
        "/projects",
        json!({
            "name": "backend",
            "repo_url": "https://github.com/example/backend",
            "default_branch": "develop"
        }),
    )
    .await;
    assert_eq!(custom_res.status(), StatusCode::CREATED);
    assert_eq!(response_json(custom_res).await["default_branch"], "develop");

    // List, get by ID, and 404 for unknown ID
    let list_res = get(&app, "/projects").await;
    assert_eq!(list_res.status(), StatusCode::OK);
    assert_eq!(response_json(list_res).await.as_array().unwrap().len(), 2);

    let get_res = get(&app, &format!("/projects/{project_id}")).await;
    assert_eq!(get_res.status(), StatusCode::OK);
    assert_eq!(response_json(get_res).await["name"], "my-service");

    let missing = get(&app, &format!("/projects/{}", Uuid::new_v4())).await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert!(
        response_json(missing).await["error"]
            .as_str()
            .unwrap()
            .contains("not found")
    );
}

#[tokio::test]
async fn test_create_and_update_project_root_dir() {
    let app = create_app(AppState::in_memory());

    // Invalid traversal root_dir rejected
    assert_eq!(
        post_json(
            &app,
            "/projects",
            json!({
                "name": "bad-root",
                "repo_url": "https://github.com/example/monorepo",
                "root_dir": "../secrets"
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // Valid normalized root_dir stored
    let create_res = post_json(
        &app,
        "/projects",
        json!({
            "name": "online-buzzer",
            "repo_url": "https://github.com/AryanSharma48/Online-Buzzer",
            "root_dir": "./backend/"
        }),
    )
    .await;
    assert_eq!(create_res.status(), StatusCode::CREATED);
    let created = response_json(create_res).await;
    let project_id = created["id"].as_str().unwrap();
    assert_eq!(created["root_dir"], "backend");

    // PATCH updates root_dir and default_branch
    let patch_res = patch_json(
        &app,
        &format!("/projects/{project_id}"),
        json!({ "default_branch": "develop", "root_dir": "services/api" }),
    )
    .await;
    assert_eq!(patch_res.status(), StatusCode::OK);
    let patched = response_json(patch_res).await;
    assert_eq!(patched["default_branch"], "develop");
    assert_eq!(patched["root_dir"], "services/api");

    // PATCH with null clears root_dir back to repository root
    let clear_res = patch_json(
        &app,
        &format!("/projects/{project_id}"),
        json!({ "root_dir": null }),
    )
    .await;
    assert_eq!(clear_res.status(), StatusCode::OK);
    let cleared = response_json(clear_res).await;
    assert!(cleared["root_dir"].is_null());
    assert_eq!(cleared["default_branch"], "develop");
}

#[tokio::test]
async fn test_inspect_project_repo_endpoint() {
    async fn mock_repo_meta(AxumPath((_owner, _repo)): AxumPath<(String, String)>) -> Json<Value> {
        Json(json!({ "default_branch": "main" }))
    }
    async fn mock_repo_tree(
        AxumPath((_owner, repo, git_ref)): AxumPath<(String, String, String)>,
    ) -> Json<Value> {
        let paths: Vec<&str> = if repo == "Online-Buzzer" {
            vec![
                "README.md",
                "backend/app.py",
                "backend/requirements.txt",
                "frontend/package.json",
                "frontend/src/App.jsx",
            ]
        } else if git_ref == "release" {
            vec![
                "Dockerfile",
                "package.json",
                "pnpm-lock.yaml",
                "apps/worker/requirements.txt",
                "apps/worker/main.py",
            ]
        } else {
            vec!["README.md"]
        };
        let tree: Vec<Value> = paths
            .into_iter()
            .map(|p| json!({ "path": p, "type": "blob" }))
            .collect();
        Json(json!({ "tree": tree }))
    }

    let (gh_url, _gh) = spawn_router(
        Router::new()
            .route("/repos/{owner}/{repo}", axum_get(mock_repo_meta))
            .route(
                "/repos/{owner}/{repo}/git/trees/{git_ref}",
                axum_get(mock_repo_tree),
            ),
    )
    .await;
    let app = create_app(AppState::in_memory().with_github_config(gh_url));

    // 1. Auto-resolved default branch on monorepo
    let res1 = post_json(
        &app,
        "/projects/inspect",
        json!({ "repo_url": "https://github.com/AryanSharma48/Online-Buzzer" }),
    )
    .await;
    assert_eq!(res1.status(), StatusCode::OK);
    let body1 = response_json(res1).await;
    assert_eq!(body1["branch"], "main");
    assert_eq!(body1["root_has_dockerfile"], false);
    assert_eq!(body1["root_deployable"], false);
    assert_eq!(body1["needs_root_dir_selection"], true);
    assert!(body1["suggested_root_dir"].is_null());
    let dirs1 = body1["directories"].as_array().unwrap();
    assert_eq!(dirs1.len(), 2);
    assert_eq!(dirs1[0]["path"], "backend");
    assert_eq!(dirs1[0]["runtime"], "python");
    assert_eq!(dirs1[0]["deployable"], true);
    assert_eq!(dirs1[1]["path"], "frontend");
    assert_eq!(dirs1[1]["runtime"], "node");
    assert_eq!(dirs1[1]["deployable"], true);

    // 2. Explicit branch with root Dockerfile + lockfile
    let res2 = post_json(
        &app,
        "/projects/inspect",
        json!({ "repo_url": "https://github.com/acme/hybrid-repo", "branch": "release" }),
    )
    .await;
    assert_eq!(res2.status(), StatusCode::OK);
    let body2 = response_json(res2).await;
    assert_eq!(body2["branch"], "release");
    assert_eq!(body2["root_has_dockerfile"], true);
    assert_eq!(body2["root_lockfiles"], json!(["pnpm-lock.yaml"]));
    assert_eq!(body2["root_deployable"], true);
    assert_eq!(body2["suggested_root_dir"], ".");
}

#[tokio::test]
async fn test_project_ownership_isolation_and_github_id_tracking() {
    let app = jwt_app();
    let alice_jwt = jwt_for(101, "alice", JWT_SECRET);
    let bob_jwt = jwt_for(202, "bob", JWT_SECRET);

    let create_res = post_json_auth(
        &app,
        "/projects",
        json!({ "name": "alice-service", "repo_url": "https://github.com/alice/service" }),
        &alice_jwt,
    )
    .await;
    assert_eq!(create_res.status(), StatusCode::CREATED);
    let created = response_json(create_res).await;
    assert_eq!(created["owner_username"], "alice");
    let project_id = created["id"].as_str().unwrap();

    // Alice sees it; Bob sees empty list
    assert_eq!(
        response_json(get_auth(&app, "/projects", &alice_jwt).await)
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        response_json(get_auth(&app, "/projects", &bob_jwt).await)
            .await
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // Bob cannot GET, PATCH, DELETE, or read builds/env/logs on Alice's project
    for (method, uri, body) in [
        ("GET", format!("/projects/{project_id}"), None),
        (
            "PATCH",
            format!("/projects/{project_id}"),
            Some(json!({ "default_branch": "dev" })),
        ),
        ("DELETE", format!("/projects/{project_id}"), None),
        ("GET", format!("/projects/{project_id}/builds"), None),
        ("GET", format!("/projects/{project_id}/env"), None),
        ("GET", format!("/projects/{project_id}/logs"), None),
    ] {
        let req = match body {
            Some(b) => req_json(method, &uri, b, Some(&bob_jwt)),
            None => req_empty(method, &uri, Some(&bob_jwt)),
        };
        assert_eq!(
            send(&app, req).await.status(),
            StatusCode::NOT_FOUND,
            "{method} should return 404 for non-owner"
        );
    }

    // GitHub username rename keeps the same immutable id; impostor taking old username is blocked
    let renamed_jwt = jwt_for(101, "alice-renamed", JWT_SECRET);
    assert_eq!(
        response_json(get_auth(&app, "/projects", &renamed_jwt).await)
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let impostor_jwt = jwt_for(202, "alice", JWT_SECRET);
    assert_eq!(
        get_auth(&app, &format!("/projects/{project_id}"), &impostor_jwt)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn test_slug_auto_suffix_rename_collision_duplicate_repo_and_delete() {
    let app = jwt_app();
    let alice_jwt = jwt_for(101, "alice", JWT_SECRET);
    let bob_jwt = jwt_for(202, "bob", JWT_SECRET);

    let first = response_json(
        post_json_auth(
            &app,
            "/projects",
            json!({ "name": "my-api", "repo_url": "https://github.com/alice/my-api" }),
            &alice_jwt,
        )
        .await,
    )
    .await;
    assert_eq!(first["name"], "my-api");

    // Duplicate repo (.git variant) is rejected with 409
    assert_eq!(
        post_json_auth(
            &app,
            "/projects",
            json!({ "name": "my-api-copy", "repo_url": "https://github.com/alice/my-api.git" }),
            &bob_jwt,
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // Same name on a different repo gets auto-suffixed (-xxxx)
    let second_res = post_json_auth(
        &app,
        "/projects",
        json!({ "name": "my-api", "repo_url": "https://github.com/bob/my-api" }),
        &bob_jwt,
    )
    .await;
    assert_eq!(second_res.status(), StatusCode::CREATED);
    let second_name = response_json(second_res).await["name"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(second_name, "my-api");
    assert!(second_name.starts_with("my-api-"));
    assert_eq!(second_name.len(), "my-api-".len() + 4);

    // Rename collision returns 409; unique rename succeeds; DELETE removes project
    let b_res = post_json_auth(
        &app,
        "/projects",
        json!({ "name": "other-api", "repo_url": "https://github.com/alice/api-b" }),
        &alice_jwt,
    )
    .await;
    assert_eq!(b_res.status(), StatusCode::CREATED);
    let id_b = response_json(b_res).await["id"]
        .as_str()
        .unwrap()
        .to_string();

    let collide = patch_json_auth(
        &app,
        &format!("/projects/{id_b}"),
        json!({ "name": "My Api" }),
        &alice_jwt,
    )
    .await;
    assert_eq!(collide.status(), StatusCode::CONFLICT);
    assert!(
        response_json(collide).await["error"]
            .as_str()
            .unwrap()
            .contains("not available")
    );

    let renamed = patch_json_auth(
        &app,
        &format!("/projects/{id_b}"),
        json!({ "name": "my-api-v2" }),
        &alice_jwt,
    )
    .await;
    assert_eq!(renamed.status(), StatusCode::OK);
    assert_eq!(response_json(renamed).await["name"], "my-api-v2");

    assert_eq!(
        delete_auth(&app, &format!("/projects/{id_b}"), &alice_jwt)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        get_auth(&app, &format!("/projects/{id_b}"), &alice_jwt)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn test_reserved_project_slugs_rejected_and_subdomain_url_formatted() {
    assert_eq!(
        format_app_url(
            "https://api.shipyardcloud.site",
            Some("shipyardcloud.site"),
            "app1"
        ),
        "https://app1.shipyardcloud.site/"
    );
    assert_eq!(
        format_app_url("http://127.0.0.1:3000", None, "app1"),
        "http://127.0.0.1:3000/apps/app1/"
    );

    let app = create_app(AppState::in_memory());

    assert_eq!(
        post_json(
            &app,
            "/projects",
            json!({ "name": "API", "repo_url": "https://github.com/acme/api" }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    let created = response_json(
        post_json(
            &app,
            "/projects",
            json!({ "name": "my-service", "repo_url": "https://github.com/acme/my-service" }),
        )
        .await,
    )
    .await;
    let id = created["id"].as_str().unwrap();
    assert_eq!(
        patch_json(&app, &format!("/projects/{id}"), json!({ "name": "www" }))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn test_github_installation_status_when_unconfigured() {
    let app = create_app(AppState::in_memory());
    let res = get(&app, "/github/installation").await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = response_json(res).await;
    assert_eq!(body["configured"], false);
    assert_eq!(body["installed"], false);
    assert_eq!(body["repositories"], json!([]));
}
