use crate::AppState;
use crate::auth::{AuthUser, is_admin_username};
use crate::error::ApiError;
use crate::models::{AccessRequest, AccessRequestStatus};
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;

const MAX_NOTE_LEN: usize = 500;

#[derive(Debug, Deserialize)]
pub struct SubmitAccessRequestBody {
    pub request_token: String,
    pub note: Option<String>,
}

fn require_admin(state: &AppState, caller: Option<&AuthUser>) -> Result<(), ApiError> {
    // API key or unauthenticated local dev has no AuthUser extension and is treated as operator/admin.
    let Some(user) = caller else {
        return Ok(());
    };
    if is_admin_username(
        state.oauth.allowed_github_username.as_deref(),
        &user.username,
    ) {
        return Ok(());
    }
    Err(ApiError::Forbidden("Admin access required".to_string()))
}

/// POST /access-requests — Submit an access request using a single-use GitHub-verified token.
pub async fn submit_access_request(
    State(state): State<AppState>,
    Json(body): Json<SubmitAccessRequestBody>,
) -> Result<(StatusCode, Json<AccessRequest>), ApiError> {
    let token = body.request_token.trim();
    if token.is_empty() {
        return Err(ApiError::BadRequest("Missing request token".to_string()));
    }

    let user = state
        .auth_sessions
        .consume_request_token(token)
        .ok_or_else(|| {
            ApiError::Unauthorized("Invalid or expired access request token".to_string())
        })?;

    let note = body
        .note
        .map(|raw| raw.trim().chars().take(MAX_NOTE_LEN).collect::<String>())
        .filter(|s| !s.is_empty());

    let created = state.store.upsert_access_request(&user, note).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// GET /admin/access-requests — List all access requests (admin only).
pub async fn list_access_requests(
    State(state): State<AppState>,
    caller: Option<Extension<AuthUser>>,
) -> Result<Json<Vec<AccessRequest>>, ApiError> {
    require_admin(&state, caller.as_deref())?;
    let requests = state.store.list_access_requests().await?;
    Ok(Json(requests))
}

/// POST /admin/access-requests/{github_id}/approve — Approve a user's access request (admin only).
pub async fn approve_access_request(
    State(state): State<AppState>,
    caller: Option<Extension<AuthUser>>,
    Path(github_id): Path<i64>,
) -> Result<Json<AccessRequest>, ApiError> {
    require_admin(&state, caller.as_deref())?;
    let updated = state
        .store
        .update_access_request_status(github_id, AccessRequestStatus::Approved)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Access request {github_id} not found")))?;
    Ok(Json(updated))
}

/// POST /admin/access-requests/{github_id}/reject — Reject a user's access request (admin only).
pub async fn reject_access_request(
    State(state): State<AppState>,
    caller: Option<Extension<AuthUser>>,
    Path(github_id): Path<i64>,
) -> Result<Json<AccessRequest>, ApiError> {
    require_admin(&state, caller.as_deref())?;
    let updated = state
        .store
        .update_access_request_status(github_id, AccessRequestStatus::Rejected)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Access request {github_id} not found")))?;
    Ok(Json(updated))
}
