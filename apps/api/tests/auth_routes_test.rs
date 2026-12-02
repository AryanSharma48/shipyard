use axum::{
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use http_body_util::BodyExt;
use shipyard_api::auth::{AuthUser, OAuthConfig, sign_jwt};
use shipyard_api::{AppState, create_app};
use tower::ServiceExt;

fn oauth_state() -> AppState {
    AppState::in_memory()
        .with_api_key(Some("test-api-key".to_string()))
        .with_oauth_config(OAuthConfig {
            github_client_id: Some("gh-client-123".to_string()),
            github_client_secret: Some("gh-secret-456".to_string()),
            allowed_github_username: Some("octocat".to_string()),
            jwt_secret: Some("super-secret-jwt-key".to_string()),
            frontend_base_url: "http://localhost:5173".to_string(),
            github_oauth_base: "https://github.com".to_string(),
        })
}

#[tokio::test]
async fn oauth_redirect_sets_state_cookie_and_redirects_to_github() {
    let app = create_app(oauth_state());
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/oauth/github")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::TEMPORARY_REDIRECT);
    let location = resp
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        location.starts_with("https://github.com/login/oauth/authorize?client_id=gh-client-123")
    );
    let cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(cookie.contains("shipyard_oauth_state="));
    assert!(cookie.contains("HttpOnly"));
}

#[tokio::test]
async fn dual_auth_accepts_both_valid_jwt_and_api_key_and_rejects_invalid() {
    let state = oauth_state();
    let app = create_app(state);

    let user = AuthUser {
        github_id: 42,
        username: "octocat".to_string(),
        avatar_url: Some("https://avatars.githubusercontent.com/u/42".to_string()),
        email: Some("octocat@github.com".to_string()),
    };
    let jwt = sign_jwt(&user, "super-secret-jwt-key", 3600).unwrap();

    // 1. Valid JWT works on protected route and /auth/me
    let me_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/auth/me")
                .header(header::AUTHORIZATION, format!("Bearer {jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(me_resp.status(), StatusCode::OK);
    let body = me_resp.into_body().collect().await.unwrap().to_bytes();
    let returned: AuthUser = serde_json::from_slice(&body).unwrap();
    assert_eq!(returned, user);

    let projects_jwt = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects")
                .header(header::AUTHORIZATION, format!("Bearer {jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(projects_jwt.status(), StatusCode::OK);

    // 2. Existing API key still works
    let projects_key = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects")
                .header(header::AUTHORIZATION, "Bearer test-api-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(projects_key.status(), StatusCode::OK);

    // 3. Invalid token is rejected
    let rejected = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/projects")
                .header(header::AUTHORIZATION, "Bearer invalid.jwt.token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::UNAUTHORIZED);

    // 4. CORS preflight allows configured frontend origin
    let preflight = app
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/projects")
                .header(header::ORIGIN, "http://localhost:5173")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(preflight.status(), StatusCode::OK);
    assert_eq!(
        preflight
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .unwrap(),
        "http://localhost:5173"
    );
}
