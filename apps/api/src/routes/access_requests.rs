use crate::AppState;
use crate::auth::{AuthUser, is_admin_username};
use crate::error::ApiError;
use crate::models::{AccessRequest, AccessRequestStatus, DeploymentStatus};
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const MAX_NOTE_LEN: usize = 500;

#[derive(Debug, Serialize)]
pub struct AdminUserProject {
    pub id: Uuid,
    pub name: String,
    pub repo_url: String,
    pub latest_deployment_status: Option<DeploymentStatus>,
}

#[derive(Debug, Serialize)]
pub struct AdminAccessRequestItem {
    #[serde(flatten)]
    pub request: AccessRequest,
    pub projects: Vec<AdminUserProject>,
}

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

/// GET /admin/access-requests — List all access requests (admin only), including
/// projects and latest deployment status for approved users.
pub async fn list_access_requests(
    State(state): State<AppState>,
    caller: Option<Extension<AuthUser>>,
) -> Result<Json<Vec<AdminAccessRequestItem>>, ApiError> {
    require_admin(&state, caller.as_deref())?;
    let requests = state.store.list_access_requests().await?;
    let all_projects = state.store.list_projects().await?;

    let mut items = Vec::with_capacity(requests.len());
    for req in requests {
        let mut projects = Vec::new();
        if req.status == AccessRequestStatus::Approved {
            // shortcut: N+1 deployment lookup per approved user's project; fold into a single SQL query if admin project count grows large
            for project in all_projects.iter().filter(|p| {
                p.owner_github_id == Some(req.github_id)
                    || (p.owner_github_id.is_none()
                        && p.owner_username
                            .as_deref()
                            .is_some_and(|u| u.eq_ignore_ascii_case(&req.username)))
            }) {
                let latest_deployment_status = state
                    .store
                    .list_deployments_by_project(project.id, 1)
                    .await?
                    .into_iter()
                    .next()
                    .map(|d| d.status);
                projects.push(AdminUserProject {
                    id: project.id,
                    name: project.name.clone(),
                    repo_url: project.repo_url.clone(),
                    latest_deployment_status,
                });
            }
        }
        items.push(AdminAccessRequestItem {
            request: req,
            projects,
        });
    }

    Ok(Json(items))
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
