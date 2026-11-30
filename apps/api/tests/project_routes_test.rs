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

    let state = AppState::in_memory().with_github_config(format!("http://{addr}"), None);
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
