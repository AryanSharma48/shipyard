use crate::adapter::ecs::slugify_project_name;
use crate::auth::AuthUser;
use crate::error::ApiError;
use crate::models::{
    AccessRequest, AccessRequestStatus, Build, BuildLog, BuildStatus, Deployment, DeploymentStatus,
    MAX_BUILD_LOG_BYTES, Project, ProjectEnvVar, TargetType, format_bounded_logs,
};
use crate::store::{BoxFuture, ProjectStore, normalize_repo_full_name};
use chrono::{DateTime, Utc};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{FromRow, PgPool};
use std::collections::BTreeMap;
use std::str::FromStr;
use std::time::Duration;
use uuid::Uuid;

/// PostgreSQL-backed implementation of [`ProjectStore`] using an async `sqlx::PgPool`.
#[derive(Clone)]
pub struct PgProjectStore {
    pool: PgPool,
}

#[derive(FromRow)]
struct ProjectRow {
    id: Uuid,
    name: String,
    repo_url: String,
    default_branch: String,
    root_dir: Option<String>,
    owner_github_id: Option<i64>,
    owner_username: Option<String>,
    github_installation_id: Option<i64>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl From<ProjectRow> for Project {
    fn from(row: ProjectRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            repo_url: row.repo_url,
            default_branch: row.default_branch,
            root_dir: row.root_dir,
            owner_github_id: row.owner_github_id,
            owner_username: row.owner_username,
            github_installation_id: row.github_installation_id,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

#[derive(FromRow)]
struct DeploymentRow {
    id: Uuid,
    project_id: Uuid,
    build_id: Option<Uuid>,
    environment: String,
    commit_sha: String,
    target_type: String,
    status: String,
    target_url: Option<String>,
    created_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    failure_reason: Option<String>,
}

impl DeploymentRow {
    fn into_domain(self) -> Result<Deployment, ApiError> {
        Ok(Deployment {
            id: self.id,
            project_id: self.project_id,
            build_id: self.build_id,
            environment: self.environment,
            commit_sha: self.commit_sha,
            target_type: TargetType::parse(&self.target_type)?,
            status: DeploymentStatus::parse(&self.status)?,
            target_url: self.target_url,
            created_at: self.created_at,
            started_at: self.started_at,
            finished_at: self.finished_at,
            failure_reason: self.failure_reason,
        })
    }
}

#[derive(FromRow)]
struct BuildLogRow {
    build_id: Uuid,
    content: String,
    truncated: bool,
    updated_at: DateTime<Utc>,
}

impl From<BuildLogRow> for BuildLog {
    fn from(row: BuildLogRow) -> Self {
        Self {
            build_id: row.build_id,
            content: row.content,
            truncated: row.truncated,
            updated_at: row.updated_at,
        }
    }
}

#[derive(FromRow)]
struct BuildRow {
    id: Uuid,
    project_id: Uuid,
    commit_sha: String,
    branch: String,
    status: String,
    image_digest: Option<String>,
    created_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    failure_reason: Option<String>,
}

impl BuildRow {
    fn into_domain(self) -> Result<Build, ApiError> {
        Ok(Build {
            id: self.id,
            project_id: self.project_id,
            commit_sha: self.commit_sha,
            branch: self.branch,
            status: BuildStatus::parse(&self.status)?,
            image_digest: self.image_digest,
            created_at: self.created_at,
            started_at: self.started_at,
            finished_at: self.finished_at,
            failure_reason: self.failure_reason,
        })
    }
}

#[derive(FromRow)]
struct ProjectEnvVarRow {
    project_id: Uuid,
    environment: String,
    key: String,
    value: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl From<ProjectEnvVarRow> for ProjectEnvVar {
    fn from(row: ProjectEnvVarRow) -> Self {
        Self {
            project_id: row.project_id,
            environment: row.environment,
            key: row.key,
            value: row.value,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

impl PgProjectStore {
    /// Creates a store wrapping an existing PostgreSQL connection pool.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Connects to PostgreSQL with connection pooling configured for long-running control plane servers.
    pub async fn connect(database_url: &str) -> Result<Self, ApiError> {
        let sanitized = sanitize_database_url(database_url);
        let pool_options = PgPoolOptions::new()
            .max_connections(10)
            .acquire_timeout(Duration::from_secs(15));

        match PgConnectOptions::from_str(&sanitized) {
            Ok(connect_opts) => match pool_options.clone().connect_with(connect_opts).await {
                Ok(pool) => Ok(Self { pool }),
                Err(err) => {
                    if let Some(stripped) = strip_channel_binding(&sanitized) {
                        let fallback_opts = PgConnectOptions::from_str(&stripped).map_err(|e| {
                            ApiError::Internal(format!("Invalid PostgreSQL connection URL: {e}"))
                        })?;
                        let pool = pool_options
                            .connect_with(fallback_opts)
                            .await
                            .map_err(map_sqlx_error)?;
                        Ok(Self { pool })
                    } else {
                        Err(map_sqlx_error(err))
                    }
                }
            },
            Err(err) => {
                if let Some(stripped) = strip_channel_binding(&sanitized) {
                    let fallback_opts = PgConnectOptions::from_str(&stripped).map_err(|e| {
                        ApiError::Internal(format!("Invalid PostgreSQL connection URL: {e}"))
                    })?;
                    let pool = pool_options
                        .connect_with(fallback_opts)
                        .await
                        .map_err(map_sqlx_error)?;
                    Ok(Self { pool })
                } else {
                    Err(ApiError::Internal(format!(
                        "Invalid PostgreSQL connection URL: {err}"
                    )))
                }
            }
        }
    }

    /// Returns a reference to the underlying connection pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Applies embedded SQL migrations from `apps/api/migrations/`.
    pub async fn run_migrations(&self) -> Result<(), ApiError> {
        let mut migrator = sqlx::migrate!("./migrations");
        migrator.set_ignore_missing(true);
        migrator
            .run(&self.pool)
            .await
            .map_err(|err| ApiError::Internal(format!("Database migration failed: {err}")))
    }
}

fn sanitize_database_url(raw: &str) -> String {
    raw.trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim()
        .to_string()
}

fn strip_channel_binding(url: &str) -> Option<String> {
    let (base, query) = url.split_once('?')?;
    let mut had_channel_binding = false;
    let remaining: Vec<&str> = query
        .split('&')
        .filter(|param| {
            let is_cb = param.starts_with("channel_binding=");
            if is_cb {
                had_channel_binding = true;
            }
            !is_cb && !param.is_empty()
        })
        .collect();

    if !had_channel_binding {
        return None;
    }

    if remaining.is_empty() {
        Some(base.to_string())
    } else {
        Some(format!("{base}?{}", remaining.join("&")))
    }
}

fn map_sqlx_error(err: sqlx::Error) -> ApiError {
    match &err {
        sqlx::Error::RowNotFound => {
            ApiError::NotFound("Requested record was not found".to_string())
        }
        sqlx::Error::Database(db_err) => match db_err.code().as_deref() {
            Some("23505") => ApiError::Conflict(format!("Database conflict: {}", db_err.message())),
            Some("23503") => {
                ApiError::NotFound(format!("Referenced record not found: {}", db_err.message()))
            }
            _ => ApiError::Internal(format!("Database error: {err}")),
        },
        _ => ApiError::Internal(format!("Database error: {err}")),
    }
}

impl ProjectStore for PgProjectStore {
    fn create_project(&self, project: Project) -> BoxFuture<'_, Result<Project, ApiError>> {
        Box::pin(async move {
            let slug = slugify_project_name(&project.name);
            let row = sqlx::query_as::<_, ProjectRow>(
                r#"
                INSERT INTO projects (id, name, slug, repo_url, default_branch, root_dir, owner_github_id, owner_username, github_installation_id, created_at, updated_at)
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
                RETURNING id, name, repo_url, default_branch, root_dir, owner_github_id, owner_username, github_installation_id, created_at, updated_at
                "#,
            )
            .bind(project.id)
            .bind(&project.name)
            .bind(&slug)
            .bind(&project.repo_url)
            .bind(&project.default_branch)
            .bind(&project.root_dir)
            .bind(project.owner_github_id)
            .bind(&project.owner_username)
            .bind(project.github_installation_id)
            .bind(project.created_at)
            .bind(project.updated_at)
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(row.into())
        })
    }

    fn get_project(&self, id: Uuid) -> BoxFuture<'_, Result<Option<Project>, ApiError>> {
        Box::pin(async move {
            let row = sqlx::query_as::<_, ProjectRow>(
                r#"
                SELECT id, name, repo_url, default_branch, root_dir, owner_github_id, owner_username, github_installation_id, created_at, updated_at
                FROM projects
                WHERE id = $1
                "#,
            )
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(row.map(Into::into))
        })
    }

    fn get_project_by_slug(&self, slug: &str) -> BoxFuture<'_, Result<Option<Project>, ApiError>> {
        let slug = slug.to_string();
        Box::pin(async move {
            let row = sqlx::query_as::<_, ProjectRow>(
                r#"
                SELECT id, name, repo_url, default_branch, root_dir, owner_github_id, owner_username, github_installation_id, created_at, updated_at
                FROM projects
                WHERE LOWER(slug) = LOWER($1)
                "#,
            )
            .bind(&slug)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(row.map(Into::into))
        })
    }

    fn list_projects(&self) -> BoxFuture<'_, Result<Vec<Project>, ApiError>> {
        Box::pin(async move {
            let rows = sqlx::query_as::<_, ProjectRow>(
                r#"
                SELECT id, name, repo_url, default_branch, root_dir, owner_github_id, owner_username, github_installation_id, created_at, updated_at
                FROM projects
                ORDER BY created_at DESC
                "#,
            )
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(rows.into_iter().map(Into::into).collect())
        })
    }

    fn list_projects_by_owner(
        &self,
        owner_github_id: i64,
    ) -> BoxFuture<'_, Result<Vec<Project>, ApiError>> {
        Box::pin(async move {
            let rows = sqlx::query_as::<_, ProjectRow>(
                r#"
                SELECT id, name, repo_url, default_branch, root_dir, owner_github_id, owner_username, github_installation_id, created_at, updated_at
                FROM projects
                WHERE owner_github_id = $1
                ORDER BY created_at DESC
                "#,
            )
            .bind(owner_github_id)
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(rows.into_iter().map(Into::into).collect())
        })
    }

    fn slug_exists(
        &self,
        slug: &str,
        exclude_id: Option<Uuid>,
    ) -> BoxFuture<'_, Result<bool, ApiError>> {
        let slug = slug.to_string();
        Box::pin(async move {
            let exists = sqlx::query_scalar::<_, bool>(
                r#"
                SELECT EXISTS(
                    SELECT 1 FROM projects
                    WHERE LOWER(slug) = LOWER($1)
                      AND ($2::uuid IS NULL OR id <> $2)
                )
                "#,
            )
            .bind(&slug)
            .bind(exclude_id)
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(exists)
        })
    }

    fn find_project_by_repo(
        &self,
        repo_identifier: &str,
    ) -> BoxFuture<'_, Result<Option<Project>, ApiError>> {
        let target = normalize_repo_full_name(repo_identifier);
        let raw = repo_identifier.trim().trim_end_matches('/').to_string();
        Box::pin(async move {
            let row = sqlx::query_as::<_, ProjectRow>(
                r#"
                SELECT id, name, repo_url, default_branch, root_dir, owner_github_id, owner_username, github_installation_id, created_at, updated_at
                FROM projects
                WHERE repo_full_name = $1 OR LOWER(repo_url) = LOWER($2)
                LIMIT 1
                "#,
            )
            .bind(&target)
            .bind(&raw)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(row.map(Into::into))
        })
    }

    fn update_project(
        &self,
        id: Uuid,
        name: Option<String>,
        default_branch: Option<String>,
        root_dir: Option<Option<String>>,
    ) -> BoxFuture<'_, Result<Project, ApiError>> {
        Box::pin(async move {
            let existing = sqlx::query_as::<_, ProjectRow>(
                r#"
                SELECT id, name, repo_url, default_branch, root_dir, owner_github_id, owner_username, github_installation_id, created_at, updated_at
                FROM projects
                WHERE id = $1
                "#,
            )
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?
            .ok_or_else(|| ApiError::NotFound(format!("Project with ID '{id}' not found")))?;

            let old_slug = slugify_project_name(&existing.name);
            let next_name = name.unwrap_or(existing.name);
            let next_slug = slugify_project_name(&next_name);
            let next_branch = default_branch.unwrap_or(existing.default_branch);
            let next_root_dir = match root_dir {
                Some(new_root) => new_root,
                None => existing.root_dir,
            };
            let now = Utc::now();

            let updated = sqlx::query_as::<_, ProjectRow>(
                r#"
                UPDATE projects
                SET name = $2, slug = $3, default_branch = $4, root_dir = $5, updated_at = $6
                WHERE id = $1
                RETURNING id, name, repo_url, default_branch, root_dir, owner_github_id, owner_username, github_installation_id, created_at, updated_at
                "#,
            )
            .bind(id)
            .bind(&next_name)
            .bind(&next_slug)
            .bind(&next_branch)
            .bind(&next_root_dir)
            .bind(now)
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            if old_slug != next_slug {
                sqlx::query(
                    r#"
                    UPDATE deployments
                    SET target_url = replace(replace(target_url, $2, $3), $4, $5)
                    WHERE project_id = $1 AND target_url IS NOT NULL
                    "#,
                )
                .bind(id)
                .bind(format!("/apps/{old_slug}/"))
                .bind(format!("/apps/{next_slug}/"))
                .bind(format!("https://{old_slug}."))
                .bind(format!("https://{next_slug}."))
                .execute(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
            }

            Ok(updated.into())
        })
    }

    fn set_project_github_installation(
        &self,
        id: Uuid,
        installation_id: Option<i64>,
    ) -> BoxFuture<'_, Result<(), ApiError>> {
        Box::pin(async move {
            sqlx::query(
                r#"
                UPDATE projects
                SET github_installation_id = $2, updated_at = $3
                WHERE id = $1
                "#,
            )
            .bind(id)
            .bind(installation_id)
            .bind(Utc::now())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            Ok(())
        })
    }

    fn clear_github_installation(
        &self,
        installation_id: i64,
    ) -> BoxFuture<'_, Result<u64, ApiError>> {
        Box::pin(async move {
            let result = sqlx::query(
                r#"
                UPDATE projects
                SET github_installation_id = NULL, updated_at = $2
                WHERE github_installation_id = $1
                "#,
            )
            .bind(installation_id)
            .bind(Utc::now())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            Ok(result.rows_affected())
        })
    }

    fn delete_project(&self, id: Uuid) -> BoxFuture<'_, Result<bool, ApiError>> {
        Box::pin(async move {
            let result = sqlx::query(
                r#"
                DELETE FROM projects
                WHERE id = $1
                "#,
            )
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(result.rows_affected() > 0)
        })
    }

    fn upsert_user(&self, user: &AuthUser) -> BoxFuture<'_, Result<(), ApiError>> {
        let user = user.clone();
        Box::pin(async move {
            sqlx::query(
                r#"
                INSERT INTO users (id, github_id, username, avatar_url, email)
                VALUES ($1, $2, $3, $4, $5)
                ON CONFLICT (github_id) DO UPDATE SET
                    username = EXCLUDED.username,
                    avatar_url = EXCLUDED.avatar_url,
                    email = EXCLUDED.email
                "#,
            )
            .bind(Uuid::new_v4())
            .bind(user.github_id)
            .bind(&user.username)
            .bind(&user.avatar_url)
            .bind(&user.email)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(())
        })
    }

    fn create_deployment(
        &self,
        deployment: Deployment,
    ) -> BoxFuture<'_, Result<Deployment, ApiError>> {
        Box::pin(async move {
            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;

            let active_id: Option<Uuid> = sqlx::query_scalar(
                r#"
                SELECT id
                FROM deployments
                WHERE project_id = $1
                  AND environment = $2
                  AND status IN ('queued', 'deploying', 'verifying')
                LIMIT 1
                FOR UPDATE
                "#,
            )
            .bind(deployment.project_id)
            .bind(&deployment.environment)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

            if active_id.is_some() {
                return Err(ApiError::Conflict(format!(
                    "Project '{}' already has an active deployment in progress in environment '{}'",
                    deployment.project_id, deployment.environment
                )));
            }

            let row = sqlx::query_as::<_, DeploymentRow>(
                r#"
                INSERT INTO deployments (
                    id, project_id, build_id, environment, commit_sha, target_type, status,
                    target_url, failure_reason, created_at, started_at, finished_at
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
                RETURNING id, project_id, build_id, environment, commit_sha, target_type, status,
                          target_url, created_at, started_at, finished_at, failure_reason
                "#,
            )
            .bind(deployment.id)
            .bind(deployment.project_id)
            .bind(deployment.build_id)
            .bind(&deployment.environment)
            .bind(&deployment.commit_sha)
            .bind(deployment.target_type.as_str())
            .bind(deployment.status.as_str())
            .bind(&deployment.target_url)
            .bind(&deployment.failure_reason)
            .bind(deployment.created_at)
            .bind(deployment.started_at)
            .bind(deployment.finished_at)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

            tx.commit().await.map_err(map_sqlx_error)?;

            row.into_domain()
        })
    }

    fn get_deployment(&self, id: Uuid) -> BoxFuture<'_, Result<Option<Deployment>, ApiError>> {
        Box::pin(async move {
            let row = sqlx::query_as::<_, DeploymentRow>(
                r#"
                SELECT id, project_id, build_id, environment, commit_sha, target_type, status,
                       target_url, created_at, started_at, finished_at, failure_reason
                FROM deployments
                WHERE id = $1
                "#,
            )
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            row.map(DeploymentRow::into_domain).transpose()
        })
    }

    fn list_deployments_by_project(
        &self,
        project_id: Uuid,
        limit: i64,
    ) -> BoxFuture<'_, Result<Vec<Deployment>, ApiError>> {
        Box::pin(async move {
            let rows = sqlx::query_as::<_, DeploymentRow>(
                r#"
                SELECT id, project_id, build_id, environment, commit_sha, target_type, status,
                       target_url, created_at, started_at, finished_at, failure_reason
                FROM deployments
                WHERE project_id = $1
                ORDER BY created_at DESC
                LIMIT $2
                "#,
            )
            .bind(project_id)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            rows.into_iter().map(DeploymentRow::into_domain).collect()
        })
    }

    fn find_healthy_deployment(
        &self,
        project_id: Uuid,
        environment: &str,
    ) -> BoxFuture<'_, Result<Option<Deployment>, ApiError>> {
        let environment = environment.to_string();
        Box::pin(async move {
            let row = sqlx::query_as::<_, DeploymentRow>(
                r#"
                SELECT id, project_id, build_id, environment, commit_sha, target_type, status,
                       target_url, created_at, started_at, finished_at, failure_reason
                FROM deployments
                WHERE project_id = $1 AND environment = $2 AND status = 'healthy'
                ORDER BY created_at DESC
                LIMIT 1
                "#,
            )
            .bind(project_id)
            .bind(&environment)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            row.map(DeploymentRow::into_domain).transpose()
        })
    }

    fn update_deployment_status(
        &self,
        id: Uuid,
        new_status: DeploymentStatus,
        failure_reason: Option<String>,
    ) -> BoxFuture<'_, Result<Deployment, ApiError>> {
        Box::pin(async move {
            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;

            let current_row = sqlx::query_as::<_, DeploymentRow>(
                r#"
                SELECT id, project_id, build_id, environment, commit_sha, target_type, status,
                       target_url, created_at, started_at, finished_at, failure_reason
                FROM deployments
                WHERE id = $1
                FOR UPDATE
                "#,
            )
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
            .ok_or_else(|| ApiError::NotFound(format!("Deployment with ID '{id}' not found")))?;

            let current = current_row.into_domain()?;
            if !current.status.can_transition_to(&new_status) {
                return Err(ApiError::Conflict(format!(
                    "Cannot transition deployment '{id}' from '{:?}' to '{:?}'",
                    current.status, new_status
                )));
            }

            let now = Utc::now();
            let started_at =
                if new_status == DeploymentStatus::Deploying && current.started_at.is_none() {
                    Some(now)
                } else {
                    current.started_at
                };

            let finished_at = if matches!(
                new_status,
                DeploymentStatus::Healthy | DeploymentStatus::Failed | DeploymentStatus::RolledBack
            ) {
                Some(now)
            } else {
                current.finished_at
            };

            let next_failure_reason = if failure_reason.is_some() {
                failure_reason
            } else {
                current.failure_reason
            };

            if new_status == DeploymentStatus::Healthy {
                sqlx::query(
                    r#"
                    UPDATE deployments
                    SET status = 'superseded'
                    WHERE project_id = $1
                      AND environment = $2
                      AND id <> $3
                      AND status = 'healthy'
                    "#,
                )
                .bind(current.project_id)
                .bind(&current.environment)
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
            }

            let updated_row = sqlx::query_as::<_, DeploymentRow>(
                r#"
                UPDATE deployments
                SET status = $2,
                    started_at = $3,
                    finished_at = $4,
                    failure_reason = $5
                WHERE id = $1
                RETURNING id, project_id, build_id, environment, commit_sha, target_type, status,
                          target_url, created_at, started_at, finished_at, failure_reason
                "#,
            )
            .bind(id)
            .bind(new_status.as_str())
            .bind(started_at)
            .bind(finished_at)
            .bind(next_failure_reason)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

            tx.commit().await.map_err(map_sqlx_error)?;

            updated_row.into_domain()
        })
    }

    fn set_deployment_target_url(
        &self,
        id: Uuid,
        target_url: String,
    ) -> BoxFuture<'_, Result<Deployment, ApiError>> {
        Box::pin(async move {
            let row = sqlx::query_as::<_, DeploymentRow>(
                r#"
                UPDATE deployments
                SET target_url = $2
                WHERE id = $1
                RETURNING id, project_id, build_id, environment, commit_sha, target_type, status,
                          target_url, created_at, started_at, finished_at, failure_reason
                "#,
            )
            .bind(id)
            .bind(target_url)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?
            .ok_or_else(|| ApiError::NotFound(format!("Deployment with ID '{id}' not found")))?;

            row.into_domain()
        })
    }

    fn fail_stale_active_deployments(&self, reason: &str) -> BoxFuture<'_, Result<u64, ApiError>> {
        let reason = reason.to_string();
        Box::pin(async move {
            let result = sqlx::query(
                r#"
                UPDATE deployments
                SET status = 'failed',
                    finished_at = NOW(),
                    failure_reason = COALESCE(failure_reason, $1)
                WHERE status IN ('queued', 'deploying', 'verifying', 'rolling_back')
                "#,
            )
            .bind(reason)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(result.rows_affected())
        })
    }

    fn create_build(&self, build: Build) -> BoxFuture<'_, Result<Build, ApiError>> {
        Box::pin(async move {
            let row = sqlx::query_as::<_, BuildRow>(
                r#"
                INSERT INTO builds (
                    id, project_id, commit_sha, branch, status, image_digest,
                    created_at, started_at, finished_at, failure_reason
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
                RETURNING id, project_id, commit_sha, branch, status, image_digest,
                          created_at, started_at, finished_at, failure_reason
                "#,
            )
            .bind(build.id)
            .bind(build.project_id)
            .bind(&build.commit_sha)
            .bind(&build.branch)
            .bind(build.status.as_str())
            .bind(&build.image_digest)
            .bind(build.created_at)
            .bind(build.started_at)
            .bind(build.finished_at)
            .bind(&build.failure_reason)
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            row.into_domain()
        })
    }

    fn get_build(&self, id: Uuid) -> BoxFuture<'_, Result<Option<Build>, ApiError>> {
        Box::pin(async move {
            let row = sqlx::query_as::<_, BuildRow>(
                r#"
                SELECT id, project_id, commit_sha, branch, status, image_digest,
                       created_at, started_at, finished_at, failure_reason
                FROM builds
                WHERE id = $1
                "#,
            )
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            row.map(BuildRow::into_domain).transpose()
        })
    }

    fn list_builds_by_project(
        &self,
        project_id: Uuid,
        limit: i64,
    ) -> BoxFuture<'_, Result<Vec<Build>, ApiError>> {
        Box::pin(async move {
            let rows = sqlx::query_as::<_, BuildRow>(
                r#"
                SELECT id, project_id, commit_sha, branch, status, image_digest,
                       created_at, started_at, finished_at, failure_reason
                FROM builds
                WHERE project_id = $1
                ORDER BY created_at DESC
                LIMIT $2
                "#,
            )
            .bind(project_id)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            rows.into_iter().map(BuildRow::into_domain).collect()
        })
    }

    fn find_build_for_commit(
        &self,
        project_id: Uuid,
        commit_sha: &str,
    ) -> BoxFuture<'_, Result<Option<Build>, ApiError>> {
        let commit_sha = commit_sha.to_string();
        Box::pin(async move {
            let row = sqlx::query_as::<_, BuildRow>(
                r#"
                SELECT id, project_id, commit_sha, branch, status, image_digest,
                       created_at, started_at, finished_at, failure_reason
                FROM builds
                WHERE project_id = $1 AND commit_sha = $2
                  AND status = 'succeeded' AND image_digest IS NOT NULL
                ORDER BY created_at DESC
                LIMIT 1
                "#,
            )
            .bind(project_id)
            .bind(&commit_sha)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            row.map(BuildRow::into_domain).transpose()
        })
    }

    fn update_build_status(
        &self,
        id: Uuid,
        new_status: BuildStatus,
        image_digest: Option<String>,
        failure_reason: Option<String>,
    ) -> BoxFuture<'_, Result<Build, ApiError>> {
        Box::pin(async move {
            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;

            let current_row = sqlx::query_as::<_, BuildRow>(
                r#"
                SELECT id, project_id, commit_sha, branch, status, image_digest,
                       created_at, started_at, finished_at, failure_reason
                FROM builds
                WHERE id = $1
                FOR UPDATE
                "#,
            )
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
            .ok_or_else(|| ApiError::NotFound(format!("Build with ID '{id}' not found")))?;

            let current = current_row.into_domain()?;
            if !current.status.can_transition_to(&new_status) {
                return Err(ApiError::Conflict(format!(
                    "Cannot transition build '{id}' from '{:?}' to '{:?}'",
                    current.status, new_status
                )));
            }

            let now = Utc::now();
            let started_at = if new_status == BuildStatus::Building && current.started_at.is_none()
            {
                Some(now)
            } else {
                current.started_at
            };

            let finished_at = if matches!(
                new_status,
                BuildStatus::Succeeded | BuildStatus::Failed | BuildStatus::Cancelled
            ) {
                Some(now)
            } else {
                current.finished_at
            };

            let next_image_digest = if image_digest.is_some() {
                image_digest
            } else {
                current.image_digest
            };

            let next_failure_reason = if failure_reason.is_some() {
                failure_reason
            } else {
                current.failure_reason
            };

            let updated_row = sqlx::query_as::<_, BuildRow>(
                r#"
                UPDATE builds
                SET status = $2,
                    started_at = $3,
                    finished_at = $4,
                    image_digest = $5,
                    failure_reason = $6
                WHERE id = $1
                RETURNING id, project_id, commit_sha, branch, status, image_digest,
                          created_at, started_at, finished_at, failure_reason
                "#,
            )
            .bind(id)
            .bind(new_status.as_str())
            .bind(started_at)
            .bind(finished_at)
            .bind(next_image_digest)
            .bind(next_failure_reason)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

            tx.commit().await.map_err(map_sqlx_error)?;

            updated_row.into_domain()
        })
    }

    fn save_build_logs(
        &self,
        build_id: Uuid,
        lines: &[String],
    ) -> BoxFuture<'_, Result<BuildLog, ApiError>> {
        let (content, truncated) = format_bounded_logs(lines, MAX_BUILD_LOG_BYTES);
        Box::pin(async move {
            let row = sqlx::query_as::<_, BuildLogRow>(
                r#"
                INSERT INTO build_logs (build_id, content, truncated, updated_at)
                VALUES ($1, $2, $3, NOW())
                ON CONFLICT (build_id) DO UPDATE
                SET content = EXCLUDED.content,
                    truncated = EXCLUDED.truncated,
                    updated_at = NOW()
                RETURNING build_id, content, truncated, updated_at
                "#,
            )
            .bind(build_id)
            .bind(content)
            .bind(truncated)
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(row.into())
        })
    }

    fn get_build_logs(&self, build_id: Uuid) -> BoxFuture<'_, Result<Option<BuildLog>, ApiError>> {
        Box::pin(async move {
            let row = sqlx::query_as::<_, BuildLogRow>(
                r#"
                SELECT build_id, content, truncated, updated_at
                FROM build_logs
                WHERE build_id = $1
                "#,
            )
            .bind(build_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(row.map(Into::into))
        })
    }

    fn set_build_log_stream(
        &self,
        build_id: Uuid,
        log_group: String,
        log_stream: String,
    ) -> BoxFuture<'_, Result<(), ApiError>> {
        Box::pin(async move {
            sqlx::query(
                r#"
                UPDATE builds
                SET log_group = $2, log_stream = $3
                WHERE id = $1
                "#,
            )
            .bind(build_id)
            .bind(log_group)
            .bind(log_stream)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(())
        })
    }

    fn get_build_log_stream(
        &self,
        build_id: Uuid,
    ) -> BoxFuture<'_, Result<Option<(String, String)>, ApiError>> {
        Box::pin(async move {
            let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
                r#"
                SELECT log_group, log_stream
                FROM builds
                WHERE id = $1
                "#,
            )
            .bind(build_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(row.and_then(|(g, s)| match (g, s) {
                (Some(group), Some(stream)) if !group.is_empty() && !stream.is_empty() => {
                    Some((group, stream))
                }
                _ => None,
            }))
        })
    }

    fn claim_delivery(&self, delivery_id: &str) -> BoxFuture<'_, Result<bool, ApiError>> {
        let key = delivery_id.to_string();
        Box::pin(async move {
            let result = sqlx::query(
                r#"
                INSERT INTO webhook_deliveries (delivery_id, processed_at)
                VALUES ($1, NOW())
                ON CONFLICT (delivery_id) DO NOTHING
                "#,
            )
            .bind(key)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(result.rows_affected() > 0)
        })
    }

    fn release_delivery(&self, delivery_id: &str) -> BoxFuture<'_, Result<(), ApiError>> {
        let key = delivery_id.to_string();
        Box::pin(async move {
            sqlx::query("DELETE FROM webhook_deliveries WHERE delivery_id = $1")
                .bind(key)
                .execute(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
            Ok(())
        })
    }

    fn upsert_env_vars(
        &self,
        project_id: Uuid,
        environment: &str,
        vars: &BTreeMap<String, String>,
    ) -> BoxFuture<'_, Result<Vec<ProjectEnvVar>, ApiError>> {
        let env_name = environment.to_string();
        let entries: Vec<(String, String)> =
            vars.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        Box::pin(async move {
            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;

            for (key, value) in entries {
                sqlx::query(
                    r#"
                    INSERT INTO project_env_vars (project_id, environment, key, value, created_at, updated_at)
                    VALUES ($1, $2, $3, $4, NOW(), NOW())
                    ON CONFLICT (project_id, environment, key) DO UPDATE
                    SET value = EXCLUDED.value,
                        updated_at = NOW()
                    "#,
                )
                .bind(project_id)
                .bind(&env_name)
                .bind(&key)
                .bind(&value)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
            }

            let rows = sqlx::query_as::<_, ProjectEnvVarRow>(
                r#"
                SELECT project_id, environment, key, value, created_at, updated_at
                FROM project_env_vars
                WHERE project_id = $1 AND environment = $2
                ORDER BY key ASC
                "#,
            )
            .bind(project_id)
            .bind(&env_name)
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

            tx.commit().await.map_err(map_sqlx_error)?;

            Ok(rows.into_iter().map(Into::into).collect())
        })
    }

    fn list_env_vars(
        &self,
        project_id: Uuid,
        environment: &str,
    ) -> BoxFuture<'_, Result<Vec<ProjectEnvVar>, ApiError>> {
        let env_name = environment.to_string();
        Box::pin(async move {
            let rows = sqlx::query_as::<_, ProjectEnvVarRow>(
                r#"
                SELECT project_id, environment, key, value, created_at, updated_at
                FROM project_env_vars
                WHERE project_id = $1 AND environment = $2
                ORDER BY key ASC
                "#,
            )
            .bind(project_id)
            .bind(&env_name)
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(rows.into_iter().map(Into::into).collect())
        })
    }

    fn delete_env_var(
        &self,
        project_id: Uuid,
        environment: &str,
        key: &str,
    ) -> BoxFuture<'_, Result<bool, ApiError>> {
        let env_name = environment.to_string();
        let var_key = key.to_string();
        Box::pin(async move {
            let result = sqlx::query(
                r#"
                DELETE FROM project_env_vars
                WHERE project_id = $1 AND environment = $2 AND key = $3
                "#,
            )
            .bind(project_id)
            .bind(&env_name)
            .bind(&var_key)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(result.rows_affected() > 0)
        })
    }

    fn upsert_access_request(
        &self,
        user: &AuthUser,
        note: Option<String>,
    ) -> BoxFuture<'_, Result<AccessRequest, ApiError>> {
        let user = user.clone();
        Box::pin(async move {
            let row = sqlx::query_as::<_, AccessRequestRow>(
                r#"
                INSERT INTO access_requests (github_id, username, avatar_url, email, note, status)
                VALUES ($1, $2, $3, $4, $5, 'pending')
                ON CONFLICT (github_id) DO UPDATE SET
                    username = EXCLUDED.username,
                    avatar_url = EXCLUDED.avatar_url,
                    email = EXCLUDED.email,
                    note = COALESCE(EXCLUDED.note, access_requests.note),
                    status = CASE
                        WHEN access_requests.status = 'approved' THEN 'approved'
                        ELSE 'pending'
                    END,
                    reviewed_at = CASE
                        WHEN access_requests.status = 'approved' THEN access_requests.reviewed_at
                        ELSE NULL
                    END
                RETURNING github_id, username, avatar_url, email, note, status, created_at, reviewed_at
                "#,
            )
            .bind(user.github_id)
            .bind(&user.username)
            .bind(&user.avatar_url)
            .bind(&user.email)
            .bind(&note)
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(row.into())
        })
    }

    fn get_access_request(
        &self,
        github_id: i64,
    ) -> BoxFuture<'_, Result<Option<AccessRequest>, ApiError>> {
        Box::pin(async move {
            let row = sqlx::query_as::<_, AccessRequestRow>(
                r#"
                SELECT github_id, username, avatar_url, email, note, status, created_at, reviewed_at
                FROM access_requests
                WHERE github_id = $1
                "#,
            )
            .bind(github_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(row.map(Into::into))
        })
    }

    fn list_access_requests(&self) -> BoxFuture<'_, Result<Vec<AccessRequest>, ApiError>> {
        Box::pin(async move {
            let rows = sqlx::query_as::<_, AccessRequestRow>(
                r#"
                SELECT github_id, username, avatar_url, email, note, status, created_at, reviewed_at
                FROM access_requests
                ORDER BY
                    CASE status
                        WHEN 'pending' THEN 0
                        WHEN 'approved' THEN 1
                        ELSE 2
                    END ASC,
                    created_at DESC
                "#,
            )
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(rows.into_iter().map(Into::into).collect())
        })
    }

    fn update_access_request_status(
        &self,
        github_id: i64,
        status: AccessRequestStatus,
    ) -> BoxFuture<'_, Result<Option<AccessRequest>, ApiError>> {
        Box::pin(async move {
            let row = sqlx::query_as::<_, AccessRequestRow>(
                r#"
                UPDATE access_requests
                SET status = $2, reviewed_at = now()
                WHERE github_id = $1
                RETURNING github_id, username, avatar_url, email, note, status, created_at, reviewed_at
                "#,
            )
            .bind(github_id)
            .bind(status.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(row.map(Into::into))
        })
    }
}

#[derive(FromRow)]
struct AccessRequestRow {
    github_id: i64,
    username: String,
    avatar_url: Option<String>,
    email: Option<String>,
    note: Option<String>,
    status: String,
    created_at: DateTime<Utc>,
    reviewed_at: Option<DateTime<Utc>>,
}

impl From<AccessRequestRow> for AccessRequest {
    fn from(row: AccessRequestRow) -> Self {
        Self {
            github_id: row.github_id,
            username: row.username,
            avatar_url: row.avatar_url,
            email: row.email,
            note: row.note,
            status: AccessRequestStatus::from_db(&row.status),
            created_at: row.created_at,
            reviewed_at: row.reviewed_at,
        }
    }
}
