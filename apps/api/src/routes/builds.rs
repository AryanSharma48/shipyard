use crate::AppState;
use crate::auth::AuthUser;
use crate::aws::{AwsCredentials, AwsSigV4Client};
use crate::builder::{parse_github_owner_repo, validate_commit_sha, validate_git_ref};
use crate::error::ApiError;
use crate::models::{Build, BuildLog, BuildStatus, BuildTarget, ProjectMode};
use crate::routes::projects::get_owned_project;
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

const LIVE_LOG_CACHE_TTL: Duration = Duration::from_secs(3);
const LIVE_LOG_STALE_EVICT: Duration = Duration::from_secs(20 * 60);

#[derive(Default)]
struct LiveLogEntry {
    lines: Vec<String>,
    next_token: Option<String>,
    last_fetched_at: Option<Instant>,
    updated_at: DateTime<Utc>,
}

/// Short-TTL per-build in-memory cache that coalesces concurrent live CloudWatch log polls.
#[derive(Default)]
pub struct LiveBuildLogCache {
    entries: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<LiveLogEntry>>>>,
}

impl LiveBuildLogCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn get_or_insert(&self, build_id: Uuid) -> Arc<tokio::sync::Mutex<LiveLogEntry>> {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() > 64 {
            let now = Instant::now();
            map.retain(|_, entry| {
                entry
                    .try_lock()
                    .map(|guard| {
                        guard
                            .last_fetched_at
                            .is_none_or(|ts| now.duration_since(ts) < LIVE_LOG_STALE_EVICT)
                    })
                    .unwrap_or(true)
            });
        }
        map.entry(build_id)
            .or_insert_with(|| {
                Arc::new(tokio::sync::Mutex::new(LiveLogEntry {
                    lines: Vec::new(),
                    next_token: None,
                    last_fetched_at: None,
                    updated_at: Utc::now(),
                }))
            })
            .clone()
    }

    pub fn evict(&self, build_id: Uuid) {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&build_id);
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct BuildLogsQuery {
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BuildLogsResponse {
    pub build_id: Uuid,
    pub content: String,
    pub truncated: bool,
    pub updated_at: DateTime<Utc>,
    pub is_live: bool,
    pub next_offset: usize,
}

#[derive(Debug, Default, Deserialize)]
pub struct TriggerBuildRequest {
    pub branch: Option<String>,
    pub commit_sha: Option<String>,
    pub target: Option<BuildTarget>,
    pub delivery_id: Option<String>,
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
    Query(query): Query<BuildLogsQuery>,
) -> Result<Json<BuildLogsResponse>, ApiError> {
    let build = state
        .store
        .get_build(id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Build with ID '{id}' not found")))?;

    if let Some(user) = auth_user.as_deref() {
        get_owned_project(&state, build.project_id, Some(user)).await?;
    }

    let offset = query.offset.unwrap_or(0);
    let is_active = matches!(build.status, BuildStatus::Queued | BuildStatus::Building);

    if is_active {
        if let Some((log_group, log_stream)) = state.store.get_build_log_stream(id).await? {
            let credentials = state
                .aws_credentials
                .clone()
                .unwrap_or_else(|| AwsCredentials::from_env(None));

            if credentials.is_configured() {
                let endpoint = state.cloudwatch_logs_endpoint.clone().unwrap_or_else(|| {
                    format!("https://logs.{}.amazonaws.com/", credentials.region)
                });

                let entry_lock = state.live_build_logs.get_or_insert(id);
                let mut entry = entry_lock.lock().await;

                let is_stale = entry
                    .last_fetched_at
                    .is_none_or(|ts| ts.elapsed() >= LIVE_LOG_CACHE_TTL);

                if is_stale {
                    let aws = AwsSigV4Client::new(credentials);
                    match aws
                        .fetch_cloudwatch_log_chunk(
                            &endpoint,
                            &log_group,
                            &log_stream,
                            entry.next_token.as_deref(),
                        )
                        .await
                    {
                        Ok((new_lines, next_token)) => {
                            if !new_lines.is_empty() {
                                entry.lines.extend(new_lines);
                                entry.updated_at = Utc::now();
                            }
                            entry.next_token = next_token;
                            entry.last_fetched_at = Some(Instant::now());
                        }
                        // Stream not created yet or temporary CloudWatch throttle: serve cached lines softly.
                        Err(ApiError::Internal(msg))
                            if msg.contains("ResourceNotFoundException")
                                || msg.contains("ThrottlingException") =>
                        {
                            entry.last_fetched_at = Some(Instant::now());
                        }
                        Err(err) => return Err(err),
                    }
                }

                let total_lines = entry.lines.len();
                let start = offset.min(total_lines);
                let content = entry.lines[start..].join("\n");
                return Ok(Json(BuildLogsResponse {
                    build_id: id,
                    content,
                    truncated: false,
                    updated_at: entry.updated_at,
                    is_live: true,
                    next_offset: total_lines,
                }));
            }
        }

        // Active build without CloudWatch stream yet (or local/mock mode)
        let stored = state.store.get_build_logs(id).await?;
        let (content, truncated, updated_at, next_offset) = match stored {
            Some(log) => slice_log_content(&log, offset),
            None => (String::new(), false, Utc::now(), 0),
        };
        return Ok(Json(BuildLogsResponse {
            build_id: id,
            content,
            truncated,
            updated_at,
            is_live: true,
            next_offset,
        }));
    }

    // Finished build: evict any live RAM buffer and serve the archived Postgres snapshot.
    state.live_build_logs.evict(id);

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

    let (content, truncated, updated_at, next_offset) = slice_log_content(&logs, offset);

    Ok(Json(BuildLogsResponse {
        build_id: id,
        content,
        truncated,
        updated_at,
        is_live: false,
        next_offset,
    }))
}

fn slice_log_content(log: &BuildLog, offset: usize) -> (String, bool, DateTime<Utc>, usize) {
    if log.content.is_empty() {
        return (String::new(), log.truncated, log.updated_at, 0);
    }
    let lines: Vec<&str> = log.content.lines().collect();
    let total = lines.len();
    let start = offset.min(total);
    (
        lines[start..].join("\n"),
        log.truncated,
        log.updated_at,
        total,
    )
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

    let target = req.target.unwrap_or(match project.project_mode {
        ProjectMode::Static => BuildTarget::Frontend,
        ProjectMode::Backend | ProjectMode::Fullstack => BuildTarget::Backend,
    });
    if !project.project_mode.allows_target(target) {
        return Err(ApiError::BadRequest(format!(
            "Build target '{}' is not allowed for project mode '{}'",
            target.as_str(),
            project.project_mode.as_str()
        )));
    }
    let (repo_url, root_dir, build_output_dir) = match target {
        BuildTarget::Frontend => (
            project.effective_frontend_repo_url().to_string(),
            project.effective_frontend_root_dir().map(str::to_string),
            project.frontend_build_output.clone(),
        ),
        BuildTarget::Backend => (
            project.repo_url.clone(),
            project.effective_backend_root_dir().map(str::to_string),
            None,
        ),
    };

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
        None => {
            resolve_latest_commit_sha(
                &state,
                project.id,
                &repo_url,
                &branch,
                project.github_installation_id,
                project.owner_github_id,
            )
            .await?
        }
    };

    let delivery_id = match req
        .delivery_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            if raw.len() > 128 || !raw.chars().all(|c| c.is_ascii_graphic()) {
                return Err(ApiError::BadRequest(
                    "Invalid delivery_id: must be 1-128 printable ASCII characters without whitespace"
                        .to_string(),
                ));
            }
            if state
                .store
                .find_build_by_delivery_target(project.id, raw, target)
                .await?
                .is_some()
            {
                return Err(ApiError::Conflict(format!(
                    "Build target '{}' already exists for delivery_id '{raw}'",
                    target.as_str()
                )));
            }
            Some(raw.to_string())
        }
        None => None,
    };

    let build = Build {
        id: Uuid::new_v4(),
        project_id: project.id,
        commit_sha,
        branch,
        status: BuildStatus::Queued,
        build_target: target,
        image_digest: None,
        artifact_prefix: None,
        delivery_id,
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
        repo_url,
    )
    .with_root_dir(root_dir)
    .with_target(target)
    .with_build_output_dir(build_output_dir);
    state.queue.enqueue(job).await?;

    Ok((StatusCode::ACCEPTED, Json(created)))
}

async fn resolve_latest_commit_sha(
    state: &AppState,
    project_id: Uuid,
    repo_url: &str,
    branch: &str,
    cached_installation_id: Option<i64>,
    owner_github_id: Option<i64>,
) -> Result<String, ApiError> {
    let (owner, repo) = parse_github_owner_repo(repo_url)?;
    let url = format!(
        "{}/repos/{owner}/{repo}/commits/{branch}",
        state.github_api_base.trim_end_matches('/')
    );

    let access_token = if let Some(app) = &state.github_app {
        let required_account_id = owner_github_id;
        match app
            .token_for_repo(&owner, &repo, cached_installation_id, required_account_id)
            .await
        {
            Ok(Some((resolved_id, token))) => {
                if cached_installation_id != Some(resolved_id) {
                    let _ = state
                        .store
                        .set_project_github_installation(project_id, Some(resolved_id))
                        .await;
                }
                Some(token)
            }
            Ok(None) => None,
            Err(err) => {
                eprintln!(
                    "Warning: GitHub App token mint failed for {owner}/{repo}; falling back to unauthenticated request: {err}"
                );
                None
            }
        }
    } else {
        None
    };

    let client = crate::aws::default_http_client();
    let mut req = client
        .get(&url)
        .header("User-Agent", "shipyard-cloud")
        .header("Accept", "application/vnd.github+json");
    if let Some(token) = &access_token {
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
