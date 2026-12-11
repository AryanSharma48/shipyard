use crate::AppState;
use crate::adapter::ecs::ecs_service_name;
use crate::auth::AuthUser;
use crate::aws::{AwsCredentials, AwsSigV4Client};
use crate::error::ApiError;
use crate::routes::projects::get_owned_project;
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct ProjectLogsQuery {
    pub environment: Option<String>,
    pub limit: Option<u32>,
    pub start_time: Option<i64>,
    pub filter: Option<String>,
    pub next_token: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeLogEvent {
    pub timestamp: i64,
    pub message: String,
    pub log_stream_name: Option<String>,
    pub event_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectRuntimeLogsResponse {
    pub project_id: Uuid,
    pub environment: String,
    pub log_group: String,
    pub stream_prefix: String,
    pub configured: bool,
    pub events: Vec<RuntimeLogEvent>,
    pub next_token: Option<String>,
}

pub async fn get_project_logs(
    State(state): State<AppState>,
    auth_user: Option<Extension<AuthUser>>,
    Path(project_id): Path<Uuid>,
    Query(query): Query<ProjectLogsQuery>,
) -> Result<Json<ProjectRuntimeLogsResponse>, ApiError> {
    get_owned_project(&state, project_id, auth_user.as_deref()).await?;

    let environment = query
        .environment
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .unwrap_or("production")
        .to_string();

    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let log_group = state.ecs_log_group_name.clone();
    let stream_prefix = ecs_service_name(project_id, &environment);

    let credentials = state
        .aws_credentials
        .clone()
        .unwrap_or_else(|| AwsCredentials::from_env(None));

    if !credentials.is_configured() {
        return Ok(Json(ProjectRuntimeLogsResponse {
            project_id,
            environment,
            log_group,
            stream_prefix,
            configured: false,
            events: Vec::new(),
            next_token: None,
        }));
    }

    let endpoint = state
        .cloudwatch_logs_endpoint
        .clone()
        .unwrap_or_else(|| format!("https://logs.{}.amazonaws.com/", credentials.region));

    let aws = AwsSigV4Client::new(credentials);

    let mut payload = json!({
        "logGroupName": log_group,
        "logStreamNamePrefix": stream_prefix,
        "limit": limit,
        "interleaved": true,
    });

    if let Some(start_time) = query.start_time {
        payload["startTime"] = json!(start_time);
    }
    if let Some(filter) = query
        .filter
        .as_deref()
        .map(str::trim)
        .filter(|f| !f.is_empty())
    {
        payload["filterPattern"] = json!(filter);
    }
    if let Some(token) = query
        .next_token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        payload["nextToken"] = json!(token);
    }

    let response = match aws
        .post_json_rpc(
            &endpoint,
            "logs",
            "application/x-amz-json-1.1",
            "Logs_20140328.FilterLogEvents",
            &payload,
        )
        .await
    {
        Ok(resp) => resp,
        Err(ApiError::Internal(msg)) if msg.contains("ResourceNotFoundException") => {
            return Ok(Json(ProjectRuntimeLogsResponse {
                project_id,
                environment,
                log_group,
                stream_prefix,
                configured: true,
                events: Vec::new(),
                next_token: None,
            }));
        }
        Err(err) => return Err(err),
    };

    let events = response
        .get("events")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|ev| {
                    let message = ev.get("message")?.as_str()?;
                    let timestamp = ev.get("timestamp").and_then(|t| t.as_i64()).unwrap_or(0);
                    Some(RuntimeLogEvent {
                        timestamp,
                        message: message.trim_end_matches(['\r', '\n']).to_string(),
                        log_stream_name: ev
                            .get("logStreamName")
                            .and_then(|s| s.as_str())
                            .map(str::to_string),
                        event_id: ev
                            .get("eventId")
                            .and_then(|s| s.as_str())
                            .map(str::to_string),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let next_token = response
        .get("nextToken")
        .and_then(|v| v.as_str())
        .map(str::to_string);

    Ok(Json(ProjectRuntimeLogsResponse {
        project_id,
        environment,
        log_group,
        stream_prefix,
        configured: true,
        events,
        next_token,
    }))
}
