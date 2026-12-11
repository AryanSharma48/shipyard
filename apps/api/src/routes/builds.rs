use crate::AppState;
use crate::auth::AuthUser;
use crate::builder::{parse_github_owner_repo, validate_commit_sha, validate_git_ref};
use crate::error::ApiError;
use crate::models::{Build, BuildLog, BuildStatus};
use crate::routes::projects::get_owned_project;
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use chrono::Utc;
use serde::Deserialize;
use uuid::Uuid;

#[derive(Debug, Default, Deserialize)]
pub struct TriggerBuildRequest {
    pub branch: Option<String>,
    pub commit_sha: Option<String>,
}

pub async fn get_build(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
    Path(id): Path<Uuid>,
) -> Result<Json<Build>, ApiError> {
    let build = state
        .store
        .get_build(id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Build with ID '{id}' not found")))?;

    if let Some(user) = auth_user.as_deref() {
        get_owned_project(&state, build.project_id, Some(user)).await?;
    }

    Ok(Json(build))
}

pub async fn get_build_logs(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
    Path(id): Path<Uuid>,
) -> Result<Json<BuildLog>, ApiError> {
    let build = state
        .store
        .get_build(id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Build with ID '{id}' not found")))?;

    if let Some(user) = auth_user.as_deref() {
        get_owned_project(&state, build.project_id, Some(user)).await?;
    }

    let logs = state
        .store
        .get_build_logs(id)
        .await?
        .unwrap_or_else(|| BuildLog {
            build_id: id,
            content: String::new(),
            truncated: false,
            updated_at: Utc::now(),
        });

    Ok(Json(logs))
}

#[derive(Debug, Deserialize)]
pub struct ListLimitQuery {
    pub limit: Option<i64>,
}

pub async fn list_project_builds(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
    Path(project_id): Path<Uuid>,
    Query(query): Query<ListLimitQuery>,
) -> Result<Json<Vec<Build>>, ApiError> {
    get_owned_project(&state, project_id, auth_user.as_deref()).await?;

    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let builds = state
        .store
        .list_builds_by_project(project_id, limit)
        .await?;
    Ok(Json(builds))
}

pub async fn trigger_project_build(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
    Path(project_id): Path<Uuid>,
    payload: Option<Json<TriggerBuildRequest>>,
) -> Result<(StatusCode, Json<Build>), ApiError> {
    let project = get_owned_project(&state, project_id, auth_user.as_deref()).await?;

    let req = payload.map(|Json(p)| p).unwrap_or_default();

    let branch = req
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .unwrap_or(&project.default_branch)
        .to_string();
    validate_git_ref(&branch)?;

    let commit_sha = match req
        .commit_sha
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(sha) => {
            validate_commit_sha(sha)?;
            sha.to_string()
        }
        None => resolve_latest_commit_sha(&state, &project.repo_url, &branch).await?,
    };

    let build = Build {
        id: Uuid::new_v4(),
        project_id: project.id,
        commit_sha,
        branch,
        status: BuildStatus::Queued,
        image_digest: None,
        created_at: Utc::now(),
        started_at: None,
        finished_at: None,
        failure_reason: None,
    };

    let created = state.store.create_build(build).await?;

    let job = crate::queue::BuildJob::new(
        created.id,
        project.id,
        created.commit_sha.clone(),
        created.branch.clone(),
        project.repo_url.clone(),
    )
    .with_root_dir(project.root_dir.clone());
    state.queue.enqueue(job).await?;

    Ok((StatusCode::ACCEPTED, Json(created)))
}

async fn resolve_latest_commit_sha(
    state: &AppState,
    repo_url: &str,
    branch: &str,
) -> Result<String, ApiError> {
    let (owner, repo) = parse_github_owner_repo(repo_url)?;
    let url = format!(
        "{}/repos/{owner}/{repo}/commits/{branch}",
        state.github_api_base.trim_end_matches('/')
    );

    let client = crate::aws::default_http_client();
    let mut req = client
        .get(&url)
        .header("User-Agent", "shipyard-cloud")
        .header("Accept", "application/vnd.github+json");

    if let Some(token) = &state.github_token {
        req = req.bearer_auth(token);
    }

    let resp = req
        .send()
        .await
        .map_err(|err| ApiError::Internal(format!("GitHub API request failed: {err}")))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(ApiError::BadRequest(format!(
            "Failed to resolve latest commit on branch '{branch}' (GitHub HTTP {status}): {body}"
        )));
    }

    #[derive(Deserialize)]
    struct GitHubCommit {
        sha: String,
    }

    let commit: GitHubCommit = resp.json().await.map_err(|err| {
        ApiError::Internal(format!("Failed to parse GitHub commit response: {err}"))
    })?;

    if commit.sha.trim().is_empty() {
        return Err(ApiError::Internal(
            "GitHub commit response did not include a commit SHA".to_string(),
        ));
    }

    Ok(commit.sha)
}
