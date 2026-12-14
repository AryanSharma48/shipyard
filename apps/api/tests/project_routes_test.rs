use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use http_body_util::BodyExt;
use serde_json::Value;
use shipyard_api::{AppState, create_app};
use tower::ServiceExt;
use uuid::Uuid;

async fn response_json(body: Body) -> Value {
    let bytes = body.collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn test_health_check() {
    let app = create_app(AppState::in_memory());

    let req = Request::builder()
        .uri("/health")
        .method("GET")
        .body(Body::empty())
        .unwrap();

    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let json = response_json(res.into_body()).await;
    assert_eq!(json["status"], "ok");
    assert_eq!(json["service"], "shipyard-api");
}

#[tokio::test]
async fn test_create_project_success() {
    let app = create_app(AppState::in_memory());

    let payload = serde_json::json!({
        "name": "my-service",
        "repo_url": "https://github.com/example/my-service"
    });

    let req = Request::builder()
        .uri("/projects")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();

    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);

    let json = response_json(res.into_body()).await;
    assert_eq!(json["name"], "my-service");
    assert_eq!(json["repo_url"], "https://github.com/example/my-service");
    assert_eq!(json["default_branch"], "main");
    assert!(json["id"].is_string());
    assert!(json["created_at"].is_string());
}

#[tokio::test]
async fn test_create_project_custom_branch() {
    let app = create_app(AppState::in_memory());

    let payload = serde_json::json!({
        "name": "backend",
        "repo_url": "https://github.com/example/backend",
        "default_branch": "develop"
    });

    let req = Request::builder()
        .uri("/projects")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();

    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);

    let json = response_json(res.into_body()).await;
    assert_eq!(json["default_branch"], "develop");
}

#[tokio::test]
async fn test_create_project_validation_failure() {
    let app = create_app(AppState::in_memory());

    // Empty name
    let payload = serde_json::json!({
        "name": "   ",
        "repo_url": "https://github.com/example/backend"
    });

    let req = Request::builder()
        .uri("/projects")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();

    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let json = response_json(res.into_body()).await;
    assert_eq!(json["error"], "Project name cannot be empty");
}

#[tokio::test]
async fn test_list_and_get_project() {
    let app = create_app(AppState::in_memory());

    // 1. Create a project
    let payload = serde_json::json!({
        "name": "api-gateway",
        "repo_url": "https://github.com/example/gateway"
    });

    let create_req = Request::builder()
        .uri("/projects")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();

    let create_res = app.clone().oneshot(create_req).await.unwrap();
    assert_eq!(create_res.status(), StatusCode::CREATED);

    let created_json = response_json(create_res.into_body()).await;
    let project_id = created_json["id"].as_str().unwrap();

    // 2. List projects
    let list_req = Request::builder()
        .uri("/projects")
        .method("GET")
        .body(Body::empty())
        .unwrap();

    let list_res = app.clone().oneshot(list_req).await.unwrap();
    assert_eq!(list_res.status(), StatusCode::OK);

    let list_json = response_json(list_res.into_body()).await;
    let projects = list_json.as_array().unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0]["id"], project_id);

    // 3. Get single project by ID
    let get_req = Request::builder()
        .uri(format!("/projects/{project_id}"))
        .method("GET")
        .body(Body::empty())
        .unwrap();

    let get_res = app.clone().oneshot(get_req).await.unwrap();
    assert_eq!(get_res.status(), StatusCode::OK);

    let get_json = response_json(get_res.into_body()).await;
    assert_eq!(get_json["name"], "api-gateway");

    // 4. Get non-existent project
    let non_existent_id = Uuid::new_v4();
    let not_found_req = Request::builder()
        .uri(format!("/projects/{non_existent_id}"))
        .method("GET")
        .body(Body::empty())
        .unwrap();

    let not_found_res = app.oneshot(not_found_req).await.unwrap();
    assert_eq!(not_found_res.status(), StatusCode::NOT_FOUND);

    let not_found_json = response_json(not_found_res.into_body()).await;
    assert!(
        not_found_json["error"]
            .as_str()
            .unwrap()
            .contains("not found")
    );
}

#[tokio::test]
async fn test_create_and_update_project_root_dir() {
    let app = create_app(AppState::in_memory());

    // Invalid traversal root_dir rejected
    let bad_payload = serde_json::json!({
        "name": "bad-root",
        "repo_url": "https://github.com/example/monorepo",
        "root_dir": "../secrets"
    });
    let bad_req = Request::builder()
        .uri("/projects")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(bad_payload.to_string()))
        .unwrap();
    let bad_res = app.clone().oneshot(bad_req).await.unwrap();
    assert_eq!(bad_res.status(), StatusCode::BAD_REQUEST);

    // Valid normalized root_dir stored
    let payload = serde_json::json!({
        "name": "online-buzzer",
        "repo_url": "https://github.com/AryanSharma48/Online-Buzzer",
        "root_dir": "./backend/"
    });
    let create_req = Request::builder()
        .uri("/projects")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();
    let create_res = app.clone().oneshot(create_req).await.unwrap();
    assert_eq!(create_res.status(), StatusCode::CREATED);
    let created = response_json(create_res.into_body()).await;
    let project_id = created["id"].as_str().unwrap();
    assert_eq!(created["root_dir"], "backend");

    // PATCH updates root_dir and default_branch
    let patch_req = Request::builder()
        .uri(format!("/projects/{project_id}"))
        .method("PATCH")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::json!({
                "default_branch": "develop",
                "root_dir": "services/api"
            })
            .to_string(),
        ))
        .unwrap();
    let patch_res = app.clone().oneshot(patch_req).await.unwrap();
    assert_eq!(patch_res.status(), StatusCode::OK);
    let patched = response_json(patch_res.into_body()).await;
    assert_eq!(patched["default_branch"], "develop");
    assert_eq!(patched["root_dir"], "services/api");

    // PATCH with null clears root_dir back to repository root
    let clear_req = Request::builder()
        .uri(format!("/projects/{project_id}"))
        .method("PATCH")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::json!({ "root_dir": null }).to_string(),
        ))
        .unwrap();
    let clear_res = app.clone().oneshot(clear_req).await.unwrap();
    assert_eq!(clear_res.status(), StatusCode::OK);
    let cleared = response_json(clear_res.into_body()).await;
    assert!(cleared["root_dir"].is_null());
    assert_eq!(cleared["default_branch"], "develop");
}

#[tokio::test]
async fn test_inspect_project_repo_endpoint() {
    use axum::{Json, Router, extract::Path as AxumPath, routing::get};
    use tokio::net::TcpListener;

    async fn mock_repo_meta(AxumPath((_owner, _repo)): AxumPath<(String, String)>) -> Json<Value> {
        Json(serde_json::json!({ "default_branch": "main" }))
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
            .map(|p| serde_json::json!({ "path": p, "type": "blob" }))
            .collect();
        Json(serde_json::json!({ "tree": tree }))
    }

    let gh_router = Router::new()
        .route("/repos/{owner}/{repo}", get(mock_repo_meta))
        .route(
            "/repos/{owner}/{repo}/git/trees/{git_ref}",
            get(mock_repo_tree),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, gh_router).await.unwrap();
    });

    let state = AppState::in_memory().with_github_config(format!("http://{addr}"));
    let app = create_app(state);

    // 1. Auto-resolved default branch on Online-Buzzer monorepo
    let req1 = Request::builder()
        .uri("/projects/inspect")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::json!({
                "repo_url": "https://github.com/AryanSharma48/Online-Buzzer"
            })
            .to_string(),
        ))
        .unwrap();
    let res1 = app.clone().oneshot(req1).await.unwrap();
    assert_eq!(res1.status(), StatusCode::OK);
    let body1 = response_json(res1.into_body()).await;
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

    // 2. Explicit branch with root Dockerfile + lockfile + subdirectory
    let req2 = Request::builder()
        .uri("/projects/inspect")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::json!({
                "repo_url": "https://github.com/acme/hybrid-repo",
                "branch": "release"
            })
            .to_string(),
        ))
        .unwrap();
    let res2 = app.oneshot(req2).await.unwrap();
    assert_eq!(res2.status(), StatusCode::OK);
    let body2 = response_json(res2.into_body()).await;
    assert_eq!(body2["branch"], "release");
    assert_eq!(body2["root_has_dockerfile"], true);
    assert_eq!(
        body2["root_lockfiles"],
        serde_json::json!(["pnpm-lock.yaml"])
    );
    assert_eq!(body2["root_deployable"], true);
    assert_eq!(body2["suggested_root_dir"], ".");
}

fn jwt_for_user(username: &str, github_id: i64, secret: &str) -> String {
    use shipyard_api::auth::{AuthUser, sign_jwt};
    let user = AuthUser {
        github_id,
        username: username.to_string(),
        avatar_url: None,
        email: None,
    };
    sign_jwt(&user, secret, 3600).unwrap()
}

fn jwt_app() -> (axum::Router, &'static str) {
    use shipyard_api::auth::OAuthConfig;
    let secret = "phase1-test-jwt-secret";
    let state = AppState::in_memory().with_oauth_config(OAuthConfig {
        jwt_secret: Some(secret.to_string()),
        ..OAuthConfig::default()
    });
    (create_app(state), secret)
}

#[tokio::test]
async fn test_project_ownership_isolation_across_users() {
    let (app, secret) = jwt_app();
    let alice_jwt = jwt_for_user("alice", 101, secret);
    let bob_jwt = jwt_for_user("bob", 202, secret);

    // Alice creates a project
    let create_req = Request::builder()
        .uri("/projects")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {alice_jwt}"))
        .body(Body::from(
            serde_json::json!({
                "name": "alice-service",
                "repo_url": "https://github.com/alice/service"
            })
            .to_string(),
        ))
        .unwrap();
    let create_res = app.clone().oneshot(create_req).await.unwrap();
    assert_eq!(create_res.status(), StatusCode::CREATED);
    let created = response_json(create_res.into_body()).await;
    assert_eq!(created["owner_username"], "alice");
    let project_id = created["id"].as_str().unwrap();

    // Alice sees it in GET /projects; Bob sees an empty list
    let alice_list = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects")
                .header(header::AUTHORIZATION, format!("Bearer {alice_jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(alice_list.status(), StatusCode::OK);
    let alice_items = response_json(alice_list.into_body()).await;
    assert_eq!(alice_items.as_array().unwrap().len(), 1);

    let bob_list = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects")
                .header(header::AUTHORIZATION, format!("Bearer {bob_jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bob_list.status(), StatusCode::OK);
    let bob_items = response_json(bob_list.into_body()).await;
    assert_eq!(bob_items.as_array().unwrap().len(), 0);

    // Bob cannot GET, PATCH, DELETE, or inspect builds/env/logs on Alice's project
    for (method, uri, body) in [
        ("GET", format!("/projects/{project_id}"), None),
        (
            "PATCH",
            format!("/projects/{project_id}"),
            Some(r#"{"default_branch":"dev"}"#),
        ),
        ("DELETE", format!("/projects/{project_id}"), None),
        ("GET", format!("/projects/{project_id}/builds"), None),
        ("GET", format!("/projects/{project_id}/env"), None),
        ("GET", format!("/projects/{project_id}/logs"), None),
    ] {
        let mut builder = Request::builder()
            .uri(uri)
            .method(method)
            .header(header::AUTHORIZATION, format!("Bearer {bob_jwt}"));
        let req = if let Some(json_body) = body {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            builder.body(Body::from(json_body)).unwrap()
        } else {
            builder.body(Body::empty()).unwrap()
        };
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(
            res.status(),
            StatusCode::NOT_FOUND,
            "{method} should return 404 for non-owner"
        );
    }
}

#[tokio::test]
async fn test_create_project_auto_suffixes_duplicate_url_slug() {
    let (app, secret) = jwt_app();
    let alice_jwt = jwt_for_user("alice", 101, secret);
    let bob_jwt = jwt_for_user("bob", 202, secret);

    let first_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {alice_jwt}"))
                .body(Body::from(
                    serde_json::json!({
                        "name": "my-api",
                        "repo_url": "https://github.com/alice/my-api"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first_res.status(), StatusCode::CREATED);
    let first = response_json(first_res.into_body()).await;
    assert_eq!(first["name"], "my-api");

    // Bob creates a project with the same name -> auto-suffixed to avoid /apps/my-api collision
    let second_res = app
        .oneshot(
            Request::builder()
                .uri("/projects")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {bob_jwt}"))
                .body(Body::from(
                    serde_json::json!({
                        "name": "my-api",
                        "repo_url": "https://github.com/bob/my-api"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(second_res.status(), StatusCode::CREATED);
    let second = response_json(second_res.into_body()).await;
    let second_name = second["name"].as_str().unwrap();
    assert_ne!(second_name, "my-api");
    assert!(second_name.starts_with("my-api-"));
    assert_eq!(second_name.len(), "my-api-".len() + 4);
}

#[tokio::test]
async fn test_rename_project_rejects_url_collision_and_allows_unique_rename() {
    let (app, secret) = jwt_app();
    let alice_jwt = jwt_for_user("alice", 101, secret);

    let res_a = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {alice_jwt}"))
                .body(Body::from(
                    serde_json::json!({
                        "name": "my-api",
                        "repo_url": "https://github.com/alice/api-a"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res_a.status(), StatusCode::CREATED);

    let res_b = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {alice_jwt}"))
                .body(Body::from(
                    serde_json::json!({
                        "name": "other-api",
                        "repo_url": "https://github.com/alice/api-b"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res_b.status(), StatusCode::CREATED);
    let proj_b = response_json(res_b.into_body()).await;
    let id_b = proj_b["id"].as_str().unwrap();

    // Renaming Project B to "My Api" collides with /apps/my-api -> 409 Conflict
    let collide_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{id_b}"))
                .method("PATCH")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {alice_jwt}"))
                .body(Body::from(
                    serde_json::json!({ "name": "My Api" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(collide_res.status(), StatusCode::CONFLICT);
    let collide_body = response_json(collide_res.into_body()).await;
    assert!(
        collide_body["error"]
            .as_str()
            .unwrap()
            .contains("not available")
    );

    // Renaming Project B to a unique name succeeds
    let rename_res = app
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{id_b}"))
                .method("PATCH")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {alice_jwt}"))
                .body(Body::from(
                    serde_json::json!({ "name": "my-api-v2" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rename_res.status(), StatusCode::OK);
    let renamed = response_json(rename_res.into_body()).await;
    assert_eq!(renamed["name"], "my-api-v2");
}

#[tokio::test]
async fn test_delete_project_removes_project() {
    let (app, secret) = jwt_app();
    let alice_jwt = jwt_for_user("alice", 101, secret);

    let create_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {alice_jwt}"))
                .body(Body::from(
                    serde_json::json!({
                        "name": "temp-app",
                        "repo_url": "https://github.com/alice/temp-app"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_res.status(), StatusCode::CREATED);
    let created = response_json(create_res.into_body()).await;
    let id = created["id"].as_str().unwrap();

    let del_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{id}"))
                .method("DELETE")
                .header(header::AUTHORIZATION, format!("Bearer {alice_jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_res.status(), StatusCode::NO_CONTENT);

    let get_res = app
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{id}"))
                .header(header::AUTHORIZATION, format!("Bearer {alice_jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_ownership_follows_github_id_not_username() {
    let (app, secret) = jwt_app();

    let create_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", jwt_for_user("alice", 101, secret)),
                )
                .body(Body::from(
                    serde_json::json!({
                        "name": "owned-app",
                        "repo_url": "https://github.com/alice/owned-app"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_res.status(), StatusCode::CREATED);
    let project_id = response_json(create_res.into_body()).await["id"]
        .as_str()
        .unwrap()
        .to_string();

    // A GitHub rename keeps the same immutable id, so the project stays accessible.
    let renamed_jwt = jwt_for_user("alice-renamed", 101, secret);
    let renamed_list = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects")
                .header(header::AUTHORIZATION, format!("Bearer {renamed_jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(renamed_list.status(), StatusCode::OK);
    assert_eq!(
        response_json(renamed_list.into_body())
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Somebody who later takes the old username must not inherit the project.
    let impostor_jwt = jwt_for_user("alice", 202, secret);
    let impostor_get = app
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{project_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {impostor_jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(impostor_get.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_duplicate_repository_is_rejected() {
    let (app, secret) = jwt_app();
    let alice_jwt = jwt_for_user("alice", 101, secret);
    let bob_jwt = jwt_for_user("bob", 202, secret);

    let first_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {alice_jwt}"))
                .body(Body::from(
                    serde_json::json!({
                        "name": "shared-api",
                        "repo_url": "https://github.com/alice/shared-api"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first_res.status(), StatusCode::CREATED);

    let second_res = app
        .oneshot(
            Request::builder()
                .uri("/projects")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {bob_jwt}"))
                .body(Body::from(
                    serde_json::json!({
                        "name": "shared-api-copy",
                        "repo_url": "https://github.com/alice/shared-api.git"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(second_res.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn test_reserved_project_slugs_rejected_and_subdomain_url_formatted() {
    use shipyard_api::adapter::ecs::format_app_url;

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

    // Reserved slug rejected on create
    let create_reserved = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "name": "API",
                        "repo_url": "https://github.com/acme/api"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_reserved.status(), StatusCode::BAD_REQUEST);

    // Reserved slug rejected on rename
    let created_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "name": "my-service",
                        "repo_url": "https://github.com/acme/my-service"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(created_res.status(), StatusCode::CREATED);
    let created = response_json(created_res.into_body()).await;
    let id = created["id"].as_str().unwrap();

    let rename_reserved = app
        .oneshot(
            Request::builder()
                .uri(format!("/projects/{id}"))
                .method("PATCH")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"name":"www"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rename_reserved.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_github_installation_status_when_unconfigured() {
    let app = create_app(AppState::in_memory());
    let res = app
        .oneshot(
            Request::builder()
                .uri("/github/installation")
                .method("GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = response_json(res.into_body()).await;
    assert_eq!(body["configured"], false);
    assert_eq!(body["installed"], false);
    assert_eq!(body["repositories"], serde_json::json!([]));
}
