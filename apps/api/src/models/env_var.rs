use crate::error::ApiError;
use crate::models::BuildTarget;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

pub const MASKED_ENV_VALUE: &str = "********";

/// Masks secret values for read responses while preserving empty-string distinction.
pub fn mask_env_value(value: &str) -> String {
    if value.is_empty() {
        String::new()
    } else {
        MASKED_ENV_VALUE.to_string()
    }
}

/// Normalizes an optional environment name, defaulting to `"production"`.
pub fn normalize_environment(environment: Option<&str>) -> Result<String, ApiError> {
    match environment {
        None => Ok("production".to_string()),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(ApiError::BadRequest(
                    "Environment cannot be empty".to_string(),
                ));
            }
            if trimmed.len() > 100 {
                return Err(ApiError::BadRequest(
                    "Environment name must be at most 100 characters".to_string(),
                ));
            }
            Ok(trimmed.to_string())
        }
    }
}

/// Validates POSIX-style environment variable keys (`[A-Za-z_][A-Za-z0-9_]*`, max 255 bytes).
pub fn validate_env_key(key: &str) -> Result<(), ApiError> {
    if key.is_empty() || key.len() > 255 {
        return Err(ApiError::BadRequest(
            "Environment variable key must be between 1 and 255 characters".to_string(),
        ));
    }

    let bytes = key.as_bytes();
    let valid_first = bytes[0].is_ascii_alphabetic() || bytes[0] == b'_';
    let valid_rest = bytes[1..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_');

    if !valid_first || !valid_rest {
        return Err(ApiError::BadRequest(format!(
            "Invalid environment variable key '{key}': must start with a letter or underscore and contain only letters, digits, or underscores"
        )));
    }

    Ok(())
}

/// Internal persisted project/environment runtime variable (contains plaintext value).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ProjectEnvVar {
    pub project_id: Uuid,
    pub environment: String,
    pub target: BuildTarget,
    pub key: String,
    pub value: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Redacted environment variable returned by HTTP API endpoints.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MaskedEnvVar {
    pub key: String,
    pub value: String,
    pub updated_at: DateTime<Utc>,
}

impl MaskedEnvVar {
    pub fn from_env_var(var: &ProjectEnvVar) -> Self {
        Self {
            key: var.key.clone(),
            value: mask_env_value(&var.value),
            updated_at: var.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectEnvVarsResponse {
    pub project_id: Uuid,
    pub environment: String,
    pub target: BuildTarget,
    pub variables: Vec<MaskedEnvVar>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpsertEnvVarsRequest {
    pub environment: Option<String>,
    #[serde(default)]
    pub target: Option<BuildTarget>,
    pub variables: BTreeMap<String, String>,
}

impl UpsertEnvVarsRequest {
    pub fn validate(&self) -> Result<(), ApiError> {
        if self.variables.is_empty() {
            return Err(ApiError::BadRequest(
                "At least one environment variable must be provided".to_string(),
            ));
        }

        if let Some(env) = &self.environment {
            normalize_environment(Some(env))?;
        }

        for key in self.variables.keys() {
            validate_env_key(key)?;
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct EnvScopeQuery {
    pub environment: Option<String>,
    #[serde(default)]
    pub target: Option<BuildTarget>,
}
