use crate::AppState;
use crate::adapter::ecs::slugify_project_name;
use crate::auth::AuthUser;
use crate::builder::{RepoInspection, inspect_github_repo};
use crate::error::ApiError;
use crate::models::{
    CreateProjectRequest, InspectRepoRequest, Project, UpdateProjectRequest, normalize_root_dir,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::Utc;
use uuid::Uuid;

pub(crate) async fn get_owned_project(
    state: &AppState,
    project_id: Uuid,
    user: Option<&AuthUser>,
) -> Result<Project, ApiError> {
    let project =
        state.store.get_project(project_id).await?.ok_or_else(|| {
            ApiError::NotFound(format!("Project with ID '{project_id}' not found"))
        })?;

    if let Some(auth_user) = user {
        let is_owner = project
            .owner_username
            .as_deref()
            .is_some_and(|owner| owner.eq_ignore_ascii_case(&auth_user.username));
        if !is_owner {
            return Err(ApiError::NotFound(format!(
                "Project with ID '{project_id}' not found"
            )));
        }
    }

    Ok(project)
}

async fn is_slug_taken(
    state: &AppState,
    slug: &str,
    exclude_id: Option<Uuid>,
) -> Result<bool, ApiError> {
    let projects = state.store.list_projects().await?;
    Ok(projects
        .iter()
        .any(|p| Some(p.id) != exclude_id && slugify_project_name(&p.name) == slug))
}

pub async fn create_project(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
    Json(payload): Json<CreateProjectRequest>,
) -> Result<(StatusCode, Json<Project>), ApiError> {
    payload.validate()?;
    let root_dir = normalize_root_dir(payload.root_dir.as_deref())?;

    let base_name = payload.name.trim().to_string();
    let base_slug = slugify_project_name(&base_name);
    if base_slug.is_empty() {
        return Err(ApiError::BadRequest(
            "Project name must contain at least one letter or digit".to_string(),
        ));
    }

    let mut final_name = base_name.clone();
    if is_slug_taken(&state, &base_slug, None).await? {
        let mut resolved = None;
        for _ in 0..5 {
            let suffix = &Uuid::new_v4().simple().to_string()[..4];
            let candidate = format!("{base_name}-{suffix}");
            let candidate_slug = slugify_project_name(&candidate);
            if !is_slug_taken(&state, &candidate_slug, None).await? {
                resolved = Some(candidate);
                break;
            }
        }
        final_name = resolved.ok_or_else(|| {
            ApiError::Conflict(format!("Project URL '/apps/{base_slug}' is not available"))
        })?;
    }

    let now = Utc::now();
    let project = Project {
        id: Uuid::new_v4(),
        name: final_name,
        repo_url: payload.repo_url.trim().to_string(),
        default_branch: payload
            .default_branch
            .map(|b| b.trim().to_string())
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| "main".to_string()),
        root_dir,
        owner_username: auth_user.map(|Extension(u)| u.username),
        created_at: now,
        updated_at: now,
    };

    let created = state.store.create_project(project).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn list_projects(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
) -> Result<Json<Vec<Project>>, ApiError> {
    let projects = match auth_user {
        Some(Extension(user)) => state.store.list_projects_by_owner(&user.username).await?,
        None => state.store.list_projects().await?,
    };
    Ok(Json(projects))
}

pub async fn get_project(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
    Path(id): Path<Uuid>,
) -> Result<Json<Project>, ApiError> {
    let project = get_owned_project(&state, id, auth_user.as_deref()).await?;
    Ok(Json(project))
}

pub async fn update_project(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
    Path(id): Path<Uuid>,
    Json(payload): Json<UpdateProjectRequest>,
) -> Result<Json<Project>, ApiError> {
    payload.validate()?;
    get_owned_project(&state, id, auth_user.as_deref()).await?;

    let name = match payload.name {
        Some(raw_name) => {
            let trimmed = raw_name.trim().to_string();
            let slug = slugify_project_name(&trimmed);
            if slug.is_empty() {
                return Err(ApiError::BadRequest(
                    "Project name must contain at least one letter or digit".to_string(),
                ));
            }
            if is_slug_taken(&state, &slug, Some(id)).await? {
                return Err(ApiError::Conflict(format!(
                    "Project URL '/apps/{slug}' is not available"
                )));
            }
            Some(trimmed)
        }
        None => None,
    };

    let default_branch = payload.default_branch.map(|b| b.trim().to_string());
    let root_dir = match payload.root_dir {
        Some(opt) => Some(normalize_root_dir(opt.as_deref())?),
        None => None,
    };

    let updated = state
        .store
        .update_project(id, name, default_branch, root_dir)
        .await?;
    Ok(Json(updated))
}

pub async fn delete_project(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    get_owned_project(&state, id, auth_user.as_deref()).await?;
    let deleted = state.store.delete_project(id).await?;
    if !deleted {
        return Err(ApiError::NotFound(format!(
            "Project with ID '{id}' not found"
        )));
    }
    Ok(StatusCode::NO_CONTENT)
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
