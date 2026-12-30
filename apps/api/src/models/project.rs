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

pub fn default_edge_cache_enabled() -> bool {
    true
}

pub fn default_eval_gate_enabled() -> bool {
    true
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectMode {
    Static,
    #[default]
    Backend,
    Fullstack,
}

impl ProjectMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProjectMode::Static => "static",
            ProjectMode::Backend => "backend",
            ProjectMode::Fullstack => "fullstack",
        }
    }

    pub fn allows_target(self, target: crate::models::BuildTarget) -> bool {
        matches!(
            (self, target),
            (ProjectMode::Static, crate::models::BuildTarget::Frontend)
                | (ProjectMode::Backend, crate::models::BuildTarget::Backend)
                | (ProjectMode::Fullstack, _)
        )
    }

    pub fn parse(value: &str) -> Result<Self, ApiError> {
        match value {
            "static" => Ok(ProjectMode::Static),
            "backend" => Ok(ProjectMode::Backend),
            "fullstack" => Ok(ProjectMode::Fullstack),
            other => Err(ApiError::Internal(format!(
                "Invalid project_mode in persistence layer: '{other}'"
            ))),
        }
    }
}

pub fn normalize_subdomain(raw: Option<&str>) -> Result<Option<String>, ApiError> {
    let Some(raw_val) = raw else {
        return Ok(None);
    };
    let trimmed = raw_val.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > MAX_PROJECT_NAME_LEN
        || trimmed.starts_with('-')
        || trimmed.ends_with('-')
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(ApiError::BadRequest(format!(
            "Invalid subdomain '{raw_val}': must be 1-{MAX_PROJECT_NAME_LEN} lowercase letters, digits, or hyphens"
        )));
    }
    Ok(Some(trimmed))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, sqlx::FromRow)]
pub struct Project {
    pub id: Uuid,
    pub name: String,
    pub repo_url: String,
    pub default_branch: String,
    pub root_dir: Option<String>,
    #[serde(default)]
    pub project_mode: ProjectMode,
    #[serde(default)]
    pub frontend_repo_url: Option<String>,
    #[serde(default)]
    pub frontend_root_dir: Option<String>,
    #[serde(default)]
    pub frontend_build_output: Option<String>,
    #[serde(default)]
    pub backend_root_dir: Option<String>,
    #[serde(default)]
    pub strip_api_prefix: bool,
    #[serde(default = "default_edge_cache_enabled")]
    pub edge_cache_enabled: bool,
    #[serde(default = "default_eval_gate_enabled")]
    pub eval_gate_enabled: bool,
    #[serde(default)]
    pub subdomain: Option<String>,
    pub owner_github_id: Option<i64>,
    pub owner_username: Option<String>,
    #[serde(default)]
    pub github_installation_id: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Project {
    /// Effective root directory for backend builds (`backend_root_dir` falls back to `root_dir`).
    pub fn effective_backend_root_dir(&self) -> Option<&str> {
        self.backend_root_dir
            .as_deref()
            .or(self.root_dir.as_deref())
    }

    /// Effective repo URL for frontend builds (`frontend_repo_url` falls back to `repo_url`).
    pub fn effective_frontend_repo_url(&self) -> &str {
        self.frontend_repo_url
            .as_deref()
            .unwrap_or(self.repo_url.as_str())
    }

    /// Effective root directory for frontend builds (`frontend_root_dir` falls back to `root_dir`).
    pub fn effective_frontend_root_dir(&self) -> Option<&str> {
        self.frontend_root_dir
            .as_deref()
            .or(self.root_dir.as_deref())
    }

    /// Effective public subdomain for edge routing (`subdomain` falls back to slugified `name`).
    pub fn effective_subdomain(&self) -> Option<String> {
        if let Some(raw_sub) = self
            .subdomain
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let sub = normalize_subdomain(Some(raw_sub)).ok().flatten()?;
            return (!crate::adapter::ecs::is_reserved_project_slug(&sub)).then_some(sub);
        }
        let slug = crate::adapter::ecs::slugify_project_name(&self.name);
        if slug.is_empty() || crate::adapter::ecs::is_reserved_project_slug(&slug) {
            None
        } else {
            Some(slug)
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProjectUpdate {
    pub name: Option<String>,
    pub default_branch: Option<String>,
    pub root_dir: Option<Option<String>>,
    pub project_mode: Option<ProjectMode>,
    pub frontend_repo_url: Option<Option<String>>,
    pub frontend_root_dir: Option<Option<String>>,
    pub frontend_build_output: Option<Option<String>>,
    pub backend_root_dir: Option<Option<String>>,
    pub strip_api_prefix: Option<bool>,
    pub edge_cache_enabled: Option<bool>,
    pub eval_gate_enabled: Option<bool>,
    pub subdomain: Option<Option<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateProjectRequest {
    pub name: String,
    pub repo_url: String,
    pub default_branch: Option<String>,
    #[serde(default)]
    pub root_dir: Option<String>,
    #[serde(default)]
    pub project_mode: Option<ProjectMode>,
    #[serde(default)]
    pub frontend_repo_url: Option<String>,
    #[serde(default)]
    pub frontend_root_dir: Option<String>,
    #[serde(default)]
    pub frontend_build_output: Option<String>,
    #[serde(default)]
    pub backend_root_dir: Option<String>,
    #[serde(default)]
    pub strip_api_prefix: Option<bool>,
    #[serde(default)]
    pub edge_cache_enabled: Option<bool>,
    #[serde(default)]
    pub eval_gate_enabled: Option<bool>,
    #[serde(default)]
    pub subdomain: Option<String>,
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
        normalize_root_dir(self.frontend_root_dir.as_deref())?;
        normalize_root_dir(self.frontend_build_output.as_deref())?;
        normalize_root_dir(self.backend_root_dir.as_deref())?;
        normalize_subdomain(self.subdomain.as_deref())?;

        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateProjectRequest {
    pub name: Option<String>,
    pub default_branch: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_root_dir")]
    pub root_dir: Option<Option<String>>,
    #[serde(default)]
    pub project_mode: Option<ProjectMode>,
    #[serde(default, deserialize_with = "deserialize_optional_root_dir")]
    pub frontend_repo_url: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_optional_root_dir")]
    pub frontend_root_dir: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_optional_root_dir")]
    pub frontend_build_output: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_optional_root_dir")]
    pub backend_root_dir: Option<Option<String>>,
    #[serde(default)]
    pub strip_api_prefix: Option<bool>,
    #[serde(default)]
    pub edge_cache_enabled: Option<bool>,
    #[serde(default)]
    pub eval_gate_enabled: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_optional_root_dir")]
    pub subdomain: Option<Option<String>>,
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
        if let Some(Some(dir)) = &self.frontend_root_dir {
            normalize_root_dir(Some(dir.as_str()))?;
        }
        if let Some(Some(dir)) = &self.frontend_build_output {
            normalize_root_dir(Some(dir.as_str()))?;
        }
        if let Some(Some(dir)) = &self.backend_root_dir {
            normalize_root_dir(Some(dir.as_str()))?;
        }
        if let Some(Some(sub)) = &self.subdomain {
            normalize_subdomain(Some(sub.as_str()))?;
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct InspectRepoRequest {
    pub repo_url: String,
    pub branch: Option<String>,
}
