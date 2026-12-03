use crate::AppState;
use crate::builder::{RepoInspection, inspect_github_repo};
use crate::error::ApiError;
use crate::models::{
    CreateProjectRequest, InspectRepoRequest, Project, UpdateProjectRequest, normalize_root_dir,
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::Utc;
use uuid::Uuid;

pub async fn create_project(
    State(state): State<AppState>,
    Json(payload): Json<CreateProjectRequest>,
) -> Result<(StatusCode, Json<Project>), ApiError> {
    payload.validate()?;
    let root_dir = normalize_root_dir(payload.root_dir.as_deref())?;

    let now = Utc::now();
    let project = Project {
        id: Uuid::new_v4(),
        name: payload.name.trim().to_string(),
        repo_url: payload.repo_url.trim().to_string(),
        default_branch: payload
            .default_branch
            .map(|b| b.trim().to_string())
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| "main".to_string()),
        root_dir,
        created_at: now,
        updated_at: now,
    };

    let created = state.store.create_project(project).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn list_projects(State(state): State<AppState>) -> Result<Json<Vec<Project>>, ApiError> {
    let projects = state.store.list_projects().await?;
    Ok(Json(projects))
}

pub async fn get_project(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Project>, ApiError> {
    let maybe_project: Option<Project> = state.store.get_project(id).await?;
    let project = maybe_project
        .ok_or_else(|| ApiError::NotFound(format!("Project with ID '{id}' not found")))?;

    Ok(Json(project))
}

pub async fn update_project(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(payload): Json<UpdateProjectRequest>,
) -> Result<Json<Project>, ApiError> {
    payload.validate()?;

    let default_branch = payload.default_branch.map(|b| b.trim().to_string());
    let root_dir = match payload.root_dir {
        Some(opt) => Some(normalize_root_dir(opt.as_deref())?),
        None => None,
    };

    let updated = state
        .store
        .update_project(id, default_branch, root_dir)
        .await?;
    Ok(Json(updated))
}

pub async fn inspect_project_repo(
    State(state): State<AppState>,
    Json(payload): Json<InspectRepoRequest>,
) -> Result<Json<RepoInspection>, ApiError> {
    let repo_url = payload.repo_url.trim();
    if repo_url.is_empty() {
        return Err(ApiError::BadRequest(
            "Repository URL cannot be empty".to_string(),
        ));
    }

    let inspection = inspect_github_repo(
        &crate::aws::default_http_client(),
        &state.github_api_base,
        state.github_token.as_deref(),
        repo_url,
        payload.branch.as_deref(),
    )
    .await?;

    Ok(Json(inspection))
}
