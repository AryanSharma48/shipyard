use crate::AppState;
use crate::adapter::ecs::{is_reserved_project_slug, slugify_project_name};
use crate::auth::AuthUser;
use crate::builder::{RepoInspection, inspect_github_repo, parse_github_owner_repo};
use crate::cloudflare::EdgeRouteRecord;
use crate::error::ApiError;
use crate::github_app::GitHubInstallationRepo;
use crate::models::{
    CreateProjectRequest, InspectRepoRequest, MAX_PROJECT_NAME_LEN, Project, ProjectMode,
    ProjectUpdate, UpdateProjectRequest, default_edge_cache_enabled, default_eval_gate_enabled,
    normalize_root_dir, normalize_subdomain,
};
use crate::orchestrator::resolve_edge_backend_url;
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::Utc;
use serde::Serialize;
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct GitHubInstallationStatus {
    pub configured: bool,
    pub installed: bool,
    pub installation_id: Option<i64>,
    pub repositories: Vec<GitHubInstallationRepo>,
}

pub async fn get_github_installation(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
) -> Result<Json<GitHubInstallationStatus>, ApiError> {
    let Some(app) = &state.github_app else {
        return Ok(Json(GitHubInstallationStatus {
            configured: false,
            installed: false,
            installation_id: None,
            repositories: Vec::new(),
        }));
    };

    let Some(Extension(user)) = auth_user else {
        return Ok(Json(GitHubInstallationStatus {
            configured: true,
            installed: false,
            installation_id: None,
            repositories: Vec::new(),
        }));
    };

    let inst = match app.lookup_user_installation(&user.username).await {
        Ok(Some(inst)) if inst.account_id == Some(user.github_id) => inst,
        Ok(_) => {
            return Ok(Json(GitHubInstallationStatus {
                configured: true,
                installed: false,
                installation_id: None,
                repositories: Vec::new(),
            }));
        }
        Err(err) => {
            eprintln!(
                "Warning: GitHub App user installation lookup failed for '{}': {err}",
                user.username
            );
            return Ok(Json(GitHubInstallationStatus {
                configured: true,
                installed: false,
                installation_id: None,
                repositories: Vec::new(),
            }));
        }
    };

    let repositories = match app.list_installation_repos(inst.id).await {
        Ok(repos) => repos,
        Err(err) => {
            eprintln!(
                "Warning: failed to list repositories for installation {}: {err}",
                inst.id
            );
            Vec::new()
        }
    };

    Ok(Json(GitHubInstallationStatus {
        configured: true,
        installed: true,
        installation_id: Some(inst.id),
        repositories,
    }))
}

pub(crate) async fn get_owned_project(
    state: &AppState,
    project_id: Uuid,
    user: Option<&AuthUser>,
) -> Result<Project, ApiError> {
    let project =
        state.store.get_project(project_id).await?.ok_or_else(|| {
            ApiError::NotFound(format!("Project with ID '{project_id}' not found"))
        })?;

    if let Some(auth_user) = user
        && project.owner_github_id != Some(auth_user.github_id)
    {
        return Err(ApiError::NotFound(format!(
            "Project with ID '{project_id}' not found"
        )));
    }

    Ok(project)
}

pub async fn create_project(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
    Json(payload): Json<CreateProjectRequest>,
) -> Result<(StatusCode, Json<Project>), ApiError> {
    payload.validate()?;
    let root_dir = normalize_root_dir(payload.root_dir.as_deref())?;
    let frontend_root_dir = normalize_root_dir(payload.frontend_root_dir.as_deref())?;
    let frontend_build_output = normalize_root_dir(payload.frontend_build_output.as_deref())?;
    let backend_root_dir = normalize_root_dir(payload.backend_root_dir.as_deref())?;
    let subdomain = normalize_subdomain(payload.subdomain.as_deref())?;
    let frontend_repo_url = payload
        .frontend_repo_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    if state
        .store
        .find_project_by_repo(&payload.repo_url)
        .await?
        .is_some()
    {
        return Err(ApiError::Conflict(
            "Repository is already connected to a project".to_string(),
        ));
    }
    if let Some(frontend_repo) = frontend_repo_url.as_deref()
        && state
            .store
            .find_project_by_repo(frontend_repo)
            .await?
            .is_some()
    {
        return Err(ApiError::Conflict(
            "Frontend repository is already connected to a project".to_string(),
        ));
    }
    if let Some(sub) = subdomain.as_deref() {
        if is_reserved_project_slug(sub) {
            return Err(ApiError::BadRequest(format!(
                "Subdomain '{sub}' is reserved"
            )));
        }
        if state.store.public_name_exists(sub, None).await? {
            return Err(ApiError::Conflict(format!(
                "Subdomain '{sub}' is already in use"
            )));
        }
    }

    let base_name = payload.name.trim().to_string();
    let base_slug = slugify_project_name(&base_name);
    if base_slug.is_empty() {
        return Err(ApiError::BadRequest(
            "Project name must contain at least one letter or digit".to_string(),
        ));
    }
    if is_reserved_project_slug(&base_slug) {
        return Err(ApiError::BadRequest(format!(
            "Project name '{base_slug}' is reserved"
        )));
    }

    let mut final_name = base_name.clone();
    if state.store.public_name_exists(&base_slug, None).await? {
        let mut resolved = None;
        for _ in 0..5 {
            let suffix = &Uuid::new_v4().simple().to_string()[..4];
            let suffix_base: String = base_name
                .chars()
                .take(MAX_PROJECT_NAME_LEN - suffix.len() - 1)
                .collect();
            let candidate = format!("{suffix_base}-{suffix}");
            let candidate_slug = slugify_project_name(&candidate);
            if !state
                .store
                .public_name_exists(&candidate_slug, None)
                .await?
                && subdomain.as_deref() != Some(candidate_slug.as_str())
            {
                resolved = Some(candidate);
                break;
            }
        }
        final_name = resolved.ok_or_else(|| {
            ApiError::Conflict(format!("Project URL '/apps/{base_slug}' is not available"))
        })?;
    }

    let caller_github_id = auth_user.as_ref().map(|Extension(u)| u.github_id);
    let github_installation_id = if let Some(app) = &state.github_app
        && let Ok((owner, repo)) = parse_github_owner_repo(payload.repo_url.trim())
    {
        match app.lookup_repo_installation(&owner, &repo).await {
            Ok(Some(inst)) if caller_github_id.is_none() || inst.account_id == caller_github_id => {
                Some(inst.id)
            }
            Ok(_) => None,
            Err(err) => {
                eprintln!(
                    "Warning: GitHub App installation lookup failed for {owner}/{repo}: {err}"
                );
                None
            }
        }
    } else {
        None
    };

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
        project_mode: payload.project_mode.unwrap_or(ProjectMode::Backend),
        frontend_repo_url,
        frontend_root_dir,
        frontend_build_output,
        backend_root_dir,
        strip_api_prefix: payload.strip_api_prefix.unwrap_or(false),
        edge_cache_enabled: payload
            .edge_cache_enabled
            .unwrap_or_else(default_edge_cache_enabled),
        eval_gate_enabled: payload
            .eval_gate_enabled
            .unwrap_or_else(default_eval_gate_enabled),
        subdomain,
        owner_github_id: auth_user.as_ref().map(|Extension(u)| u.github_id),
        owner_username: auth_user.map(|Extension(u)| u.username),
        github_installation_id,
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
        Some(Extension(user)) => state.store.list_projects_by_owner(user.github_id).await?,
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
    let existing = get_owned_project(&state, id, auth_user.as_deref()).await?;

    if let Some(requested_mode) = payload.project_mode
        && requested_mode != existing.project_mode
    {
        return Err(ApiError::BadRequest(
            "Project mode cannot be changed after creation".to_string(),
        ));
    }

    let name = match payload.name {
        Some(raw_name) => {
            let trimmed = raw_name.trim().to_string();
            let slug = slugify_project_name(&trimmed);
            if slug.is_empty() {
                return Err(ApiError::BadRequest(
                    "Project name must contain at least one letter or digit".to_string(),
                ));
            }
            if is_reserved_project_slug(&slug) {
                return Err(ApiError::BadRequest(format!(
                    "Project name '{slug}' is reserved"
                )));
            }
            if state.store.public_name_exists(&slug, Some(id)).await? {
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
    let frontend_repo_url = match payload.frontend_repo_url {
        Some(opt) => {
            let cleaned = opt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if let Some(repo) = cleaned.as_deref()
                && let Some(existing) = state.store.find_project_by_repo(repo).await?
                && existing.id != id
            {
                return Err(ApiError::Conflict(
                    "Frontend repository is already connected to another project".to_string(),
                ));
            }
            Some(cleaned)
        }
        None => None,
    };
    let frontend_root_dir = match payload.frontend_root_dir {
        Some(opt) => Some(normalize_root_dir(opt.as_deref())?),
        None => None,
    };
    let frontend_build_output = match payload.frontend_build_output {
        Some(opt) => Some(normalize_root_dir(opt.as_deref())?),
        None => None,
    };
    let backend_root_dir = match payload.backend_root_dir {
        Some(opt) => Some(normalize_root_dir(opt.as_deref())?),
        None => None,
    };
    let subdomain = match payload.subdomain {
        Some(opt) => {
            let normalized = normalize_subdomain(opt.as_deref())?;
            if let Some(sub) = normalized.as_deref() {
                if is_reserved_project_slug(sub) {
                    return Err(ApiError::BadRequest(format!(
                        "Subdomain '{sub}' is reserved"
                    )));
                }
                if state.store.public_name_exists(sub, Some(id)).await? {
                    return Err(ApiError::Conflict(format!(
                        "Subdomain '{sub}' is already in use"
                    )));
                }
            }
            Some(normalized)
        }
        None => None,
    };

    let patch = ProjectUpdate {
        name,
        default_branch,
        root_dir,
        project_mode: payload.project_mode,
        frontend_repo_url,
        frontend_root_dir,
        frontend_build_output,
        backend_root_dir,
        strip_api_prefix: payload.strip_api_prefix,
        edge_cache_enabled: payload.edge_cache_enabled,
        eval_gate_enabled: payload.eval_gate_enabled,
        subdomain,
    };

    let kv_fields_requested = patch.name.is_some()
        || patch.subdomain.is_some()
        || patch.strip_api_prefix.is_some()
        || patch.edge_cache_enabled.is_some();
    let updated = state.store.update_project(id, patch).await?;
    sync_project_kv_on_update(&state, &existing, &updated, kv_fields_requested).await?;
    Ok(Json(updated))
}

pub async fn delete_project(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let project = get_owned_project(&state, id, auth_user.as_deref()).await?;
    state.store.delete_project(id).await?;
    if let (Some(kv), Some(sub)) = (&state.cf_kv, project.effective_subdomain())
        && let Err(err) = kv.delete_route(&sub).await
    {
        eprintln!(
            "Warning: failed to delete Cloudflare KV route '{sub}' for deleted project {}: {err}",
            project.id
        );
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn sync_project_kv_on_update(
    state: &AppState,
    existing: &Project,
    updated: &Project,
    kv_fields_requested: bool,
) -> Result<(), ApiError> {
    let Some(kv) = &state.cf_kv else {
        return Ok(());
    };

    let old_sub = existing.effective_subdomain();
    let new_sub = updated.effective_subdomain();
    let kv_changed = old_sub != new_sub
        || existing.strip_api_prefix != updated.strip_api_prefix
        || existing.edge_cache_enabled != updated.edge_cache_enabled;

    if !kv_changed && !kv_fields_requested {
        return Ok(());
    }

    let existing_route = match old_sub.as_deref() {
        Some(sub) => kv.get_route(sub).await?,
        None => None,
    };

    let healthy = state
        .store
        .find_healthy_deployment(updated.id, "production")
        .await?;

    let next_route = if let Some(mut route) = existing_route.clone() {
        route.strip_api_prefix = updated.strip_api_prefix;
        route.cache_enabled = updated.edge_cache_enabled;
        if let Some(ref dep) = healthy
            && let Some(fresh_url) = resolve_edge_backend_url(updated, dep)
        {
            route.backend_url = Some(fresh_url);
        }
        Some(route)
    } else if let Some(ref dep) = healthy {
        let active_deploy = match updated.project_mode {
            ProjectMode::Static | ProjectMode::Fullstack => dep.frontend_deploy_prefix.clone(),
            ProjectMode::Backend => None,
        };
        let backend_url = resolve_edge_backend_url(updated, dep);
        let candidate = EdgeRouteRecord {
            project_id: updated.id,
            mode: updated.project_mode,
            active_deploy,
            backend_url,
            strip_api_prefix: updated.strip_api_prefix,
            cache_enabled: updated.edge_cache_enabled,
        };
        candidate.validate().ok().map(|()| candidate)
    } else {
        None
    };

    // Write the new subdomain key before deleting the old one so renames have zero downtime.
    if let (Some(sub), Some(route)) = (new_sub.as_deref(), next_route.as_ref())
        && (old_sub != new_sub || existing_route.as_ref() != Some(route))
    {
        kv.put_route(sub, route).await?;
    }

    if old_sub != new_sub
        && let Some(old) = old_sub.as_deref()
        && let Err(err) = kv.delete_route(old).await
    {
        eprintln!(
            "Warning: failed to delete old Cloudflare KV route '{old}' after rename for project {}: {err}",
            updated.id
        );
    }

    Ok(())
}

pub async fn inspect_project_repo(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
    Json(payload): Json<InspectRepoRequest>,
) -> Result<Json<RepoInspection>, ApiError> {
    let repo_url = payload.repo_url.trim();
    if repo_url.is_empty() {
        return Err(ApiError::BadRequest(
            "Repository URL cannot be empty".to_string(),
        ));
    }

    let caller_github_id = auth_user.as_ref().map(|Extension(u)| u.github_id);
    let cached_id = match state.store.find_project_by_repo(repo_url).await {
        Ok(Some(p)) if caller_github_id.is_none() || p.owner_github_id == caller_github_id => {
            p.github_installation_id
        }
        _ => None,
    };

    let access_token = if let Some(app) = &state.github_app
        && let Ok((owner, repo)) = parse_github_owner_repo(repo_url)
    {
        app.token_for_repo(&owner, &repo, cached_id, caller_github_id)
            .await
            .map(|resolved| resolved.map(|(_, token)| token))
            .map_err(|err| {
                ApiError::Internal(format!(
                    "GitHub App token mint failed during inspect for {owner}/{repo}: {err}"
                ))
            })?
    } else {
        None
    };

    let inspection = inspect_github_repo(
        &crate::aws::default_http_client(),
        &state.github_api_base,
        access_token.as_deref(),
        repo_url,
        payload.branch.as_deref(),
    )
    .await?;

    Ok(Json(inspection))
}
