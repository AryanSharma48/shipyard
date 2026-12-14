use crate::AppState;
use crate::auth::{AuthUser, constant_time_eq, is_admin_username, sign_jwt, verify_jwt_claims};
use crate::error::ApiError;
use crate::models::AccessRequestStatus;
use axum::{
    Json,
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const OAUTH_STATE_COOKIE: &str = "shipyard_oauth_state";
const JWT_TTL_SECS: i64 = 60 * 60 * 24; // 24 hours

#[derive(Debug, Deserialize)]
pub struct OAuthCallbackQuery {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubTokenResponse {
    access_token: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubProfile {
    id: i64,
    login: String,
    avatar_url: Option<String>,
    email: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubEmail {
    email: String,
    primary: bool,
    verified: bool,
}

#[derive(Debug, Deserialize)]
pub struct ExchangeCodeRequest {
    pub code: String,
}

#[derive(Debug, Serialize)]
pub struct AuthUserResponse {
    #[serde(flatten)]
    pub user: AuthUser,
    pub is_admin: bool,
}

#[derive(Debug, Serialize)]
pub struct ExchangeCodeResponse {
    pub token: String,
    pub user: AuthUserResponse,
}

fn extract_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let cookie_header = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in cookie_header.split(';') {
        let trimmed = part.trim();
        if let Some((k, v)) = trimmed.split_once('=')
            && k.trim() == name
        {
            return Some(v.trim().to_string());
        }
    }
    None
}

fn is_safe_github_handle(login: &str) -> bool {
    !login.is_empty()
        && login
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn state_cookie_attrs(frontend_base_url: &str) -> &'static str {
    if frontend_base_url.starts_with("https://") {
        "HttpOnly; Secure; SameSite=Lax; Path=/oauth/github"
    } else {
        "HttpOnly; SameSite=Lax; Path=/oauth/github"
    }
}

fn clear_state_cookie_header(frontend_base_url: &str) -> HeaderValue {
    let attrs = state_cookie_attrs(frontend_base_url);
    HeaderValue::from_str(&format!("{OAUTH_STATE_COOKIE}=; {attrs}; Max-Age=0")).unwrap_or_else(
        |_| {
            HeaderValue::from_static(
                "shipyard_oauth_state=; HttpOnly; SameSite=Lax; Path=/oauth/github; Max-Age=0",
            )
        },
    )
}

/// GET /oauth/github — Generate CSRF state cookie and redirect to GitHub OAuth authorize URL.
pub async fn github_oauth_redirect(State(state): State<AppState>) -> Result<Response, ApiError> {
    let client_id = state
        .oauth
        .github_client_id
        .as_deref()
        .ok_or_else(|| ApiError::Internal("GITHUB_CLIENT_ID is not configured".to_string()))?;

    if state.oauth.github_client_secret.is_none() || state.oauth.jwt_secret.is_none() {
        return Err(ApiError::Internal(
            "GitHub OAuth is not fully configured (missing GITHUB_CLIENT_SECRET or JWT_SECRET)"
                .to_string(),
        ));
    }

    let nonce = Uuid::new_v4().to_string();
    let authorize_url = format!(
        "{}/login/oauth/authorize?client_id={}&scope=read:user%20user:email&state={}",
        state.oauth.github_oauth_base, client_id, nonce
    );

    let attrs = state_cookie_attrs(&state.oauth.frontend_base_url);
    let cookie = format!("{OAUTH_STATE_COOKIE}={nonce}; {attrs}; Max-Age=600");
    let mut response = Redirect::temporary(&authorize_url).into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, val);
    }

    Ok(response)
}

/// GET /oauth/github/callback — Validate CSRF state, exchange code, enforce single-operator allowlist, issue JWT.
pub async fn github_oauth_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<OAuthCallbackQuery>,
) -> Result<Response, ApiError> {
    let frontend = state.oauth.frontend_base_url.trim_end_matches('/');

    if let Some(err) = query.error {
        let mut resp =
            Redirect::temporary(&format!("{frontend}/login?error={err}")).into_response();
        resp.headers_mut().insert(
            header::SET_COOKIE,
            clear_state_cookie_header(&state.oauth.frontend_base_url),
        );
        return Ok(resp);
    }

    let Some(code) = query.code.filter(|c| !c.trim().is_empty()) else {
        return Err(ApiError::BadRequest("Missing OAuth code".to_string()));
    };
    let Some(query_state) = query.state.filter(|s| !s.trim().is_empty()) else {
        return Err(ApiError::BadRequest("Missing OAuth state".to_string()));
    };

    let expected_state = extract_cookie(&headers, OAUTH_STATE_COOKIE)
        .ok_or_else(|| ApiError::Unauthorized("Missing OAuth state cookie".to_string()))?;

    if !constant_time_eq(expected_state.as_bytes(), query_state.as_bytes()) {
        return Err(ApiError::Unauthorized("Invalid OAuth state".to_string()));
    }

    let client_id = state
        .oauth
        .github_client_id
        .as_deref()
        .ok_or_else(|| ApiError::Internal("GITHUB_CLIENT_ID is not configured".to_string()))?;
    let client_secret =
        state.oauth.github_client_secret.as_deref().ok_or_else(|| {
            ApiError::Internal("GITHUB_CLIENT_SECRET is not configured".to_string())
        })?;
    let jwt_secret = state
        .oauth
        .jwt_secret
        .as_deref()
        .ok_or_else(|| ApiError::Internal("JWT_SECRET is not configured".to_string()))?;

    let client = crate::aws::default_http_client();
    let token_url = format!("{}/login/oauth/access_token", state.oauth.github_oauth_base);
    let token_resp: GitHubTokenResponse = client
        .post(&token_url)
        .header(header::ACCEPT, "application/json")
        .header(header::USER_AGENT, "shipyard-cloud")
        .json(&serde_json::json!({
            "client_id": client_id,
            "client_secret": client_secret,
            "code": code,
        }))
        .send()
        .await
        .map_err(|e| ApiError::Internal(format!("GitHub token exchange failed: {e}")))?
        .json()
        .await
        .map_err(|e| ApiError::Internal(format!("Invalid GitHub token response: {e}")))?;

    let access_token = token_resp
        .access_token
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| {
            let err = token_resp.error.unwrap_or_else(|| "unknown".to_string());
            let desc = token_resp.error_description.unwrap_or_default();
            eprintln!("GitHub OAuth token exchange failed: error={err} description={desc}");
            ApiError::Unauthorized(format!("GitHub OAuth exchange error: {err}"))
        })?;

    let profile_url = format!("{}/user", state.github_api_base);
    let profile_resp = client
        .get(&profile_url)
        .header(header::AUTHORIZATION, format!("Bearer {access_token}"))
        .header(header::USER_AGENT, "shipyard-cloud")
        .header(header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .await
        .map_err(|e| ApiError::Internal(format!("Failed to fetch GitHub profile: {e}")))?;

    if !profile_resp.status().is_success() {
        let status = profile_resp.status();
        let body = profile_resp.text().await.unwrap_or_default();
        let snippet: String = body.chars().take(300).collect();
        eprintln!(
            "GitHub profile verification failed: status={status} url={profile_url} body={snippet}"
        );
        return Err(ApiError::Unauthorized(format!(
            "Failed to verify GitHub profile (GitHub returned {status})"
        )));
    }

    let profile: GitHubProfile = profile_resp
        .json()
        .await
        .map_err(|e| ApiError::Internal(format!("Invalid GitHub profile payload: {e}")))?;

    let mut email = profile.email;
    if email.is_none() {
        let emails_url = format!("{}/user/emails", state.github_api_base);
        if let Ok(emails_resp) = client
            .get(&emails_url)
            .header(header::AUTHORIZATION, format!("Bearer {access_token}"))
            .header(header::USER_AGENT, "shipyard-cloud")
            .header(header::ACCEPT, "application/vnd.github+json")
            .send()
            .await
            && emails_resp.status().is_success()
            && let Ok(emails) = emails_resp.json::<Vec<GitHubEmail>>().await
        {
            email = emails
                .into_iter()
                .find(|e| e.primary && e.verified)
                .map(|e| e.email);
        }
    }

    let user = AuthUser {
        github_id: profile.id,
        username: profile.login,
        avatar_url: profile.avatar_url,
        email,
    };

    // Allow admins (ALLOWED_GITHUB_USERNAME) or users approved via access_requests
    let is_admin = is_admin_username(
        state.oauth.allowed_github_username.as_deref(),
        &user.username,
    );
    if !is_admin {
        let existing_request = state.store.get_access_request(user.github_id).await?;
        let approved = existing_request
            .as_ref()
            .is_some_and(|req| req.status == AccessRequestStatus::Approved);

        if !approved {
            let is_pending = existing_request
                .as_ref()
                .is_some_and(|req| req.status == AccessRequestStatus::Pending);
            let mut redirect_url = format!("{frontend}/403?reason=not_allowed");
            if is_safe_github_handle(&user.username) {
                redirect_url.push_str("&user=");
                redirect_url.push_str(&user.username);
            }
            if is_pending {
                redirect_url.push_str("&status=pending");
            } else {
                let request_token = state.auth_sessions.issue_request_token(user);
                redirect_url.push_str("&request_token=");
                redirect_url.push_str(&request_token);
            }
            let mut resp = Redirect::temporary(&redirect_url).into_response();
            resp.headers_mut().insert(
                header::SET_COOKIE,
                clear_state_cookie_header(&state.oauth.frontend_base_url),
            );
            return Ok(resp);
        }
    }

    state.store.upsert_user(&user).await?;

    let jwt = sign_jwt(&user, jwt_secret, JWT_TTL_SECS)?;
    let exchange_code = state.auth_sessions.issue_exchange_code(jwt, user);
    let redirect_target = format!("{frontend}/auth/callback?code={exchange_code}");
    let mut resp = Redirect::temporary(&redirect_target).into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        clear_state_cookie_header(&state.oauth.frontend_base_url),
    );
    Ok(resp)
}

/// POST /auth/exchange — Exchange a single-use OAuth callback code for a JWT and user profile.
pub async fn exchange_oauth_code(
    State(state): State<AppState>,
    Json(req): Json<ExchangeCodeRequest>,
) -> Result<Json<ExchangeCodeResponse>, ApiError> {
    let code = req.code.trim();
    if code.is_empty() {
        return Err(ApiError::BadRequest("Missing exchange code".to_string()));
    }

    let (token, user) = state
        .auth_sessions
        .consume_exchange_code(code)
        .ok_or_else(|| {
            ApiError::Unauthorized("Invalid or expired OAuth exchange code".to_string())
        })?;

    let is_admin = is_admin_username(
        state.oauth.allowed_github_username.as_deref(),
        &user.username,
    );
    Ok(Json(ExchangeCodeResponse {
        token,
        user: AuthUserResponse { user, is_admin },
    }))
}

/// GET /auth/me — Return authenticated operator context.
pub async fn me(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<AuthUserResponse>, ApiError> {
    let provided = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));

    if let Some(token) = provided {
        if let Some(secret) = state.oauth.jwt_secret.as_deref()
            && let Ok(verified) = verify_jwt_claims(token, secret)
            && !state.auth_sessions.is_revoked(&verified.jti)
        {
            let is_admin = is_admin_username(
                state.oauth.allowed_github_username.as_deref(),
                &verified.user.username,
            );
            return Ok(Json(AuthUserResponse {
                user: verified.user,
                is_admin,
            }));
        }

        if let Some(api_key) = state.api_key.as_deref()
            && constant_time_eq(token.as_bytes(), api_key.as_bytes())
        {
            return Ok(Json(AuthUserResponse {
                user: AuthUser {
                    github_id: 0,
                    username: state
                        .oauth
                        .allowed_github_username
                        .clone()
                        .unwrap_or_else(|| "operator".to_string()),
                    avatar_url: None,
                    email: None,
                },
                is_admin: true,
            }));
        }
    } else if state.api_key.is_none() && state.oauth.jwt_secret.is_none() {
        return Ok(Json(AuthUserResponse {
            user: AuthUser {
                github_id: 0,
                username: "local-dev".to_string(),
                avatar_url: None,
                email: None,
            },
            is_admin: true,
        }));
    }

    Err(ApiError::Unauthorized(
        "Missing or invalid Bearer token".to_string(),
    ))
}

/// POST /auth/logout — Revoke the caller's JWT jti until its expiration.
pub async fn logout(State(state): State<AppState>, headers: HeaderMap) -> StatusCode {
    if let Some(token) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        && let Some(secret) = state.oauth.jwt_secret.as_deref()
        && let Ok(verified) = verify_jwt_claims(token, secret)
    {
        state.auth_sessions.revoke_jti(verified.jti, verified.exp);
    }
    StatusCode::NO_CONTENT
}
