pub mod access_request;
pub mod build;
pub mod deployment;
pub mod env_var;
pub mod project;
pub mod telemetry;

pub use access_request::{AccessRequest, AccessRequestStatus};
pub use build::{
    Build, BuildLog, BuildStatus, BuildTarget, GitHubInstallation, GitHubInstallationEvent,
    GitHubInstallationRepositoriesEvent, GitHubPushEvent, GitHubRepository, MAX_BUILD_LOG_BYTES,
    format_bounded_logs,
};
pub use deployment::{
    CreateDeploymentRequest, Deployment, DeploymentStatus, EvalStatus, TargetType,
};
pub use env_var::{
    EnvScopeQuery, MASKED_ENV_VALUE, MaskedEnvVar, ProjectEnvVar, ProjectEnvVarsResponse,
    UpsertEnvVarsRequest, mask_env_value, normalize_environment, validate_env_key,
};
pub use project::{
    CreateProjectRequest, InspectRepoRequest, MAX_PROJECT_NAME_LEN, Project, ProjectMode,
    ProjectUpdate, UpdateProjectRequest, default_edge_cache_enabled, default_eval_gate_enabled,
    normalize_root_dir, normalize_subdomain,
};
pub use telemetry::{
    ComputeUsageEvent, DEFAULT_MONTHLY_FARGATE_SECONDS_LIMIT, EdgeTelemetryBatchRequest,
    EdgeTelemetryEventInput, EdgeTelemetryRollup, MonthlyComputeTotals, ProjectTelemetryResponse,
    ProjectTelemetrySummary, UsageResponse, UserLimit, summarize_rollups, truncate_to_hour,
};

macro_rules! impl_pg_text_enum {
    ($ty:ty, $parse:expr) => {
        impl sqlx::Type<sqlx::Postgres> for $ty {
            fn type_info() -> sqlx::postgres::PgTypeInfo {
                <String as sqlx::Type<sqlx::Postgres>>::type_info()
            }
            fn compatible(ty: &sqlx::postgres::PgTypeInfo) -> bool {
                <String as sqlx::Type<sqlx::Postgres>>::compatible(ty)
            }
        }

        impl<'r> sqlx::Decode<'r, sqlx::Postgres> for $ty {
            fn decode(
                value: sqlx::postgres::PgValueRef<'r>,
            ) -> Result<Self, sqlx::error::BoxDynError> {
                let s = <&str as sqlx::Decode<'r, sqlx::Postgres>>::decode(value)?;
                ($parse)(s)
            }
        }
    };
}

impl_pg_text_enum!(ProjectMode, |s| ProjectMode::parse(s)
    .map_err(|e| e.to_string().into()));
impl_pg_text_enum!(TargetType, |s| TargetType::parse(s)
    .map_err(|e| e.to_string().into()));
impl_pg_text_enum!(DeploymentStatus, |s| DeploymentStatus::parse(s)
    .map_err(|e| e.to_string().into()));
impl_pg_text_enum!(EvalStatus, |s| EvalStatus::parse(s)
    .map_err(|e| e.to_string().into()));
impl_pg_text_enum!(BuildStatus, |s| BuildStatus::parse(s)
    .map_err(|e| e.to_string().into()));
impl_pg_text_enum!(BuildTarget, |s| BuildTarget::parse(s)
    .map_err(|e| e.to_string().into()));
impl_pg_text_enum!(AccessRequestStatus, |s| Ok(AccessRequestStatus::from_db(s)));
