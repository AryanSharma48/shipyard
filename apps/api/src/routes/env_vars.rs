use crate::AppState;
use crate::auth::AuthUser;
use crate::error::ApiError;
use crate::models::{
    BuildTarget, EnvScopeQuery, MaskedEnvVar, Project, ProjectEnvVarsResponse, ProjectMode,
    UpsertEnvVarsRequest, normalize_environment, validate_env_key,
};
use crate::routes::projects::get_owned_project;
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use uuid::Uuid;

fn resolve_env_target(
    project: &Project,
    requested: Option<BuildTarget>,
) -> Result<BuildTarget, ApiError> {
    let default_target = match project.project_mode {
        ProjectMode::Static => BuildTarget::Frontend,
        ProjectMode::Backend | ProjectMode::Fullstack => BuildTarget::Backend,
    };
    let target = requested.unwrap_or(default_target);
    if !project.project_mode.allows_target(target) {
        return Err(ApiError::BadRequest(format!(
            "Environment variable target '{}' is not allowed for project mode '{}'",
            target.as_str(),
            project.project_mode.as_str()
        )));
    }
    Ok(target)
}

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

    let project = get_owned_project(&state, project_id, auth_user.as_deref()).await?;
    let target = resolve_env_target(&project, payload.target.or(query.target))?;

    let saved = state
        .store
        .upsert_env_vars_for_target(project_id, &env, target, &payload.variables)
        .await?;

    let variables = saved.iter().map(MaskedEnvVar::from_env_var).collect();

    Ok(Json(ProjectEnvVarsResponse {
        project_id,
        environment: env,
        target,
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

    let project = get_owned_project(&state, project_id, auth_user.as_deref()).await?;
    let target = resolve_env_target(&project, query.target)?;

    let vars = state
        .store
        .list_env_vars_for_target(project_id, &env, target)
        .await?;
    let variables = vars.iter().map(MaskedEnvVar::from_env_var).collect();

    Ok(Json(ProjectEnvVarsResponse {
        project_id,
        environment: env,
        target,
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

    let project = get_owned_project(&state, project_id, auth_user.as_deref()).await?;
    let target = resolve_env_target(&project, query.target)?;

    let deleted = state
        .store
        .delete_env_var_for_target(project_id, &env, target, &key)
        .await?;

    if !deleted {
        return Err(ApiError::NotFound(format!(
            "Environment variable '{key}' not found in environment '{env}'"
        )));
    }

    Ok(StatusCode::NO_CONTENT)
}
