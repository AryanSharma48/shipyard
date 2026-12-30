use crate::AppState;
use crate::auth::{AuthUser, is_admin_username};
use crate::error::ApiError;
use crate::models::{
    AccessRequest, AccessRequestStatus, DeploymentStatus, EdgeTelemetryRollup, UsageResponse,
    summarize_rollups,
};
use crate::routes::telemetry::{build_user_usage, current_month_start, rolling_24h_since};
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

const MAX_NOTE_LEN: usize = 500;

#[derive(Debug, Serialize)]
pub struct AdminUserProject {
    pub id: Uuid,
    pub name: String,
    pub repo_url: String,
    pub latest_deployment_status: Option<DeploymentStatus>,
    pub requests_24h: i64,
}

#[derive(Debug, Serialize)]
pub struct AdminAccessRequestItem {
    #[serde(flatten)]
    pub request: AccessRequest,
    pub projects: Vec<AdminUserProject>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<UsageResponse>,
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

    let now = Utc::now();
    let period_start = current_month_start(now);
    let since_24h = rolling_24h_since(now);
    let all_project_ids: Vec<Uuid> = all_projects.iter().map(|p| p.id).collect();
    let all_rollups = state
        .store
        .list_edge_telemetry_for_projects(&all_project_ids, since_24h)
        .await?;

    let mut rollups_by_project: HashMap<Uuid, Vec<EdgeTelemetryRollup>> = HashMap::new();
    for rollup in all_rollups {
        rollups_by_project
            .entry(rollup.project_id)
            .or_default()
            .push(rollup);
    }

    let mut items = Vec::with_capacity(requests.len());
    for req in requests {
        let mut projects = Vec::new();
        let mut telemetry = None;
        if req.status == AccessRequestStatus::Approved {
            let mut user_rollups = Vec::new();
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
                let project_rollups = rollups_by_project
                    .get(&project.id)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let requests_24h = project_rollups
                    .iter()
                    .fold(0i64, |acc, r| acc.saturating_add(r.request_count));
                user_rollups.extend_from_slice(project_rollups);

                projects.push(AdminUserProject {
                    id: project.id,
                    name: project.name.clone(),
                    repo_url: project.repo_url.clone(),
                    latest_deployment_status,
                    requests_24h,
                });
            }

            let edge_24h = summarize_rollups(&user_rollups);
            // shortcut: per-user compute lookup in loop; fold into a single grouped SQL query if approved user count grows large
            telemetry = Some(
                build_user_usage(
                    &state,
                    req.github_id,
                    &req.username,
                    period_start,
                    now,
                    edge_24h,
                )
                .await?,
            );
        }
        items.push(AdminAccessRequestItem {
            request: req,
            projects,
            telemetry,
        });
    }

    Ok(Json(items))
}

async fn set_access_request_status(
    state: AppState,
    caller: Option<Extension<AuthUser>>,
    github_id: i64,
    status: AccessRequestStatus,
) -> Result<Json<AccessRequest>, ApiError> {
    require_admin(&state, caller.as_deref())?;
    let updated = state
        .store
        .update_access_request_status(github_id, status)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Access request {github_id} not found")))?;
    Ok(Json(updated))
}

/// POST /admin/access-requests/{github_id}/approve — Approve a user's access request (admin only).
pub async fn approve_access_request(
    State(state): State<AppState>,
    caller: Option<Extension<AuthUser>>,
    Path(github_id): Path<i64>,
) -> Result<Json<AccessRequest>, ApiError> {
    set_access_request_status(state, caller, github_id, AccessRequestStatus::Approved).await
}

/// POST /admin/access-requests/{github_id}/reject — Reject a user's access request (admin only).
pub async fn reject_access_request(
    State(state): State<AppState>,
    caller: Option<Extension<AuthUser>>,
    Path(github_id): Path<i64>,
) -> Result<Json<AccessRequest>, ApiError> {
    set_access_request_status(state, caller, github_id, AccessRequestStatus::Rejected).await
}
