use crate::error::ApiError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use uuid::Uuid;

/// Normalizes a project subdirectory path.
///
/// Returns `Ok(None)` when the path refers to the repository root (`None`, `""`, `"."`, `"./"`, `"/"`).
/// Rejects empty segments, traversal (`..`), and unsupported characters.
pub fn normalize_root_dir(raw: Option<&str>) -> Result<Option<String>, ApiError> {
    let Some(raw_val) = raw else {
        return Ok(None);
    };

    let trimmed = raw_val.trim();
    if trimmed.is_empty() || matches!(trimmed, "." | "./" | "/") {
        return Ok(None);
    }

    let replaced = trimmed.replace('\\', "/");
    let mut s = replaced.as_str();
    while let Some(rest) = s.strip_prefix("./") {
        s = rest;
    }
    let s = s.trim_matches('/');

    if s.is_empty() || s == "." {
        return Ok(None);
    }

    for seg in s.split('/') {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || !seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(ApiError::BadRequest(format!(
                "Invalid root_dir '{raw_val}': must be a relative repository subdirectory without traversal"
            )));
        }
    }

    Ok(Some(s.to_string()))
}

fn deserialize_optional_root_dir<'de, D>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

pub const MAX_PROJECT_NAME_LEN: usize = 63;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Project {
    pub id: Uuid,
    pub name: String,
    pub repo_url: String,
    pub default_branch: String,
    pub root_dir: Option<String>,
    pub owner_github_id: Option<i64>,
    pub owner_username: Option<String>,
    #[serde(default)]
    pub github_installation_id: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateProjectRequest {
    pub name: String,
    pub repo_url: String,
    pub default_branch: Option<String>,
    #[serde(default)]
    pub root_dir: Option<String>,
}

impl CreateProjectRequest {
    pub fn validate(&self) -> Result<(), ApiError> {
        if self.name.trim().is_empty() {
            return Err(ApiError::BadRequest(
                "Project name cannot be empty".to_string(),
            ));
        }
        if self.name.trim().chars().count() > MAX_PROJECT_NAME_LEN {
            return Err(ApiError::BadRequest(format!(
                "Project name cannot exceed {MAX_PROJECT_NAME_LEN} characters"
            )));
        }

        if self.repo_url.trim().is_empty() {
            return Err(ApiError::BadRequest(
                "Repository URL cannot be empty".to_string(),
            ));
        }

        normalize_root_dir(self.root_dir.as_deref())?;

        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateProjectRequest {
    pub name: Option<String>,
    pub default_branch: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_root_dir")]
    pub root_dir: Option<Option<String>>,
}

impl UpdateProjectRequest {
    pub fn validate(&self) -> Result<(), ApiError> {
        if let Some(name) = &self.name {
            if name.trim().is_empty() {
                return Err(ApiError::BadRequest(
                    "Project name cannot be empty".to_string(),
                ));
            }
            if name.trim().chars().count() > MAX_PROJECT_NAME_LEN {
                return Err(ApiError::BadRequest(format!(
                    "Project name cannot exceed {MAX_PROJECT_NAME_LEN} characters"
                )));
            }
        }

        if let Some(branch) = &self.default_branch
            && branch.trim().is_empty()
        {
            return Err(ApiError::BadRequest(
                "Default branch cannot be empty".to_string(),
            ));
        }

        if let Some(Some(dir)) = &self.root_dir {
            normalize_root_dir(Some(dir.as_str()))?;
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct InspectRepoRequest {
    pub repo_url: String,
    pub branch: Option<String>,
}
