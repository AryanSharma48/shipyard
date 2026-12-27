use crate::AppState;
use crate::auth::{AuthUser, constant_time_eq, is_admin_username};
use crate::error::ApiError;
use crate::models::{
    EdgeTelemetryBatchRequest, ProjectTelemetryResponse, UsageResponse, summarize_rollups,
    truncate_to_hour,
};
use crate::routes::projects::get_owned_project;
use axum::{
    Extension, Json,
    body::Bytes,
    extract::{Path, Query, State},
    http::HeaderMap,
};
use chrono::{DateTime, Datelike, TimeDelta, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const INTERNAL_SECRET_HEADER: &str = "x-shipyard-internal-secret";
const MAX_TELEMETRY_BATCH_SIZE: usize = 500;
const DEFAULT_WINDOW_HOURS: i64 = 24;
const MAX_WINDOW_HOURS: i64 = 168;

#[derive(Debug, Deserialize)]
pub struct TelemetryQuery {
    pub hours: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct IngestTelemetryResponse {
    pub accepted: u64,
}

fn current_month_start(now: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(now.year(), now.month(), 1, 0, 0, 0)
        .single()
        .unwrap_or(now)
}

pub async fn ingest_edge_telemetry(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<IngestTelemetryResponse>, ApiError> {
    let expected = state
        .edge_internal_secret
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::Unauthorized("Edge telemetry ingestion is not configured".to_string())
        })?;

    let provided = headers
        .get(INTERNAL_SECRET_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::Unauthorized("Missing internal telemetry secret".to_string()))?;

    if !constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
        return Err(ApiError::Unauthorized(
            "Invalid internal telemetry secret".to_string(),
        ));
    }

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

    let Some(Extension(user)) = auth_user else {
        return Ok(Json(UsageResponse {
            period_start,
            fargate_seconds_used: 0,
            monthly_fargate_seconds_limit: None,
            remaining_seconds: None,
            usage_percent: None,
            wake_count: 0,
            active_tasks: 0,
            is_admin: true,
        }));
    };

    let is_admin = is_admin_username(
        state.oauth.allowed_github_username.as_deref(),
        &user.username,
    );
    let totals = state
        .store
        .get_user_monthly_compute_usage(user.github_id, period_start, now)
        .await?;

    let effective_limit = match state.store.get_user_limit(user.github_id).await? {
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

    Ok(Json(UsageResponse {
        period_start,
        fargate_seconds_used: totals.fargate_seconds_used,
        monthly_fargate_seconds_limit: effective_limit,
        remaining_seconds,
        usage_percent,
        wake_count: totals.wake_count,
        active_tasks: totals.active_tasks,
        is_admin,
    }))
}
use crate::AppState;
use crate::auth::{AuthUser, constant_time_eq, is_admin_username};
use crate::error::ApiError;
use crate::models::{
    EdgeTelemetryBatchRequest, ProjectTelemetryResponse, UsageResponse, summarize_rollups,
    truncate_to_hour,
};
use crate::routes::projects::get_owned_project;
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::HeaderMap,
};
use chrono::{DateTime, Datelike, TimeDelta, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const INTERNAL_SECRET_HEADER: &str = "x-shipyard-internal-secret";
const MAX_TELEMETRY_BATCH_SIZE: usize = 500;
const DEFAULT_WINDOW_HOURS: i64 = 24;
const MAX_WINDOW_HOURS: i64 = 168;

#[derive(Debug, Deserialize)]
pub struct TelemetryQuery {
    pub hours: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct IngestTelemetryResponse {
    pub accepted: u64,
}

fn current_month_start(now: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(now.year(), now.month(), 1, 0, 0, 0)
        .single()
        .unwrap_or(now)
}

pub async fn ingest_edge_telemetry(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<EdgeTelemetryBatchRequest>,
) -> Result<Json<IngestTelemetryResponse>, ApiError> {
    let expected = state
        .edge_internal_secret
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::Unauthorized("Edge telemetry ingestion is not configured".to_string())
        })?;

    let provided = headers
        .get(INTERNAL_SECRET_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::Unauthorized("Missing internal telemetry secret".to_string()))?;

    if !constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
        return Err(ApiError::Unauthorized(
            "Invalid internal telemetry secret".to_string(),
        ));
    }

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

    let Some(Extension(user)) = auth_user else {
        return Ok(Json(UsageResponse {
            period_start,
            fargate_seconds_used: 0,
            monthly_fargate_seconds_limit: None,
            remaining_seconds: None,
            usage_percent: None,
            wake_count: 0,
            active_tasks: 0,
            is_admin: true,
        }));
    };

    let is_admin = is_admin_username(
        state.oauth.allowed_github_username.as_deref(),
        &user.username,
    );
    let totals = state
        .store
        .get_user_monthly_compute_usage(user.github_id, period_start, now)
        .await?;

    let effective_limit = match state.store.get_user_limit(user.github_id).await? {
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

    Ok(Json(UsageResponse {
        period_start,
        fargate_seconds_used: totals.fargate_seconds_used,
        monthly_fargate_seconds_limit: effective_limit,
        remaining_seconds,
        usage_percent,
        wake_count: totals.wake_count,
        active_tasks: totals.active_tasks,
        is_admin,
    }))
}

