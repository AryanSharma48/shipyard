use crate::error::ApiError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildStatus {
    Queued,
    Building,
    Succeeded,
    Failed,
    Cancelled,
}

impl BuildStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            BuildStatus::Queued => "queued",
            BuildStatus::Building => "building",
            BuildStatus::Succeeded => "succeeded",
            BuildStatus::Failed => "failed",
            BuildStatus::Cancelled => "cancelled",
        }
    }

    pub fn parse(value: &str) -> Result<Self, ApiError> {
        match value {
            "queued" => Ok(BuildStatus::Queued),
            "building" => Ok(BuildStatus::Building),
            "succeeded" => Ok(BuildStatus::Succeeded),
            "failed" => Ok(BuildStatus::Failed),
            "cancelled" => Ok(BuildStatus::Cancelled),
            other => Err(ApiError::Internal(format!(
                "Invalid build status in persistence layer: '{other}'"
            ))),
        }
    }

    pub fn can_transition_to(&self, next: &BuildStatus) -> bool {
        matches!(
            (self, next),
            (BuildStatus::Queued, BuildStatus::Building)
                | (BuildStatus::Queued, BuildStatus::Cancelled)
                | (BuildStatus::Building, BuildStatus::Building)
                | (BuildStatus::Building, BuildStatus::Succeeded)
                | (BuildStatus::Building, BuildStatus::Failed)
                | (BuildStatus::Building, BuildStatus::Cancelled)
        )
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildTarget {
    #[default]
    Backend,
    Frontend,
}

impl BuildTarget {
    pub fn as_str(&self) -> &'static str {
        match self {
            BuildTarget::Backend => "backend",
            BuildTarget::Frontend => "frontend",
        }
    }

    pub fn parse(value: &str) -> Result<Self, ApiError> {
        match value {
            "backend" => Ok(BuildTarget::Backend),
            "frontend" => Ok(BuildTarget::Frontend),
            other => Err(ApiError::Internal(format!(
                "Invalid build_target in persistence layer: '{other}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Build {
    pub id: Uuid,
    pub project_id: Uuid,
    pub commit_sha: String,
    pub branch: String,
    pub status: BuildStatus,
    #[serde(default)]
    pub build_target: BuildTarget,
    pub image_digest: Option<String>,
    #[serde(default)]
    pub artifact_prefix: Option<String>,
    #[serde(default)]
    pub delivery_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub failure_reason: Option<String>,
}

pub const MAX_BUILD_LOG_BYTES: usize = 128 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BuildLog {
    pub build_id: Uuid,
    pub content: String,
    pub truncated: bool,
    pub updated_at: DateTime<Utc>,
}

/// Joins log lines and keeps the trailing `max_bytes` on a valid UTF-8 boundary so failure
/// diagnostics at the end of a build are preserved without bloating storage.
pub fn format_bounded_logs(lines: &[String], max_bytes: usize) -> (String, bool) {
    let joined = lines.join("\n");
    if joined.len() <= max_bytes {
        return (joined, false);
    }

    let mut start = joined.len() - max_bytes;
    while start < joined.len() && !joined.is_char_boundary(start) {
        start += 1;
    }

    (joined[start..].to_string(), true)
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubRepository {
    pub full_name: String,
    pub clone_url: Option<String>,
    pub html_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubInstallationAccount {
    pub id: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubInstallation {
    pub id: i64,
    #[serde(default)]
    pub account: Option<GitHubInstallationAccount>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubPushEvent {
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub after: String,
    pub repository: GitHubRepository,
    #[serde(default)]
    pub installation: Option<GitHubInstallation>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubInstallationEvent {
    pub action: String,
    pub installation: GitHubInstallation,
    #[serde(default)]
    pub repositories: Vec<GitHubRepository>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubInstallationRepositoriesEvent {
    pub action: String,
    pub installation: GitHubInstallation,
    #[serde(default)]
    pub repositories_added: Vec<GitHubRepository>,
    #[serde(default)]
    pub repositories_removed: Vec<GitHubRepository>,
}

impl GitHubPushEvent {
    pub fn branch_name(&self) -> &str {
        if let Some(stripped) = self.git_ref.strip_prefix("refs/heads/") {
            stripped
        } else {
            &self.git_ref
        }
    }

    pub fn is_branch_deletion(&self) -> bool {
        self.after == "0000000000000000000000000000000000000000"
    }
}
