mod common;

use axum::{
    Json, Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
    routing::{get as axum_get, post as axum_post},
};
use common::{
    get, get_auth, jwt_for, make_deployment, make_project, make_user, post_empty_auth, post_json,
    response_json, send, spawn_router,
};
use serde_json::json;
use shipyard_api::auth::{AuthUser, OAuthConfig, sign_jwt};
use shipyard_api::models::{AccessRequestStatus, DeploymentStatus, TargetType};
use shipyard_api::{AppState, create_app};

const JWT_SECRET: &str = "super-secret-jwt-key";

fn oauth_config(github_base: &str, allowlist: &str) -> OAuthConfig {
    OAuthConfig {
        github_client_id: Some("gh-client-123".to_string()),
        github_client_secret: Some("gh-secret-456".to_string()),
        allowed_github_username: Some(allowlist.to_string()),
        jwt_secret: Some(JWT_SECRET.to_string()),
        frontend_base_url: "http://localhost:5173".to_string(),
        github_oauth_base: github_base.to_string(),
    }
}

fn oauth_state() -> AppState {
    AppState::in_memory()
        .with_api_key(Some("test-api-key".to_string()))
        .with_oauth_config(oauth_config("https://github.com", "octocat"))
}

async fn spawn_mock_github(login: &'static str) -> String {
    let router = Router::new()
        .route(
            "/login/oauth/access_token",
            axum_post(|| async { Json(json!({ "access_token": "gho_test_token" })) }),
        )
        .route(
            "/user",
            axum_get(move || async move {
                Json(json!({
                    "id": 99,
                    "login": login,
                    "avatar_url": null,
                    "email": "user@example.com"
                }))
            }),
        );
    let (url, _handle) = spawn_router(router).await;
    url
}

async fn oauth_callback(app: &Router, state_nonce: &str) -> axum::response::Response {
    send(
        app,
        Request::builder()
            .uri(format!(
                "/oauth/github/callback?code=gh-code&state={state_nonce}"
            ))
            .header(
                header::COOKIE,
                format!("shipyard_oauth_state={state_nonce}"),
            )
            .body(Body::empty())
            .unwrap(),
    )
    .await
}

fn header_str(resp: &axum::response::Response, name: header::HeaderName) -> &str {
    resp.headers().get(name).unwrap().to_str().unwrap()
}

#[tokio::test]
async fn oauth_redirect_sets_state_cookie_and_redirects_to_github() {
    let app = create_app(oauth_state());
    let resp = get(&app, "/oauth/github").await;

    assert_eq!(resp.status(), StatusCode::TEMPORARY_REDIRECT);
    assert!(
        header_str(&resp, header::LOCATION)
            .starts_with("https://github.com/login/oauth/authorize?client_id=gh-client-123")
    );
    let cookie = header_str(&resp, header::SET_COOKIE);
    assert!(cookie.contains("shipyard_oauth_state="));
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("Path=/oauth/github"));
}

#[tokio::test]
async fn dual_auth_accepts_both_valid_jwt_and_api_key_and_rejects_invalid() {
    let app = create_app(oauth_state());
    let user = AuthUser {
        github_id: 42,
        username: "octocat".to_string(),
        avatar_url: Some("https://avatars.githubusercontent.com/u/42".to_string()),
        email: Some("octocat@github.com".to_string()),
    };
    let jwt = sign_jwt(&user, JWT_SECRET, 3600).unwrap();

    // 1. Valid JWT works on /auth/me and protected routes
    let me_resp = get_auth(&app, "/auth/me", &jwt).await;
    assert_eq!(me_resp.status(), StatusCode::OK);
    let returned: AuthUser = serde_json::from_value(response_json(me_resp).await).unwrap();
    assert_eq!(returned, user);
    assert_eq!(
        get_auth(&app, "/projects", &jwt).await.status(),
        StatusCode::OK
    );

    // 2. API key works; invalid token is rejected
    assert_eq!(
        get_auth(&app, "/projects", "test-api-key").await.status(),
        StatusCode::OK
    );
    assert_eq!(
        get_auth(&app, "/projects", "invalid.jwt.token")
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // 3. CORS preflight allows configured frontend origin
    let preflight = send(
        &app,
        Request::builder()
            .method(Method::OPTIONS)
            .uri("/projects")
            .header(header::ORIGIN, "http://localhost:5173")
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(preflight.status(), StatusCode::OK);
    assert_eq!(
        header_str(&preflight, header::ACCESS_CONTROL_ALLOW_ORIGIN),
        "http://localhost:5173"
    );
}

#[tokio::test]
async fn oauth_exchange_code_is_single_use() {
    let state = oauth_state();
    let user = AuthUser {
        email: Some("octocat@github.com".to_string()),
        ..make_user(42, "octocat")
    };
    let jwt = sign_jwt(&user, JWT_SECRET, 3600).unwrap();
    let code = state
        .auth_sessions
        .issue_exchange_code(jwt.clone(), user.clone());
    let app = create_app(state);

    let resp = post_json(&app, "/auth/exchange", json!({ "code": code })).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let parsed = response_json(resp).await;
    assert_eq!(parsed["token"], jwt);
    assert_eq!(parsed["user"]["username"], "octocat");

    // Reusing the same code fails
    assert_eq!(
        post_json(&app, "/auth/exchange", json!({ "code": code }))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn logout_revokes_jwt_jti() {
    let jwt = jwt_for(42, "octocat", JWT_SECRET);
    let app = create_app(oauth_state());

    assert_eq!(
        post_empty_auth(&app, "/auth/logout", &jwt).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        get_auth(&app, "/auth/me", &jwt).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get_auth(&app, "/projects", &jwt).await.status(),
        StatusCode::UNAUTHORIZED
    );
}

#[test]
fn verify_jwt_rejects_non_hs256_header() {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    let header_b64 = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
    let payload_b64 = URL_SAFE_NO_PAD.encode(
        r#"{"sub":"42","iss":"shipyard-cloud","aud":"shipyard-api","jti":"j1","github_id":42,"username":"octocat","avatar_url":null,"email":null,"iat":1,"exp":9999999999}"#,
    );
    let signing_input = format!("{header_b64}.{payload_b64}");
    let mut mac = Hmac::<Sha256>::new_from_slice(JWT_SECRET.as_bytes()).unwrap();
    mac.update(signing_input.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    let forged = format!("{signing_input}.{sig_b64}");

    assert!(shipyard_api::auth::verify_jwt(&forged, JWT_SECRET).is_err());
}

#[tokio::test]
async fn access_request_full_flow_submit_admin_approve_and_login() {
    let mock_base = spawn_mock_github("new-dev").await;
    let state = AppState::in_memory()
        .with_github_config(&mock_base)
        .with_oauth_config(oauth_config(&mock_base, "AryanSharma48, octocat"));
    let app = create_app(state);

    // 1. Unlisted user -> redirected to /403 with request_token and cleared CSRF state cookie
    let resp = oauth_callback(&app, "csrf-1").await;
    assert_eq!(resp.status(), StatusCode::TEMPORARY_REDIRECT);
    let location = header_str(&resp, header::LOCATION);
    assert!(
        location.starts_with(
            "http://localhost:5173/403?reason=not_allowed&user=new-dev&request_token="
        ),
        "unexpected redirect location: {location}"
    );
    assert!(header_str(&resp, header::SET_COOKIE).contains("Max-Age=0"));
    let request_token = location.split("request_token=").nth(1).unwrap().to_string();

    // 2. Submit access request with verified token; token is single-use
    assert_eq!(
        post_json(
            &app,
            "/access-requests",
            json!({ "request_token": request_token, "note": "Would love to try Shipyard" }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    assert_eq!(
        post_json(
            &app,
            "/access-requests",
            json!({ "request_token": request_token }),
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );

    // 3. Logging in again while pending redirects with status=pending
    let pending_resp = oauth_callback(&app, "csrf-2").await;
    assert_eq!(
        header_str(&pending_resp, header::LOCATION),
        "http://localhost:5173/403?reason=not_allowed&user=new-dev&status=pending"
    );

    // 4. Non-admin JWT is rejected from admin endpoints; admin lists & approves
    let non_admin_jwt = jwt_for(99, "new-dev", JWT_SECRET);
    assert_eq!(
        get_auth(&app, "/admin/access-requests", &non_admin_jwt)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    let admin_jwt = jwt_for(1, "AryanSharma48", JWT_SECRET);
    let list_resp = get_auth(&app, "/admin/access-requests", &admin_jwt).await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let items = response_json(list_resp).await;
    assert_eq!(items.as_array().unwrap().len(), 1);
    assert_eq!(items[0]["username"], "new-dev");
    assert_eq!(items[0]["status"], "pending");

    assert_eq!(
        post_empty_auth(&app, "/admin/access-requests/99/approve", &admin_jwt)
            .await
            .status(),
        StatusCode::OK
    );

    // 5. Approved user can log in and receives is_admin: false
    let login_resp = oauth_callback(&app, "csrf-3").await;
    assert_eq!(login_resp.status(), StatusCode::TEMPORARY_REDIRECT);
    let code = header_str(&login_resp, header::LOCATION)
        .strip_prefix("http://localhost:5173/auth/callback?code=")
        .expect("expected auth callback redirect")
        .to_string();

    let exchange = post_json(&app, "/auth/exchange", json!({ "code": code })).await;
    assert_eq!(exchange.status(), StatusCode::OK);
    let parsed = response_json(exchange).await;
    assert_eq!(parsed["user"]["username"], "new-dev");
    assert_eq!(parsed["user"]["is_admin"], false);
}

#[tokio::test]
async fn oauth_callback_allows_case_insensitive_entry_in_comma_separated_allowlist() {
    let mock_base = spawn_mock_github("octocat").await;
    let state = AppState::in_memory()
        .with_github_config(&mock_base)
        .with_oauth_config(oauth_config(&mock_base, "AryanSharma48, OctoCat"));
    let app = create_app(state);

    let resp = oauth_callback(&app, "csrf-nonce").await;
    assert_eq!(resp.status(), StatusCode::TEMPORARY_REDIRECT);
    assert!(
        header_str(&resp, header::LOCATION)
            .starts_with("http://localhost:5173/auth/callback?code=")
    );
}

#[tokio::test]
async fn admin_access_requests_includes_approved_user_projects_and_status() {
    let state = AppState::in_memory()
        .with_oauth_config(oauth_config("http://127.0.0.1:9", "AryanSharma48"));

    let approved_user = make_user(202, "accepted-dev");
    state
        .store
        .upsert_access_request(&approved_user, None)
        .await
        .unwrap();
    state
        .store
        .update_access_request_status(202, AccessRequestStatus::Approved)
        .await
        .unwrap();

    let mut proj = make_project("orders-api", "https://github.com/accepted-dev/orders-api");
    proj.owner_github_id = Some(202);
    proj.owner_username = Some("accepted-dev".to_string());
    let project_id = proj.id;
    state.store.create_project(proj).await.unwrap();

    let mut dep = make_deployment(project_id, "abcdef1234567", DeploymentStatus::Healthy);
    dep.target_type = TargetType::AwsEcsFargate;
    dep.target_url = Some("https://orders-api.shipyardcloud.site/".to_string());
    state.store.create_deployment(dep).await.unwrap();

    let admin_jwt = jwt_for(1, "AryanSharma48", JWT_SECRET);
    let app = create_app(state);
    let resp = get_auth(&app, "/admin/access-requests", &admin_jwt).await;
    assert_eq!(resp.status(), StatusCode::OK);

    let list = response_json(resp).await;
    assert_eq!(list[0]["username"], "accepted-dev");
    assert_eq!(list[0]["projects"][0]["name"], "orders-api");
    assert_eq!(
        list[0]["projects"][0]["repo_url"],
        "https://github.com/accepted-dev/orders-api"
    );
    assert_eq!(
        list[0]["projects"][0]["latest_deployment_status"],
        "healthy"
    );
}
