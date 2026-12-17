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
use std::collections::HashMap;
use std::sync::Mutex;
use subtle::ConstantTimeEq;
use uuid::Uuid;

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

const JWT_ISSUER: &str = "shipyard-cloud";
const JWT_AUDIENCE: &str = "shipyard-api";
const OAUTH_EXCHANGE_TTL_SECS: i64 = 60;
const ACCESS_REQUEST_TOKEN_TTL_SECS: i64 = 600;

/// Returns true when the username is in the configured admin/operator allowlist.
/// Fails closed (returns false) when no allowlist is configured or it contains no entries.
pub fn is_admin_username(allowed_list: Option<&str>, username: &str) -> bool {
    let Some(raw) = allowed_list else {
        return false;
    };
    let mut entries = raw
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .peekable();
    if entries.peek().is_none() {
        return false;
    }
    entries.any(|allowed| username.eq_ignore_ascii_case(allowed))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct JwtHeader {
    alg: String,
    typ: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct JwtClaims {
    sub: String,
    iss: String,
    aud: String,
    jti: String,
    github_id: i64,
    username: String,
    avatar_url: Option<String>,
    email: Option<String>,
    iat: i64,
    exp: i64,
}

#[derive(Debug, Clone)]
pub struct VerifiedJwt {
    pub user: AuthUser,
    pub jti: String,
    pub exp: i64,
}

#[derive(Debug, Default)]
pub struct AuthSessionStore {
    exchange_codes: Mutex<HashMap<String, (String, AuthUser, i64)>>,
    request_tokens: Mutex<HashMap<String, (AuthUser, i64)>>,
    revoked_jtis: Mutex<HashMap<String, i64>>,
}

impl AuthSessionStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn issue_exchange_code(&self, token: String, user: AuthUser) -> String {
        let code = Uuid::new_v4().to_string();
        let expires_at = Utc::now().timestamp() + OAUTH_EXCHANGE_TTL_SECS;
        if let Ok(mut map) = self.exchange_codes.lock() {
            let now = Utc::now().timestamp();
            map.retain(|_, (_, _, exp)| *exp > now);
            map.insert(code.clone(), (token, user, expires_at));
        }
        code
    }

    pub fn consume_exchange_code(&self, code: &str) -> Option<(String, AuthUser)> {
        let mut map = self.exchange_codes.lock().ok()?;
        let now = Utc::now().timestamp();
        map.retain(|_, (_, _, exp)| *exp > now);
        map.remove(code).map(|(token, user, _)| (token, user))
    }

    pub fn issue_request_token(&self, user: AuthUser) -> String {
        let token = Uuid::new_v4().to_string();
        let expires_at = Utc::now().timestamp() + ACCESS_REQUEST_TOKEN_TTL_SECS;
        if let Ok(mut map) = self.request_tokens.lock() {
            let now = Utc::now().timestamp();
            map.retain(|_, (_, exp)| *exp > now);
            map.insert(token.clone(), (user, expires_at));
        }
        token
    }

    pub fn consume_request_token(&self, token: &str) -> Option<AuthUser> {
        let mut map = self.request_tokens.lock().ok()?;
        let now = Utc::now().timestamp();
        map.retain(|_, (_, exp)| *exp > now);
        map.remove(token).map(|(user, _)| user)
    }

    pub fn revoke_jti(&self, jti: String, exp: i64) {
        if let Ok(mut map) = self.revoked_jtis.lock() {
            let now = Utc::now().timestamp();
            map.retain(|_, entry_exp| *entry_exp > now);
            if exp > now {
                map.insert(jti, exp);
            }
        }
    }

    pub fn is_revoked(&self, jti: &str) -> bool {
        let Ok(mut map) = self.revoked_jtis.lock() else {
            return false;
        };
        let now = Utc::now().timestamp();
        map.retain(|_, entry_exp| *entry_exp > now);
        map.contains_key(jti)
    }
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

pub fn sign_jwt(user: &AuthUser, secret: &str, ttl_secs: i64) -> Result<String, ApiError> {
    let header_b64 = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
    let now = Utc::now().timestamp();
    let claims = JwtClaims {
        sub: user.github_id.to_string(),
        iss: JWT_ISSUER.to_string(),
        aud: JWT_AUDIENCE.to_string(),
        jti: Uuid::new_v4().to_string(),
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

pub fn verify_jwt_claims(token: &str, secret: &str) -> Result<VerifiedJwt, ApiError> {
    let mut parts = token.split('.');
    let (Some(header_b64), Some(payload_b64), Some(sig_b64), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(ApiError::Unauthorized("Malformed JWT".to_string()));
    };

    let header_bytes = URL_SAFE_NO_PAD
        .decode(header_b64)
        .map_err(|_| ApiError::Unauthorized("Invalid JWT header encoding".to_string()))?;
    let header: JwtHeader = serde_json::from_slice(&header_bytes)
        .map_err(|_| ApiError::Unauthorized("Invalid JWT header".to_string()))?;
    if header.alg != "HS256" || header.typ != "JWT" {
        return Err(ApiError::Unauthorized(
            "Unsupported JWT algorithm or type".to_string(),
        ));
    }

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

    if claims.iss != JWT_ISSUER || claims.aud != JWT_AUDIENCE {
        return Err(ApiError::Unauthorized(
            "Invalid JWT issuer or audience".to_string(),
        ));
    }

    if Utc::now().timestamp() >= claims.exp {
        return Err(ApiError::Unauthorized("JWT expired".to_string()));
    }

    Ok(VerifiedJwt {
        user: AuthUser {
            github_id: claims.github_id,
            username: claims.username,
            avatar_url: claims.avatar_url,
            email: claims.email,
        },
        jti: claims.jti,
        exp: claims.exp,
    })
}

pub fn verify_jwt(token: &str, secret: &str) -> Result<AuthUser, ApiError> {
    verify_jwt_claims(token, secret).map(|verified| verified.user)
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
        && let Ok(verified) = verify_jwt_claims(token, secret)
        && !state.auth_sessions.is_revoked(&verified.jti)
    {
        req.extensions_mut().insert(verified.user);
        return Ok(next.run(req).await);
    }

    Err(ApiError::Unauthorized(
        "Missing or invalid Bearer token".to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::is_admin_username;

    #[test]
    fn admin_allowlist_fails_closed_when_unset_or_empty() {
        assert!(!is_admin_username(None, "alice"));
        assert!(!is_admin_username(Some(""), "alice"));
        assert!(!is_admin_username(Some(" , , "), "alice"));
        assert!(is_admin_username(Some("bob, Alice"), "alice"));
    }
}
