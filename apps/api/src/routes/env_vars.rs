use crate::AppState;
use crate::error::ApiError;
use crate::models::{
    EnvScopeQuery, MaskedEnvVar, ProjectEnvVarsResponse, UpsertEnvVarsRequest,
    normalize_environment, validate_env_key,
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use uuid::Uuid;

pub async fn upsert_project_env_vars(
    State(state): State<AppState>,
    Path(project_id): Path<Uuid>,
    Query(query): Query<EnvScopeQuery>,
    Json(payload): Json<UpsertEnvVarsRequest>,
) -> Result<Json<ProjectEnvVarsResponse>, ApiError> {
    payload.validate()?;

    let env = normalize_environment(
        payload
            .environment
            .as_deref()
            .or(query.environment.as_deref()),
    )?;

    state
        .store
        .get_project(project_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Project with ID '{project_id}' not found")))?;

    let saved = state
        .store
        .upsert_env_vars(project_id, &env, &payload.variables)
        .await?;

    let variables = saved.iter().map(MaskedEnvVar::from_env_var).collect();

    Ok(Json(ProjectEnvVarsResponse {
        project_id,
        environment: env,
        variables,
    }))
}

pub async fn list_project_env_vars(
    State(state): State<AppState>,
    Path(project_id): Path<Uuid>,
    Query(query): Query<EnvScopeQuery>,
) -> Result<Json<ProjectEnvVarsResponse>, ApiError> {
    let env = normalize_environment(query.environment.as_deref())?;

    state
        .store
        .get_project(project_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Project with ID '{project_id}' not found")))?;

    let vars = state.store.list_env_vars(project_id, &env).await?;
    let variables = vars.iter().map(MaskedEnvVar::from_env_var).collect();

    Ok(Json(ProjectEnvVarsResponse {
        project_id,
        environment: env,
        variables,
    }))
}

pub async fn delete_project_env_var(
    State(state): State<AppState>,
    Path((project_id, key)): Path<(Uuid, String)>,
    Query(query): Query<EnvScopeQuery>,
) -> Result<StatusCode, ApiError> {
    let env = normalize_environment(query.environment.as_deref())?;
    validate_env_key(&key)?;

    state
        .store
        .get_project(project_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Project with ID '{project_id}' not found")))?;

    let deleted = state.store.delete_env_var(project_id, &env, &key).await?;

    if !deleted {
        return Err(ApiError::NotFound(format!(
            "Environment variable '{key}' not found in environment '{env}'"
        )));
    }

    Ok(StatusCode::NO_CONTENT)
}
