use crate::AppState;
use crate::auth::AuthUser;
use crate::error::ApiError;
use crate::models::{CreateDeploymentRequest, Deployment};
use crate::routes::projects::get_owned_project;
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use uuid::Uuid;

pub async fn create_deployment(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
    Json(payload): Json<CreateDeploymentRequest>,
) -> Result<(StatusCode, Json<Deployment>), ApiError> {
    payload.validate()?;
    get_owned_project(&state, payload.project_id, auth_user.as_deref()).await?;

    let deployment = crate::orchestrator::execute_deployment(
        &state.store,
        &state.adapter,
        payload.project_id,
        &payload.commit_sha,
        payload.target_type,
        payload.build_id,
        payload.environment.as_deref(),
    )
    .await?;

    Ok((StatusCode::CREATED, Json(deployment)))
}

pub async fn get_deployment(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
    Path(id): Path<Uuid>,
) -> Result<Json<Deployment>, ApiError> {
    let deployment = state
        .store
        .get_deployment(id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Deployment with ID '{id}' not found")))?;

    if let Some(user) = auth_user.as_deref() {
        get_owned_project(&state, deployment.project_id, Some(user)).await?;
    }

    Ok(Json(deployment))
}

#[derive(Debug, Deserialize)]
pub struct ListLimitQuery {
    pub limit: Option<i64>,
}

pub async fn list_project_deployments(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
    Path(project_id): Path<Uuid>,
    Query(query): Query<ListLimitQuery>,
) -> Result<Json<Vec<Deployment>>, ApiError> {
    get_owned_project(&state, project_id, auth_user.as_deref()).await?;

    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let deployments = state
        .store
        .list_deployments_by_project(project_id, limit)
        .await?;
    Ok(Json(deployments))
}

pub async fn rollback_deployment(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
    Path(id): Path<Uuid>,
) -> Result<Json<Deployment>, ApiError> {
    let existing = state
        .store
        .get_deployment(id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Deployment with ID '{id}' not found")))?;

    get_owned_project(&state, existing.project_id, auth_user.as_deref()).await?;

    let rolled_back =
        crate::orchestrator::execute_rollback(&state.store, &state.adapter, existing).await?;
    Ok(Json(rolled_back))
}
