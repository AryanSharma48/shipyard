use crate::AppState;
use crate::auth::{AuthUser, constant_time_eq, is_admin_username};
use crate::error::ApiError;
use crate::models::{
    EdgeTelemetryBatchRequest, Project, ProjectMode, ProjectTelemetryResponse,
    ProjectTelemetrySummary, UsageResponse, summarize_rollups, truncate_to_hour,
};
use crate::routes::projects::get_owned_project;
use axum::{
    Extension, Json,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Datelike, TimeDelta, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

pub const INTERNAL_SECRET_HEADER: &str = "x-shipyard-internal-secret";
const MAX_TELEMETRY_BATCH_SIZE: usize = 500;
const DEFAULT_WINDOW_HOURS: i64 = 24;
const MAX_WINDOW_HOURS: i64 = 168;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComputeCapExceeded {
    pub used_seconds: i64,
    pub limit_seconds: i64,
}

fn verify_internal_secret(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    let expected = state
        .edge_internal_secret
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::Unauthorized("Edge internal secret is not configured".to_string())
        })?;

    let provided = headers
        .get(INTERNAL_SECRET_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::Unauthorized("Missing internal secret".to_string()))?;

    if !constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
        return Err(ApiError::Unauthorized(
            "Invalid internal secret".to_string(),
        ));
    }

    Ok(())
}

/// Checks whether a project's owner has reached their monthly Fargate compute cap.
/// Static projects, unowned local projects, and uncapped/admin users always return `Ok(None)`.
pub(crate) async fn check_project_compute_cap(
    state: &AppState,
    project: &Project,
) -> Result<Option<ComputeCapExceeded>, ApiError> {
    if project.project_mode == ProjectMode::Static {
        return Ok(None);
    }
    let Some(owner_github_id) = project.owner_github_id else {
        return Ok(None);
    };

    let is_admin = project.owner_username.as_deref().is_some_and(|username| {
        is_admin_username(state.oauth.allowed_github_username.as_deref(), username)
    });

    let effective_limit = match state.store.get_user_limit(owner_github_id).await? {
        Some(custom) => custom.monthly_fargate_seconds_limit,
        None if is_admin => None,
        None => state.default_monthly_fargate_seconds_limit,
    };

    let Some(limit_seconds) = effective_limit else {
        return Ok(None);
    };

    let now = Utc::now();
    let period_start = current_month_start(now);
    let totals = state
        .store
        .get_user_monthly_compute_usage(owner_github_id, period_start, now)
        .await?;

    if totals.fargate_seconds_used >= limit_seconds {
        Ok(Some(ComputeCapExceeded {
            used_seconds: totals.fargate_seconds_used,
            limit_seconds,
        }))
    } else {
        Ok(None)
    }
}

#[derive(Debug, Deserialize)]
pub struct TelemetryQuery {
    pub hours: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct IngestTelemetryResponse {
    pub accepted: u64,
}

pub(crate) fn current_month_start(now: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(now.year(), now.month(), 1, 0, 0, 0)
        .single()
        .unwrap_or(now)
}

pub(crate) fn rolling_24h_since(now: DateTime<Utc>) -> DateTime<Utc> {
    truncate_to_hour(now - TimeDelta::hours(DEFAULT_WINDOW_HOURS - 1))
}

pub(crate) async fn build_user_usage(
    state: &AppState,
    github_id: i64,
    username: &str,
    period_start: DateTime<Utc>,
    now: DateTime<Utc>,
    edge_24h: ProjectTelemetrySummary,
) -> Result<UsageResponse, ApiError> {
    let is_admin = is_admin_username(state.oauth.allowed_github_username.as_deref(), username);
    let totals = state
        .store
        .get_user_monthly_compute_usage(github_id, period_start, now)
        .await?;

    let effective_limit = match state.store.get_user_limit(github_id).await? {
        Some(custom) => custom.monthly_fargate_seconds_limit,
        None if is_admin => None,
        None => state.default_monthly_fargate_seconds_limit,
    };

    let (remaining_seconds, usage_percent) = match effective_limit {
        Some(limit) if limit > 0 => {
            let remaining = (limit - totals.fargate_seconds_used).max(0);
            let pct = ((totals.fargate_seconds_used as f64 / limit as f64) * 100.0).min(100.0);
            (Some(remaining), Some(pct))
        }
        Some(_) => (Some(0), Some(100.0)),
        None => (None, None),
    };

    Ok(UsageResponse {
        period_start,
        fargate_seconds_used: totals.fargate_seconds_used,
        monthly_fargate_seconds_limit: effective_limit,
        remaining_seconds,
        usage_percent,
        wake_count: totals.wake_count,
        active_tasks: totals.active_tasks,
        is_admin,
        edge_24h,
    })
}

pub async fn ingest_edge_telemetry(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<IngestTelemetryResponse>, ApiError> {
    verify_internal_secret(&state, &headers)?;

    let payload: EdgeTelemetryBatchRequest = serde_json::from_slice(&body)
        .map_err(|e| ApiError::BadRequest(format!("Invalid telemetry payload: {e}")))?;

    if payload.events.len() > MAX_TELEMETRY_BATCH_SIZE {
        return Err(ApiError::BadRequest(format!(
            "Telemetry batch exceeds maximum of {MAX_TELEMETRY_BATCH_SIZE} events"
        )));
    }

    if payload.events.is_empty() {
        return Ok(Json(IngestTelemetryResponse { accepted: 0 }));
    }

    let now = Utc::now();
    let rollups: Vec<_> = payload
        .events
        .into_iter()
        .map(|ev| ev.into_rollup(now))
        .collect();

    let accepted = state.store.upsert_edge_telemetry(&rollups).await?;
    Ok(Json(IngestTelemetryResponse { accepted }))
}

pub async fn wake_project_from_edge(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<Uuid>,
) -> Result<Response, ApiError> {
    verify_internal_secret(&state, &headers)?;

    let project = state
        .store
        .get_project(project_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Project '{project_id}' not found")))?;

    if project.project_mode == ProjectMode::Static {
        return Ok((
            StatusCode::OK,
            Json(json!({ "status": "skipped", "reason": "static_project" })),
        )
            .into_response());
    }

    if !state.adapter.is_awake(project.id, "production").await
        && let Some(cap) = check_project_compute_cap(&state, &project).await?
    {
        return Ok((
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({
                "error": "Monthly Fargate compute limit reached",
                "fargate_seconds_used": cap.used_seconds,
                "monthly_fargate_seconds_limit": cap.limit_seconds,
            })),
        )
            .into_response());
    }

    match state
        .adapter
        .resolve_upstream(project.id, "production")
        .await?
    {
        Some(_) => Ok((StatusCode::OK, Json(json!({ "status": "awake" }))).into_response()),
        None => Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "No active backend service found for project" })),
        )
            .into_response()),
    }
}

pub async fn get_project_telemetry(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
    Path(project_id): Path<Uuid>,
    Query(query): Query<TelemetryQuery>,
) -> Result<Json<ProjectTelemetryResponse>, ApiError> {
    let user_ref = auth_user.as_ref().map(|Extension(u)| u);
    let project = get_owned_project(&state, project_id, user_ref).await?;

    let window_hours = query
        .hours
        .unwrap_or(DEFAULT_WINDOW_HOURS)
        .clamp(1, MAX_WINDOW_HOURS);
    let since = truncate_to_hour(Utc::now() - TimeDelta::hours(window_hours - 1));
    let buckets = state.store.list_edge_telemetry(project.id, since).await?;
    let summary = summarize_rollups(&buckets);

    Ok(Json(ProjectTelemetryResponse {
        project_id: project.id,
        window_hours,
        summary,
        buckets,
    }))
}

pub async fn get_usage(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
) -> Result<Json<UsageResponse>, ApiError> {
    let now = Utc::now();
    let period_start = current_month_start(now);
    let since_24h = rolling_24h_since(now);

    let Some(Extension(user)) = auth_user else {
        let project_ids: Vec<Uuid> = state
            .store
            .list_projects()
            .await?
            .into_iter()
            .map(|p| p.id)
            .collect();
        let rollups = state
            .store
            .list_edge_telemetry_for_projects(&project_ids, since_24h)
            .await?;
        return Ok(Json(UsageResponse {
            period_start,
            fargate_seconds_used: 0,
            monthly_fargate_seconds_limit: None,
            remaining_seconds: None,
            usage_percent: None,
            wake_count: 0,
            active_tasks: 0,
            is_admin: true,
            edge_24h: summarize_rollups(&rollups),
        }));
    };

    let project_ids: Vec<Uuid> = state
        .store
        .list_projects_by_owner(user.github_id)
        .await?
        .into_iter()
        .map(|p| p.id)
        .collect();
    let rollups = state
        .store
        .list_edge_telemetry_for_projects(&project_ids, since_24h)
        .await?;
    let edge_24h = summarize_rollups(&rollups);

    let usage = build_user_usage(
        &state,
        user.github_id,
        &user.username,
        period_start,
        now,
        edge_24h,
    )
    .await?;
    Ok(Json(usage))
}
