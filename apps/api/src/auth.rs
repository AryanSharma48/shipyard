use crate::AppState;
use crate::error::ApiError;
use axum::{
    extract::{Request, State},
    http::header,
    middleware::Next,
    response::Response,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::Utc;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone)]
pub struct OAuthConfig {
    pub github_client_id: Option<String>,
    pub github_client_secret: Option<String>,
    pub allowed_github_username: Option<String>,
    pub jwt_secret: Option<String>,
    pub frontend_base_url: String,
    pub github_oauth_base: String,
}

impl Default for OAuthConfig {
    fn default() -> Self {
        Self {
            github_client_id: None,
            github_client_secret: None,
            allowed_github_username: None,
            jwt_secret: None,
            frontend_base_url: "http://localhost:5173".to_string(),
            github_oauth_base: "https://github.com".to_string(),
        }
    }
}

impl OAuthConfig {
    pub fn from_env() -> Self {
        let non_empty = |key: &str| {
            std::env::var(key)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };

        Self {
            github_client_id: non_empty("GITHUB_CLIENT_ID"),
            github_client_secret: non_empty("GITHUB_CLIENT_SECRET"),
            allowed_github_username: non_empty("ALLOWED_GITHUB_USERNAME"),
            jwt_secret: non_empty("JWT_SECRET"),
            frontend_base_url: non_empty("FRONTEND_BASE_URL")
                .map(|v| v.trim_end_matches('/').to_string())
                .unwrap_or_else(|| "http://localhost:5173".to_string()),
            github_oauth_base: non_empty("GITHUB_OAUTH_BASE")
                .map(|v| v.trim_end_matches('/').to_string())
                .unwrap_or_else(|| "https://github.com".to_string()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuthUser {
    pub github_id: i64,
    pub username: String,
    pub avatar_url: Option<String>,
    pub email: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct JwtClaims {
    sub: String,
    github_id: i64,
    username: String,
    avatar_url: Option<String>,
    email: Option<String>,
    iat: i64,
    exp: i64,
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter()
        .zip(b.iter())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

pub fn sign_jwt(user: &AuthUser, secret: &str, ttl_secs: i64) -> Result<String, ApiError> {
    let header_b64 = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
    let now = Utc::now().timestamp();
    let claims = JwtClaims {
        sub: user.github_id.to_string(),
        github_id: user.github_id,
        username: user.username.clone(),
        avatar_url: user.avatar_url.clone(),
        email: user.email.clone(),
        iat: now,
        exp: now + ttl_secs,
    };

    let payload_json = serde_json::to_vec(&claims)
        .map_err(|e| ApiError::Internal(format!("Failed to serialize JWT claims: {e}")))?;
    let payload_b64 = URL_SAFE_NO_PAD.encode(payload_json);
    let signing_input = format!("{header_b64}.{payload_b64}");

    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .map_err(|e| ApiError::Internal(format!("Invalid JWT secret: {e}")))?;
    mac.update(signing_input.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());

    Ok(format!("{signing_input}.{sig_b64}"))
}

pub fn verify_jwt(token: &str, secret: &str) -> Result<AuthUser, ApiError> {
    let mut parts = token.split('.');
    let (Some(header_b64), Some(payload_b64), Some(sig_b64), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(ApiError::Unauthorized("Malformed JWT".to_string()));
    };

    let signing_input = format!("{header_b64}.{payload_b64}");
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .map_err(|e| ApiError::Internal(format!("Invalid JWT secret: {e}")))?;
    mac.update(signing_input.as_bytes());
    let expected_sig = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());

    if !constant_time_eq(sig_b64.as_bytes(), expected_sig.as_bytes()) {
        return Err(ApiError::Unauthorized("Invalid JWT signature".to_string()));
    }

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| ApiError::Unauthorized("Invalid JWT payload encoding".to_string()))?;
    let claims: JwtClaims = serde_json::from_slice(&payload_bytes)
        .map_err(|_| ApiError::Unauthorized("Invalid JWT claims".to_string()))?;

    if Utc::now().timestamp() >= claims.exp {
        return Err(ApiError::Unauthorized("JWT expired".to_string()));
    }

    Ok(AuthUser {
        github_id: claims.github_id,
        username: claims.username,
        avatar_url: claims.avatar_url,
        email: claims.email,
    })
}

pub async fn require_api_key(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let api_key = state.api_key.as_deref();
    let jwt_secret = state.oauth.jwt_secret.as_deref();

    // Unauthenticated mode when neither API key nor JWT secret is configured (local dev / unit tests)
    if api_key.is_none() && jwt_secret.is_none() {
        return Ok(next.run(req).await);
    }

    let provided = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));

    let Some(token) = provided else {
        return Err(ApiError::Unauthorized(
            "Missing or invalid Bearer token".to_string(),
        ));
    };

    if let Some(expected) = api_key
        && constant_time_eq(token.as_bytes(), expected.as_bytes())
    {
        return Ok(next.run(req).await);
    }

    if let Some(secret) = jwt_secret
        && let Ok(user) = verify_jwt(token, secret)
    {
        req.extensions_mut().insert(user);
        return Ok(next.run(req).await);
    }

    Err(ApiError::Unauthorized(
        "Missing or invalid Bearer token".to_string(),
    ))
}
