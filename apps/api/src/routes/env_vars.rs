use crate::AppState;
use crate::auth::AuthUser;
use crate::error::ApiError;
use crate::models::{
    EnvScopeQuery, MaskedEnvVar, ProjectEnvVarsResponse, UpsertEnvVarsRequest,
    normalize_environment, validate_env_key,
};
use crate::routes::projects::get_owned_project;
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use uuid::Uuid;

pub async fn upsert_project_env_vars(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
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

    get_owned_project(&state, project_id, auth_user.as_deref()).await?;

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
    auth_user: Option<Extension<AuthUser>>,
    Path(project_id): Path<Uuid>,
    Query(query): Query<EnvScopeQuery>,
) -> Result<Json<ProjectEnvVarsResponse>, ApiError> {
    let env = normalize_environment(query.environment.as_deref())?;

    get_owned_project(&state, project_id, auth_user.as_deref()).await?;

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
    auth_user: Option<Extension<AuthUser>>,
    Path((project_id, key)): Path<(Uuid, String)>,
    Query(query): Query<EnvScopeQuery>,
) -> Result<StatusCode, ApiError> {
    let env = normalize_environment(query.environment.as_deref())?;
    validate_env_key(&key)?;

    get_owned_project(&state, project_id, auth_user.as_deref()).await?;

    let deleted = state.store.delete_env_var(project_id, &env, &key).await?;

    if !deleted {
        return Err(ApiError::NotFound(format!(
            "Environment variable '{key}' not found in environment '{env}'"
        )));
    }

    Ok(StatusCode::NO_CONTENT)
}
