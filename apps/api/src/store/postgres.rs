use crate::adapter::ecs::slugify_project_name;
use crate::auth::AuthUser;
use crate::error::ApiError;
use crate::models::{
    AccessRequest, AccessRequestStatus, Build, BuildLog, BuildStatus, BuildTarget,
    ComputeUsageEvent, Deployment, DeploymentStatus, EdgeTelemetryRollup, MAX_BUILD_LOG_BYTES,
    MonthlyComputeTotals, Project, ProjectEnvVar, ProjectMode, ProjectUpdate, TargetType,
    UserLimit, format_bounded_logs,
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
    project_mode: String,
    frontend_repo_url: Option<String>,
    frontend_root_dir: Option<String>,
    frontend_build_output: Option<String>,
    backend_root_dir: Option<String>,
    strip_api_prefix: bool,
    edge_cache_enabled: bool,
    subdomain: Option<String>,
    owner_github_id: Option<i64>,
    owner_username: Option<String>,
    github_installation_id: Option<i64>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl ProjectRow {
    fn into_domain(self) -> Result<Project, ApiError> {
        Ok(Project {
            id: self.id,
            name: self.name,
            repo_url: self.repo_url,
            default_branch: self.default_branch,
            root_dir: self.root_dir,
            project_mode: ProjectMode::parse(&self.project_mode)?,
            frontend_repo_url: self.frontend_repo_url,
            frontend_root_dir: self.frontend_root_dir,
            frontend_build_output: self.frontend_build_output,
            backend_root_dir: self.backend_root_dir,
            strip_api_prefix: self.strip_api_prefix,
            edge_cache_enabled: self.edge_cache_enabled,
            subdomain: self.subdomain,
            owner_github_id: self.owner_github_id,
            owner_username: self.owner_username,
            github_installation_id: self.github_installation_id,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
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
    frontend_deploy_prefix: Option<String>,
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
            frontend_deploy_prefix: self.frontend_deploy_prefix,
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
    build_target: String,
    image_digest: Option<String>,
    artifact_prefix: Option<String>,
    delivery_id: Option<String>,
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
            build_target: BuildTarget::parse(&self.build_target)?,
            image_digest: self.image_digest,
            artifact_prefix: self.artifact_prefix,
            delivery_id: self.delivery_id,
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
            let frontend_repo_full_name = project
                .frontend_repo_url
                .as_deref()
                .map(normalize_repo_full_name);
            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;

            // Lock normalized public names (sorted to avoid deadlocks) so slug and subdomain
            // share one race-safe namespace across concurrent requests.
            let mut names_to_lock = vec![slug.to_ascii_lowercase()];
            if let Some(sub) = project.subdomain.as_deref() {
                let lower = sub.to_ascii_lowercase();
                if lower != names_to_lock[0] {
                    names_to_lock.push(lower);
                }
            }
            names_to_lock.sort();
            for name in &names_to_lock {
                sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
                    .bind(name)
                    .execute(&mut *tx)
                    .await
                    .map_err(map_sqlx_error)?;
                let taken = sqlx::query_scalar::<_, bool>(
                    r#"
                    SELECT EXISTS(
                        SELECT 1 FROM projects
                        WHERE LOWER(slug) = LOWER($1) OR LOWER(subdomain) = LOWER($1)
                    )
                    "#,
                )
                .bind(name)
                .fetch_one(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
                if taken {
                    return Err(ApiError::Conflict(format!(
                        "Project identifier '{name}' is already in use"
                    )));
                }
            }

            let row = sqlx::query_as::<_, ProjectRow>(
                r#"
                INSERT INTO projects (
                    id, name, slug, repo_url, default_branch, root_dir,
                    project_mode, frontend_repo_url, frontend_repo_full_name,
                    frontend_root_dir, frontend_build_output, backend_root_dir,
                    strip_api_prefix, edge_cache_enabled, subdomain,
                    owner_github_id, owner_username, github_installation_id,
                    created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20)
                RETURNING id, name, repo_url, default_branch, root_dir,
                          project_mode, frontend_repo_url, frontend_root_dir,
                          frontend_build_output, backend_root_dir,
                          strip_api_prefix, edge_cache_enabled, subdomain,
                          owner_github_id, owner_username, github_installation_id,
                          created_at, updated_at
                "#,
            )
            .bind(project.id)
            .bind(&project.name)
            .bind(&slug)
            .bind(&project.repo_url)
            .bind(&project.default_branch)
            .bind(&project.root_dir)
            .bind(project.project_mode.as_str())
            .bind(&project.frontend_repo_url)
            .bind(&frontend_repo_full_name)
            .bind(&project.frontend_root_dir)
            .bind(&project.frontend_build_output)
            .bind(&project.backend_root_dir)
            .bind(project.strip_api_prefix)
            .bind(project.edge_cache_enabled)
            .bind(&project.subdomain)
            .bind(project.owner_github_id)
            .bind(&project.owner_username)
            .bind(project.github_installation_id)
            .bind(project.created_at)
            .bind(project.updated_at)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

            tx.commit().await.map_err(map_sqlx_error)?;
            row.into_domain()
        })
    }

    fn get_project(&self, id: Uuid) -> BoxFuture<'_, Result<Option<Project>, ApiError>> {
        Box::pin(async move {
            let row = sqlx::query_as::<_, ProjectRow>(
                r#"
                SELECT id, name, repo_url, default_branch, root_dir,
                       project_mode, frontend_repo_url, frontend_root_dir,
                       frontend_build_output, backend_root_dir,
                       strip_api_prefix, edge_cache_enabled, subdomain,
                       owner_github_id, owner_username, github_installation_id,
                       created_at, updated_at
                FROM projects
                WHERE id = $1
                "#,
            )
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            row.map(ProjectRow::into_domain).transpose()
        })
    }

    fn get_project_by_slug(&self, slug: &str) -> BoxFuture<'_, Result<Option<Project>, ApiError>> {
        let slug = slug.to_string();
        Box::pin(async move {
            let row = sqlx::query_as::<_, ProjectRow>(
                r#"
                SELECT id, name, repo_url, default_branch, root_dir,
                       project_mode, frontend_repo_url, frontend_root_dir,
                       frontend_build_output, backend_root_dir,
                       strip_api_prefix, edge_cache_enabled, subdomain,
                       owner_github_id, owner_username, github_installation_id,
                       created_at, updated_at
                FROM projects
                WHERE LOWER(slug) = LOWER($1) OR LOWER(subdomain) = LOWER($1)
                ORDER BY (LOWER(subdomain) = LOWER($1)) DESC NULLS LAST, created_at ASC
                LIMIT 1
                "#,
            )
            .bind(&slug)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            row.map(ProjectRow::into_domain).transpose()
        })
    }

    fn list_projects(&self) -> BoxFuture<'_, Result<Vec<Project>, ApiError>> {
        Box::pin(async move {
            let rows = sqlx::query_as::<_, ProjectRow>(
                r#"
                SELECT id, name, repo_url, default_branch, root_dir,
                       project_mode, frontend_repo_url, frontend_root_dir,
                       frontend_build_output, backend_root_dir,
                       strip_api_prefix, edge_cache_enabled, subdomain,
                       owner_github_id, owner_username, github_installation_id,
                       created_at, updated_at
                FROM projects
                ORDER BY created_at DESC
                "#,
            )
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            rows.into_iter().map(ProjectRow::into_domain).collect()
        })
    }

    fn list_projects_by_owner(
        &self,
        owner_github_id: i64,
    ) -> BoxFuture<'_, Result<Vec<Project>, ApiError>> {
        Box::pin(async move {
            let rows = sqlx::query_as::<_, ProjectRow>(
                r#"
                SELECT id, name, repo_url, default_branch, root_dir,
                       project_mode, frontend_repo_url, frontend_root_dir,
                       frontend_build_output, backend_root_dir,
                       strip_api_prefix, edge_cache_enabled, subdomain,
                       owner_github_id, owner_username, github_installation_id,
                       created_at, updated_at
                FROM projects
                WHERE owner_github_id = $1
                ORDER BY created_at DESC
                "#,
            )
            .bind(owner_github_id)
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            rows.into_iter().map(ProjectRow::into_domain).collect()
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

    fn subdomain_exists(
        &self,
        subdomain: &str,
        exclude_id: Option<Uuid>,
    ) -> BoxFuture<'_, Result<bool, ApiError>> {
        let subdomain = subdomain.to_string();
        Box::pin(async move {
            let exists = sqlx::query_scalar::<_, bool>(
                r#"
                SELECT EXISTS(
                    SELECT 1 FROM projects
                    WHERE LOWER(subdomain) = LOWER($1)
                      AND ($2::uuid IS NULL OR id <> $2)
                )
                "#,
            )
            .bind(&subdomain)
            .bind(exclude_id)
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(exists)
        })
    }

    fn public_name_exists(
        &self,
        identifier: &str,
        exclude_id: Option<Uuid>,
    ) -> BoxFuture<'_, Result<bool, ApiError>> {
        let identifier = identifier.to_string();
        Box::pin(async move {
            let exists = sqlx::query_scalar::<_, bool>(
                r#"
                SELECT EXISTS(
                    SELECT 1 FROM projects
                    WHERE (LOWER(slug) = LOWER($1) OR LOWER(subdomain) = LOWER($1))
                      AND ($2::uuid IS NULL OR id <> $2)
                )
                "#,
            )
            .bind(&identifier)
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
                SELECT id, name, repo_url, default_branch, root_dir,
                       project_mode, frontend_repo_url, frontend_root_dir,
                       frontend_build_output, backend_root_dir,
                       strip_api_prefix, edge_cache_enabled, subdomain,
                       owner_github_id, owner_username, github_installation_id,
                       created_at, updated_at
                FROM projects
                WHERE repo_full_name = $1
                   OR frontend_repo_full_name = $1
                   OR LOWER(repo_url) = LOWER($2)
                   OR LOWER(frontend_repo_url) = LOWER($2)
                LIMIT 1
                "#,
            )
            .bind(&target)
            .bind(&raw)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            row.map(ProjectRow::into_domain).transpose()
        })
    }

    fn update_project(
        &self,
        id: Uuid,
        patch: ProjectUpdate,
    ) -> BoxFuture<'_, Result<Project, ApiError>> {
        Box::pin(async move {
            let existing = sqlx::query_as::<_, ProjectRow>(
                r#"
                SELECT id, name, repo_url, default_branch, root_dir,
                       project_mode, frontend_repo_url, frontend_root_dir,
                       frontend_build_output, backend_root_dir,
                       strip_api_prefix, edge_cache_enabled, subdomain,
                       owner_github_id, owner_username, github_installation_id,
                       created_at, updated_at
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
            let next_name = patch.name.unwrap_or(existing.name);
            let next_slug = slugify_project_name(&next_name);
            let next_branch = patch.default_branch.unwrap_or(existing.default_branch);
            let next_root_dir = patch.root_dir.unwrap_or(existing.root_dir);
            let next_mode = patch
                .project_mode
                .map(|m| m.as_str().to_string())
                .unwrap_or(existing.project_mode);
            let next_frontend_repo_url = patch
                .frontend_repo_url
                .unwrap_or(existing.frontend_repo_url);
            let next_frontend_repo_full_name = next_frontend_repo_url
                .as_deref()
                .map(normalize_repo_full_name);
            let next_frontend_root_dir = patch
                .frontend_root_dir
                .unwrap_or(existing.frontend_root_dir);
            let next_frontend_build_output = patch
                .frontend_build_output
                .unwrap_or(existing.frontend_build_output);
            let next_backend_root_dir = patch.backend_root_dir.unwrap_or(existing.backend_root_dir);
            let next_strip_api_prefix = patch.strip_api_prefix.unwrap_or(existing.strip_api_prefix);
            let next_edge_cache_enabled = patch
                .edge_cache_enabled
                .unwrap_or(existing.edge_cache_enabled);
            let next_subdomain = patch.subdomain.unwrap_or(existing.subdomain);
            let now = Utc::now();
            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;

            let mut names_to_lock = vec![next_slug.to_ascii_lowercase()];
            if let Some(sub) = next_subdomain.as_deref() {
                let lower = sub.to_ascii_lowercase();
                if lower != names_to_lock[0] {
                    names_to_lock.push(lower);
                }
            }
            names_to_lock.sort();
            for name in &names_to_lock {
                sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
                    .bind(name)
                    .execute(&mut *tx)
                    .await
                    .map_err(map_sqlx_error)?;
                let taken = sqlx::query_scalar::<_, bool>(
                    r#"
                    SELECT EXISTS(
                        SELECT 1 FROM projects
                        WHERE (LOWER(slug) = LOWER($1) OR LOWER(subdomain) = LOWER($1))
                          AND id <> $2
                    )
                    "#,
                )
                .bind(name)
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
                if taken {
                    return Err(ApiError::Conflict(format!(
                        "Project identifier '{name}' is already in use"
                    )));
                }
            }

            let updated = sqlx::query_as::<_, ProjectRow>(
                r#"
                UPDATE projects
                SET name = $2,
                    slug = $3,
                    default_branch = $4,
                    root_dir = $5,
                    project_mode = $6,
                    frontend_repo_url = $7,
                    frontend_repo_full_name = $8,
                    frontend_root_dir = $9,
                    frontend_build_output = $10,
                    backend_root_dir = $11,
                    strip_api_prefix = $12,
                    edge_cache_enabled = $13,
                    subdomain = $14,
                    updated_at = $15
                WHERE id = $1
                RETURNING id, name, repo_url, default_branch, root_dir,
                          project_mode, frontend_repo_url, frontend_root_dir,
                          frontend_build_output, backend_root_dir,
                          strip_api_prefix, edge_cache_enabled, subdomain,
                          owner_github_id, owner_username, github_installation_id,
                          created_at, updated_at
                "#,
            )
            .bind(id)
            .bind(&next_name)
            .bind(&next_slug)
            .bind(&next_branch)
            .bind(&next_root_dir)
            .bind(&next_mode)
            .bind(&next_frontend_repo_url)
            .bind(&next_frontend_repo_full_name)
            .bind(&next_frontend_root_dir)
            .bind(&next_frontend_build_output)
            .bind(&next_backend_root_dir)
            .bind(next_strip_api_prefix)
            .bind(next_edge_cache_enabled)
            .bind(&next_subdomain)
            .bind(now)
            .fetch_one(&mut *tx)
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
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
            }

            tx.commit().await.map_err(map_sqlx_error)?;
            updated.into_domain()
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

            let lock_key = format!(
                "deploy:{}:{}",
                deployment.project_id, deployment.environment
            );
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
                .bind(&lock_key)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;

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
                    target_url, frontend_deploy_prefix, failure_reason, created_at, started_at, finished_at
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
                RETURNING id, project_id, build_id, environment, commit_sha, target_type, status,
                          target_url, frontend_deploy_prefix, created_at, started_at, finished_at, failure_reason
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
            .bind(&deployment.frontend_deploy_prefix)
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
                       target_url, frontend_deploy_prefix, created_at, started_at, finished_at, failure_reason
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
                       target_url, frontend_deploy_prefix, created_at, started_at, finished_at, failure_reason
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
                       target_url, frontend_deploy_prefix, created_at, started_at, finished_at, failure_reason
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
                       target_url, frontend_deploy_prefix, created_at, started_at, finished_at, failure_reason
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
                          target_url, frontend_deploy_prefix, created_at, started_at, finished_at, failure_reason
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
                          target_url, frontend_deploy_prefix, created_at, started_at, finished_at, failure_reason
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
                    id, project_id, commit_sha, branch, status, build_target,
                    image_digest, artifact_prefix, delivery_id,
                    created_at, started_at, finished_at, failure_reason
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
                RETURNING id, project_id, commit_sha, branch, status, build_target,
                          image_digest, artifact_prefix, delivery_id,
                          created_at, started_at, finished_at, failure_reason
                "#,
            )
            .bind(build.id)
            .bind(build.project_id)
            .bind(&build.commit_sha)
            .bind(&build.branch)
            .bind(build.status.as_str())
            .bind(build.build_target.as_str())
            .bind(&build.image_digest)
            .bind(&build.artifact_prefix)
            .bind(&build.delivery_id)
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
                SELECT id, project_id, commit_sha, branch, status, build_target,
                       image_digest, artifact_prefix, delivery_id,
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
                SELECT id, project_id, commit_sha, branch, status, build_target,
                       image_digest, artifact_prefix, delivery_id,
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
                SELECT id, project_id, commit_sha, branch, status, build_target,
                       image_digest, artifact_prefix, delivery_id,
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

    fn find_build_by_delivery_target(
        &self,
        project_id: Uuid,
        delivery_id: &str,
        target: BuildTarget,
    ) -> BoxFuture<'_, Result<Option<Build>, ApiError>> {
        let delivery_id = delivery_id.to_string();
        let target_str = target.as_str().to_string();
        Box::pin(async move {
            let row = sqlx::query_as::<_, BuildRow>(
                r#"
                SELECT id, project_id, commit_sha, branch, status, build_target,
                       image_digest, artifact_prefix, delivery_id,
                       created_at, started_at, finished_at, failure_reason
                FROM builds
                WHERE project_id = $1 AND delivery_id = $2
                  AND build_target = $3 AND status <> 'cancelled'
                LIMIT 1
                "#,
            )
            .bind(project_id)
            .bind(&delivery_id)
            .bind(&target_str)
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
                SELECT id, project_id, commit_sha, branch, status, build_target,
                       image_digest, artifact_prefix, delivery_id,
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
                RETURNING id, project_id, commit_sha, branch, status, build_target,
                          image_digest, artifact_prefix, delivery_id,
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

    fn set_build_artifact_prefix(
        &self,
        id: Uuid,
        artifact_prefix: String,
    ) -> BoxFuture<'_, Result<Build, ApiError>> {
        Box::pin(async move {
            let row = sqlx::query_as::<_, BuildRow>(
                r#"
                UPDATE builds
                SET artifact_prefix = $2
                WHERE id = $1
                RETURNING id, project_id, commit_sha, branch, status, build_target,
                          image_digest, artifact_prefix, delivery_id,
                          created_at, started_at, finished_at, failure_reason
                "#,
            )
            .bind(id)
            .bind(&artifact_prefix)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?
            .ok_or_else(|| ApiError::NotFound(format!("Build with ID '{id}' not found")))?;

            row.into_domain()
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

    fn record_compute_start(
        &self,
        user_github_id: Option<i64>,
        project_id: Uuid,
        environment: &str,
        deployment_id: Option<Uuid>,
        reason: &str,
    ) -> BoxFuture<'_, Result<ComputeUsageEvent, ApiError>> {
        let environment = environment.to_string();
        let reason = reason.to_string();
        Box::pin(async move {
            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
            let now = Utc::now();

            sqlx::query(
                r#"
                UPDATE compute_usage_events
                SET stopped_at = $3,
                    duration_seconds = GREATEST(0, EXTRACT(EPOCH FROM ($3 - started_at))::BIGINT),
                    stop_reason = 'superseded'
                WHERE project_id = $1 AND environment = $2 AND stopped_at IS NULL
                "#,
            )
            .bind(project_id)
            .bind(&environment)
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

            let id = Uuid::new_v4();
            let row = sqlx::query_as::<_, ComputeUsageEventRow>(
                r#"
                INSERT INTO compute_usage_events (
                    id, user_github_id, project_id, environment, deployment_id,
                    started_at, stopped_at, duration_seconds, start_reason, stop_reason
                )
                VALUES ($1, $2, $3, $4, $5, $6, NULL, NULL, $7, NULL)
                RETURNING id, user_github_id, project_id, environment, deployment_id,
                          started_at, stopped_at, duration_seconds, start_reason, stop_reason
                "#,
            )
            .bind(id)
            .bind(user_github_id)
            .bind(project_id)
            .bind(&environment)
            .bind(deployment_id)
            .bind(now)
            .bind(&reason)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

            tx.commit().await.map_err(map_sqlx_error)?;
            Ok(row.into())
        })
    }

    fn record_compute_stop(
        &self,
        project_id: Uuid,
        environment: &str,
        reason: &str,
    ) -> BoxFuture<'_, Result<u64, ApiError>> {
        let environment = environment.to_string();
        let reason = reason.to_string();
        Box::pin(async move {
            let now = Utc::now();
            let res = sqlx::query(
                r#"
                UPDATE compute_usage_events
                SET stopped_at = $3,
                    duration_seconds = GREATEST(0, EXTRACT(EPOCH FROM ($3 - started_at))::BIGINT),
                    stop_reason = $4
                WHERE project_id = $1 AND environment = $2 AND stopped_at IS NULL
                "#,
            )
            .bind(project_id)
            .bind(&environment)
            .bind(now)
            .bind(&reason)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(res.rows_affected())
        })
    }

    fn get_user_monthly_compute_usage(
        &self,
        user_github_id: i64,
        month_start: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> BoxFuture<'_, Result<MonthlyComputeTotals, ApiError>> {
        Box::pin(async move {
            let row = sqlx::query_as::<_, MonthlyComputeTotalsRow>(
                r#"
                SELECT
                    COALESCE(SUM(
                        CASE
                            WHEN LEAST(COALESCE(stopped_at, $3), $3) > GREATEST(started_at, $2)
                            THEN GREATEST(
                                0,
                                EXTRACT(EPOCH FROM (LEAST(COALESCE(stopped_at, $3), $3) - GREATEST(started_at, $2)))::BIGINT
                            )
                            ELSE 0
                        END
                    ), 0)::BIGINT AS fargate_seconds_used,
                    COUNT(*) FILTER (WHERE started_at >= $2 AND started_at <= $3)::BIGINT AS wake_count,
                    COUNT(*) FILTER (WHERE stopped_at IS NULL)::BIGINT AS active_tasks
                FROM compute_usage_events
                WHERE user_github_id = $1
                  AND COALESCE(stopped_at, $3) >= $2
                  AND started_at <= $3
                "#,
            )
            .bind(user_github_id)
            .bind(month_start)
            .bind(now)
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(MonthlyComputeTotals {
                fargate_seconds_used: row.fargate_seconds_used,
                wake_count: row.wake_count,
                active_tasks: row.active_tasks,
            })
        })
    }

    fn get_user_limit(
        &self,
        user_github_id: i64,
    ) -> BoxFuture<'_, Result<Option<UserLimit>, ApiError>> {
        Box::pin(async move {
            let row = sqlx::query_as::<_, UserLimitRow>(
                r#"
                SELECT user_github_id, monthly_fargate_seconds_limit, updated_at
                FROM user_limits
                WHERE user_github_id = $1
                "#,
            )
            .bind(user_github_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(row.map(Into::into))
        })
    }

    fn set_user_limit(
        &self,
        user_github_id: i64,
        monthly_fargate_seconds_limit: Option<i64>,
    ) -> BoxFuture<'_, Result<UserLimit, ApiError>> {
        Box::pin(async move {
            let row = sqlx::query_as::<_, UserLimitRow>(
                r#"
                INSERT INTO user_limits (user_github_id, monthly_fargate_seconds_limit, updated_at)
                VALUES ($1, $2, now())
                ON CONFLICT (user_github_id)
                DO UPDATE SET
                    monthly_fargate_seconds_limit = EXCLUDED.monthly_fargate_seconds_limit,
                    updated_at = now()
                RETURNING user_github_id, monthly_fargate_seconds_limit, updated_at
                "#,
            )
            .bind(user_github_id)
            .bind(monthly_fargate_seconds_limit)
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(row.into())
        })
    }

    fn upsert_edge_telemetry(
        &self,
        rollups: &[EdgeTelemetryRollup],
    ) -> BoxFuture<'_, Result<u64, ApiError>> {
        let rollups = rollups.to_vec();
        Box::pin(async move {
            if rollups.is_empty() {
                return Ok(0);
            }
            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
            let mut accepted = 0u64;
            for item in rollups {
                let res = sqlx::query(
                    r#"
                    INSERT INTO edge_telemetry_rollups (
                        project_id, bucket_hour, request_count, cache_hit_count,
                        status_2xx, status_4xx, status_5xx, latency_sum_ms, latency_max_ms
                    )
                    SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9
                    WHERE EXISTS (SELECT 1 FROM projects WHERE id = $1)
                    ON CONFLICT (project_id, bucket_hour)
                    DO UPDATE SET
                        request_count = edge_telemetry_rollups.request_count + EXCLUDED.request_count,
                        cache_hit_count = edge_telemetry_rollups.cache_hit_count + EXCLUDED.cache_hit_count,
                        status_2xx = edge_telemetry_rollups.status_2xx + EXCLUDED.status_2xx,
                        status_4xx = edge_telemetry_rollups.status_4xx + EXCLUDED.status_4xx,
                        status_5xx = edge_telemetry_rollups.status_5xx + EXCLUDED.status_5xx,
                        latency_sum_ms = edge_telemetry_rollups.latency_sum_ms + EXCLUDED.latency_sum_ms,
                        latency_max_ms = GREATEST(edge_telemetry_rollups.latency_max_ms, EXCLUDED.latency_max_ms)
                    "#,
                )
                .bind(item.project_id)
                .bind(item.bucket_hour)
                .bind(item.request_count)
                .bind(item.cache_hit_count)
                .bind(item.status_2xx)
                .bind(item.status_4xx)
                .bind(item.status_5xx)
                .bind(item.latency_sum_ms)
                .bind(item.latency_max_ms)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;

                if res.rows_affected() > 0 {
                    accepted += 1;
                }
            }
            tx.commit().await.map_err(map_sqlx_error)?;
            Ok(accepted)
        })
    }

    fn list_edge_telemetry(
        &self,
        project_id: Uuid,
        since: DateTime<Utc>,
    ) -> BoxFuture<'_, Result<Vec<EdgeTelemetryRollup>, ApiError>> {
        Box::pin(async move {
            let rows = sqlx::query_as::<_, EdgeTelemetryRollupRow>(
                r#"
                SELECT project_id, bucket_hour, request_count, cache_hit_count,
                       status_2xx, status_4xx, status_5xx, latency_sum_ms, latency_max_ms
                FROM edge_telemetry_rollups
                WHERE project_id = $1 AND bucket_hour >= $2
                ORDER BY bucket_hour ASC
                "#,
            )
            .bind(project_id)
            .bind(since)
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(rows.into_iter().map(Into::into).collect())
        })
    }

    fn record_compute_start(
        &self,
        user_github_id: Option<i64>,
        project_id: Uuid,
        environment: &str,
        deployment_id: Option<Uuid>,
        reason: &str,
    ) -> BoxFuture<'_, Result<ComputeUsageEvent, ApiError>> {
        let environment = environment.to_string();
        let reason = reason.to_string();
        Box::pin(async move {
            let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
            let now = Utc::now();

            sqlx::query(
                r#"
                UPDATE compute_usage_events
                SET stopped_at = $3,
                    duration_seconds = GREATEST(0, EXTRACT(EPOCH FROM ($3 - started_at))::BIGINT),
                    stop_reason = $4
                WHERE project_id = $1 AND environment = $2 AND stopped_at IS NULL
                "#,
            )
            .bind(project_id)
            .bind(&environment)
            .bind(now)
            .bind(&reason)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

            let id = Uuid::new_v4();
            let row = sqlx::query_as::<_, ComputeUsageEventRow>(
                r#"
                INSERT INTO compute_usage_events (
                    id, user_github_id, project_id, environment, deployment_id,
                    started_at, stopped_at, duration_seconds, start_reason, stop_reason
                )
                VALUES ($1, $2, $3, $4, $5, $6, NULL, NULL, $7, NULL)
                RETURNING id, user_github_id, project_id, environment, deployment_id,
                          started_at, stopped_at, duration_seconds, start_reason, stop_reason
                "#,
            )
            .bind(id)
            .bind(user_github_id)
            .bind(project_id)
            .bind(&environment)
            .bind(deployment_id)
            .bind(now)
            .bind(&reason)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;

            tx.commit().await.map_err(map_sqlx_error)?;
            Ok(row.into())
        })
    }

    fn record_compute_stop(
        &self,
        project_id: Uuid,
        environment: &str,
        reason: &str,
    ) -> BoxFuture<'_, Result<u64, ApiError>> {
        let environment = environment.to_string();
        let reason = reason.to_string();
        Box::pin(async move {
            let now = Utc::now();
            let res = sqlx::query(
                r#"
                UPDATE compute_usage_events
                SET stopped_at = $3,
                    duration_seconds = GREATEST(0, EXTRACT(EPOCH FROM ($3 - started_at))::BIGINT),
                    stop_reason = $4
                WHERE project_id = $1 AND environment = $2 AND stopped_at IS NULL
                "#,
            )
            .bind(project_id)
            .bind(&environment)
            .bind(now)
            .bind(&reason)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(res.rows_affected())
        })
    }

    fn get_user_monthly_compute_usage(
        &self,
        user_github_id: i64,
        month_start: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> BoxFuture<'_, Result<MonthlyComputeTotals, ApiError>> {
        Box::pin(async move {
            let row = sqlx::query_as::<_, MonthlyComputeTotalsRow>(
                r#"
                SELECT
                    COALESCE(SUM(
                        CASE
                            WHEN LEAST(COALESCE(stopped_at, $3), $3) > GREATEST(started_at, $2)
                            THEN GREATEST(
                                0,
                                EXTRACT(EPOCH FROM (LEAST(COALESCE(stopped_at, $3), $3) - GREATEST(started_at, $2)))::BIGINT
                            )
                            ELSE 0
                        END
                    ), 0)::BIGINT AS fargate_seconds_used,
                    COUNT(*) FILTER (WHERE started_at >= $2 AND started_at <= $3)::BIGINT AS wake_count,
                    COUNT(*) FILTER (WHERE stopped_at IS NULL)::BIGINT AS active_tasks
                FROM compute_usage_events
                WHERE user_github_id = $1
                  AND COALESCE(stopped_at, $3) >= $2
                  AND started_at <= $3
                "#,
            )
            .bind(user_github_id)
            .bind(month_start)
            .bind(now)
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(MonthlyComputeTotals {
                fargate_seconds_used: row.fargate_seconds_used,
                wake_count: row.wake_count,
                active_tasks: row.active_tasks,
            })
        })
    }

    fn get_user_limit(
        &self,
        user_github_id: i64,
    ) -> BoxFuture<'_, Result<Option<UserLimit>, ApiError>> {
        Box::pin(async move {
            let row = sqlx::query_as::<_, UserLimitRow>(
                r#"
                SELECT user_github_id, monthly_fargate_seconds_limit, updated_at
                FROM user_limits
                WHERE user_github_id = $1
                "#,
            )
            .bind(user_github_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(row.map(Into::into))
        })
    }

    fn set_user_limit(
        &self,
        user_github_id: i64,
        monthly_fargate_seconds_limit: Option<i64>,
    ) -> BoxFuture<'_, Result<UserLimit, ApiError>> {
        Box::pin(async move {
            let row = sqlx::query_as::<_, UserLimitRow>(
                r#"
                INSERT INTO user_limits (user_github_id, monthly_fargate_seconds_limit, updated_at)
                VALUES ($1, $2, now())
                ON CONFLICT (user_github_id)
                DO UPDATE SET
                    monthly_fargate_seconds_limit = EXCLUDED.monthly_fargate_seconds_limit,
                    updated_at = now()
                RETURNING user_github_id, monthly_fargate_seconds_limit, updated_at
                "#,
            )
            .bind(user_github_id)
            .bind(monthly_fargate_seconds_limit)
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(row.into())
        })
    }

    fn upsert_edge_telemetry(
        &self,
        rollups: &[EdgeTelemetryRollup],
    ) -> BoxFuture<'_, Result<u64, ApiError>> {
        let rollups = rollups.to_vec();
        Box::pin(async move {
            let mut accepted = 0u64;
            for item in rollups {
                let res = sqlx::query(
                    r#"
                    INSERT INTO edge_telemetry_rollups (
                        project_id, bucket_hour, request_count, cache_hit_count,
                        status_2xx, status_4xx, status_5xx, latency_sum_ms, latency_max_ms
                    )
                    SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9
                    WHERE EXISTS (SELECT 1 FROM projects WHERE id = $1)
                    ON CONFLICT (project_id, bucket_hour)
                    DO UPDATE SET
                        request_count = edge_telemetry_rollups.request_count + EXCLUDED.request_count,
                        cache_hit_count = edge_telemetry_rollups.cache_hit_count + EXCLUDED.cache_hit_count,
                        status_2xx = edge_telemetry_rollups.status_2xx + EXCLUDED.status_2xx,
                        status_4xx = edge_telemetry_rollups.status_4xx + EXCLUDED.status_4xx,
                        status_5xx = edge_telemetry_rollups.status_5xx + EXCLUDED.status_5xx,
                        latency_sum_ms = edge_telemetry_rollups.latency_sum_ms + EXCLUDED.latency_sum_ms,
                        latency_max_ms = GREATEST(edge_telemetry_rollups.latency_max_ms, EXCLUDED.latency_max_ms)
                    "#,
                )
                .bind(item.project_id)
                .bind(item.bucket_hour)
                .bind(item.request_count)
                .bind(item.cache_hit_count)
                .bind(item.status_2xx)
                .bind(item.status_4xx)
                .bind(item.status_5xx)
                .bind(item.latency_sum_ms)
                .bind(item.latency_max_ms)
                .execute(&self.pool)
                .await
                .map_err(map_sqlx_error)?;

                if res.rows_affected() > 0 {
                    accepted += 1;
                }
            }
            Ok(accepted)
        })
    }

    fn list_edge_telemetry(
        &self,
        project_id: Uuid,
        since: DateTime<Utc>,
    ) -> BoxFuture<'_, Result<Vec<EdgeTelemetryRollup>, ApiError>> {
        Box::pin(async move {
            let rows = sqlx::query_as::<_, EdgeTelemetryRollupRow>(
                r#"
                SELECT project_id, bucket_hour, request_count, cache_hit_count,
                       status_2xx, status_4xx, status_5xx, latency_sum_ms, latency_max_ms
                FROM edge_telemetry_rollups
                WHERE project_id = $1 AND bucket_hour >= $2
                ORDER BY bucket_hour ASC
                "#,
            )
            .bind(project_id)
            .bind(since)
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

            Ok(rows.into_iter().map(Into::into).collect())
        })
    }
}

#[derive(FromRow)]
struct ComputeUsageEventRow {
    id: Uuid,
    user_github_id: Option<i64>,
    project_id: Uuid,
    environment: String,
    deployment_id: Option<Uuid>,
    started_at: DateTime<Utc>,
    stopped_at: Option<DateTime<Utc>>,
    duration_seconds: Option<i64>,
    start_reason: String,
    stop_reason: Option<String>,
}

impl From<ComputeUsageEventRow> for ComputeUsageEvent {
    fn from(row: ComputeUsageEventRow) -> Self {
        Self {
            id: row.id,
            user_github_id: row.user_github_id,
            project_id: row.project_id,
            environment: row.environment,
            deployment_id: row.deployment_id,
            started_at: row.started_at,
            stopped_at: row.stopped_at,
            duration_seconds: row.duration_seconds,
            start_reason: row.start_reason,
            stop_reason: row.stop_reason,
        }
    }
}

#[derive(FromRow)]
struct MonthlyComputeTotalsRow {
    fargate_seconds_used: i64,
    wake_count: i64,
    active_tasks: i64,
}

#[derive(FromRow)]
struct UserLimitRow {
    user_github_id: i64,
    monthly_fargate_seconds_limit: Option<i64>,
    updated_at: DateTime<Utc>,
}

impl From<UserLimitRow> for UserLimit {
    fn from(row: UserLimitRow) -> Self {
        Self {
            user_github_id: row.user_github_id,
            monthly_fargate_seconds_limit: row.monthly_fargate_seconds_limit,
            updated_at: row.updated_at,
        }
    }
}

#[derive(FromRow)]
struct EdgeTelemetryRollupRow {
    project_id: Uuid,
    bucket_hour: DateTime<Utc>,
    request_count: i64,
    cache_hit_count: i64,
    status_2xx: i64,
    status_4xx: i64,
    status_5xx: i64,
    latency_sum_ms: i64,
    latency_max_ms: i64,
}

impl From<EdgeTelemetryRollupRow> for EdgeTelemetryRollup {
    fn from(row: EdgeTelemetryRollupRow) -> Self {
        Self {
            project_id: row.project_id,
            bucket_hour: row.bucket_hour,
            request_count: row.request_count,
            cache_hit_count: row.cache_hit_count,
            status_2xx: row.status_2xx,
            status_4xx: row.status_4xx,
            status_5xx: row.status_5xx,
            latency_sum_ms: row.latency_sum_ms,
            latency_max_ms: row.latency_max_ms,
        }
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
