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
    assert!(cookie.contains("Path=/oauth/github"));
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

#[tokio::test]
async fn oauth_exchange_code_is_single_use() {
    let state = oauth_state();
    let user = AuthUser {
        github_id: 42,
        username: "octocat".to_string(),
        avatar_url: None,
        email: Some("octocat@github.com".to_string()),
    };
    let jwt = sign_jwt(&user, "super-secret-jwt-key", 3600).unwrap();
    let code = state
        .auth_sessions
        .issue_exchange_code(jwt.clone(), user.clone());
    let app = create_app(state);

    // First exchange succeeds
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/auth/exchange")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"code":"{code}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(parsed["token"], jwt);
    assert_eq!(parsed["user"]["username"], "octocat");

    // Reusing the same code fails
    let replay = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/auth/exchange")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"code":"{code}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn logout_revokes_jwt_jti() {
    let state = oauth_state();
    let user = AuthUser {
        github_id: 42,
        username: "octocat".to_string(),
        avatar_url: None,
        email: None,
    };
    let jwt = sign_jwt(&user, "super-secret-jwt-key", 3600).unwrap();
    let app = create_app(state);

    let logout_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/auth/logout")
                .header(header::AUTHORIZATION, format!("Bearer {jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout_resp.status(), StatusCode::NO_CONTENT);

    let me_after_logout = app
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
    assert_eq!(me_after_logout.status(), StatusCode::UNAUTHORIZED);

    let projects_after_logout = app
        .oneshot(
            Request::builder()
                .uri("/projects")
                .header(header::AUTHORIZATION, format!("Bearer {jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(projects_after_logout.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn verify_jwt_rejects_non_hs256_header() {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    let header_b64 = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
    let payload_b64 = URL_SAFE_NO_PAD.encode(
        r#"{"sub":"42","iss":"shipyard-cloud","aud":"shipyard-api","jti":"j1","github_id":42,"username":"octocat","avatar_url":null,"email":null,"iat":1,"exp":9999999999}"#,
    );
    let signing_input = format!("{header_b64}.{payload_b64}");
    let mut mac = Hmac::<Sha256>::new_from_slice(b"super-secret-jwt-key").unwrap();
    mac.update(signing_input.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    let forged = format!("{signing_input}.{sig_b64}");

    assert!(shipyard_api::auth::verify_jwt(&forged, "super-secret-jwt-key").is_err());
}

async fn spawn_mock_github(login: &'static str) -> String {
    use axum::{
        Json, Router,
        routing::{get, post},
    };

    let mock = Router::new()
        .route(
            "/login/oauth/access_token",
            post(|| async { Json(serde_json::json!({ "access_token": "gho_test_token" })) }),
        )
        .route(
            "/user",
            get(move || async move {
                Json(serde_json::json!({
                    "id": 99,
                    "login": login,
                    "avatar_url": null,
                    "email": "user@example.com"
                }))
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn oauth_callback_redirects_unlisted_user_to_403_not_allowed() {
    let mock_base = spawn_mock_github("intruder-99").await;
    let state = AppState::in_memory()
        .with_github_config(&mock_base)
        .with_oauth_config(OAuthConfig {
            github_client_id: Some("gh-client-123".to_string()),
            github_client_secret: Some("gh-secret-456".to_string()),
            allowed_github_username: Some("AryanSharma48, octocat".to_string()),
            jwt_secret: Some("super-secret-jwt-key".to_string()),
            frontend_base_url: "http://localhost:5173".to_string(),
            github_oauth_base: mock_base,
        });
    let app = create_app(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/oauth/github/callback?code=gh-code&state=csrf-nonce")
                .header(header::COOKIE, "shipyard_oauth_state=csrf-nonce")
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
        location.starts_with(
            "http://localhost:5173/403?reason=not_allowed&user=intruder-99&request_token="
        ),
        "unexpected redirect location: {location}"
    );
    let cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(cookie.contains("Max-Age=0"));
}

#[tokio::test]
async fn access_request_full_flow_submit_admin_approve_and_login() {
    let mock_base = spawn_mock_github("new-dev").await;
    let state = AppState::in_memory()
        .with_github_config(&mock_base)
        .with_oauth_config(OAuthConfig {
            github_client_id: Some("gh-client-123".to_string()),
            github_client_secret: Some("gh-secret-456".to_string()),
            allowed_github_username: Some("AryanSharma48".to_string()),
            jwt_secret: Some("super-secret-jwt-key".to_string()),
            frontend_base_url: "http://localhost:5173".to_string(),
            github_oauth_base: mock_base,
        });
    let app = create_app(state);

    // 1. Unlisted user logs in via GitHub -> redirected to /403 with request_token
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/oauth/github/callback?code=gh-code&state=csrf-1")
                .header(header::COOKIE, "shipyard_oauth_state=csrf-1")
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
    let request_token = location
        .split("request_token=")
        .nth(1)
        .expect("missing request_token");

    // 2. Submit access request with verified token
    let submit = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/access-requests")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"request_token":"{request_token}","note":"Would love to try Shipyard"}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(submit.status(), StatusCode::CREATED);

    // 3. Token is single-use
    let replay = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/access-requests")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"request_token":"{request_token}"}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::UNAUTHORIZED);

    // 4. Logging in again while pending redirects with status=pending
    let pending_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/oauth/github/callback?code=gh-code&state=csrf-2")
                .header(header::COOKIE, "shipyard_oauth_state=csrf-2")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        pending_resp
            .headers()
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap(),
        "http://localhost:5173/403?reason=not_allowed&user=new-dev&status=pending"
    );

    // 5. Non-admin JWT is rejected from admin endpoints
    let non_admin_jwt = sign_jwt(
        &AuthUser {
            github_id: 99,
            username: "new-dev".to_string(),
            avatar_url: None,
            email: None,
        },
        "super-secret-jwt-key",
        3600,
    )
    .unwrap();
    let forbidden_admin = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/admin/access-requests")
                .header(header::AUTHORIZATION, format!("Bearer {non_admin_jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(forbidden_admin.status(), StatusCode::FORBIDDEN);

    // 6. Admin lists and approves the request
    let admin_jwt = sign_jwt(
        &AuthUser {
            github_id: 1,
            username: "AryanSharma48".to_string(),
            avatar_url: None,
            email: None,
        },
        "super-secret-jwt-key",
        3600,
    )
    .unwrap();
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/admin/access-requests")
                .header(header::AUTHORIZATION, format!("Bearer {admin_jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_body = list_resp.into_body().collect().await.unwrap().to_bytes();
    let items: serde_json::Value = serde_json::from_slice(&list_body).unwrap();
    assert_eq!(items.as_array().unwrap().len(), 1);
    assert_eq!(items[0]["username"], "new-dev");
    assert_eq!(items[0]["status"], "pending");

    let approve_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/admin/access-requests/99/approve")
                .header(header::AUTHORIZATION, format!("Bearer {admin_jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(approve_resp.status(), StatusCode::OK);

    // 7. Approved user can now log in via GitHub and receives is_admin: false
    let login_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/oauth/github/callback?code=gh-code&state=csrf-3")
                .header(header::COOKIE, "shipyard_oauth_state=csrf-3")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_resp.status(), StatusCode::TEMPORARY_REDIRECT);
    let callback_loc = login_resp
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    let code = callback_loc
        .strip_prefix("http://localhost:5173/auth/callback?code=")
        .expect("expected auth callback redirect");

    let exchange = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/auth/exchange")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"code":"{code}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(exchange.status(), StatusCode::OK);
    let exchange_body = exchange.into_body().collect().await.unwrap().to_bytes();
    let parsed: serde_json::Value = serde_json::from_slice(&exchange_body).unwrap();
    assert_eq!(parsed["user"]["username"], "new-dev");
    assert_eq!(parsed["user"]["is_admin"], false);
}

#[tokio::test]
async fn oauth_callback_allows_case_insensitive_entry_in_comma_separated_allowlist() {
    let mock_base = spawn_mock_github("octocat").await;
    let state = AppState::in_memory()
        .with_github_config(&mock_base)
        .with_oauth_config(OAuthConfig {
            github_client_id: Some("gh-client-123".to_string()),
            github_client_secret: Some("gh-secret-456".to_string()),
            allowed_github_username: Some("AryanSharma48, OctoCat".to_string()),
            jwt_secret: Some("super-secret-jwt-key".to_string()),
            frontend_base_url: "http://localhost:5173".to_string(),
            github_oauth_base: mock_base,
        });
    let app = create_app(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/oauth/github/callback?code=gh-code&state=csrf-nonce")
                .header(header::COOKIE, "shipyard_oauth_state=csrf-nonce")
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
    assert!(location.starts_with("http://localhost:5173/auth/callback?code="));
}

#[tokio::test]
async fn admin_access_requests_includes_approved_user_projects_and_status() {
    use chrono::Utc;
    use shipyard_api::auth::AuthUser;
    use shipyard_api::models::{
        AccessRequestStatus, Deployment, DeploymentStatus, Project, TargetType,
    };
    use uuid::Uuid;

    let state = AppState::in_memory().with_oauth_config(OAuthConfig {
        github_client_id: Some("gh-client-123".to_string()),
        github_client_secret: Some("gh-secret-456".to_string()),
        allowed_github_username: Some("AryanSharma48".to_string()),
        jwt_secret: Some("super-secret-jwt-key".to_string()),
        frontend_base_url: "http://localhost:5173".to_string(),
        github_oauth_base: "http://127.0.0.1:9".to_string(),
    });

    let approved_user = AuthUser {
        github_id: 202,
        username: "accepted-dev".to_string(),
        avatar_url: None,
        email: None,
    };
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

    let now = Utc::now();
    let project_id = Uuid::new_v4();
    state
        .store
        .create_project(Project {
            id: project_id,
            name: "orders-api".to_string(),
            repo_url: "https://github.com/accepted-dev/orders-api".to_string(),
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
            owner_github_id: Some(202),
            owner_username: Some("accepted-dev".to_string()),
            github_installation_id: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    state
        .store
        .create_deployment(Deployment {
            id: Uuid::new_v4(),
            project_id,
            build_id: None,
            environment: "production".to_string(),
            target_type: TargetType::AwsEcsFargate,
            commit_sha: "abcdef1234567".to_string(),
            status: DeploymentStatus::Healthy,
            target_url: Some("https://orders-api.shipyardcloud.site/".to_string()),
            frontend_deploy_prefix: None,
            created_at: now,
            started_at: Some(now),
            finished_at: Some(now),
            failure_reason: None,
            eval_status: None,
            eval_pass_rate: None,
            eval_summary: None,
        })
        .await
        .unwrap();

    let admin_jwt = sign_jwt(
        &AuthUser {
            github_id: 1,
            username: "AryanSharma48".to_string(),
            avatar_url: None,
            email: None,
        },
        "super-secret-jwt-key",
        3600,
    )
    .unwrap();

    let app = create_app(state);
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/admin/access-requests")
                .header(header::AUTHORIZATION, format!("Bearer {admin_jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let list: serde_json::Value = serde_json::from_slice(&body).unwrap();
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
