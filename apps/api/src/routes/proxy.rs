use crate::AppState;
use crate::adapter::ecs::slugify_project_name;
use crate::error::ApiError;
use crate::models::Project;
use axum::{
    Json,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use serde_json::json;
use std::time::Duration;
use uuid::Uuid;

pub async fn proxy_app_root(
    State(state): State<AppState>,
    Path(project_ref): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    forward_to_app(state, project_ref, "", method, uri, headers, body).await
}

pub async fn proxy_app_path(
    State(state): State<AppState>,
    Path((project_ref, rest)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    forward_to_app(state, project_ref, &rest, method, uri, headers, body).await
}

async fn resolve_project(state: &AppState, project_ref: &str) -> Result<Project, ApiError> {
    if let Ok(project_id) = Uuid::parse_str(project_ref)
        && let Some(project) = state.store.get_project(project_id).await?
    {
        return Ok(project);
    }

    let needle = project_ref.trim().to_ascii_lowercase();
    let projects = state.store.list_projects().await?;
    projects
        .into_iter()
        .find(|p| p.name.to_ascii_lowercase() == needle || slugify_project_name(&p.name) == needle)
        .ok_or_else(|| ApiError::NotFound(format!("Project '{project_ref}' not found")))
}

async fn forward_to_app(
    state: AppState,
    project_ref: String,
    rest: &str,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let project = resolve_project(&state, &project_ref).await?;

    let Some(upstream) = state
        .adapter
        .resolve_upstream(project.id, "production")
        .await?
    else {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "error": format!("No active runtime service found for project '{}'", project.name)
            })),
        )
            .into_response());
    };

    let sub_path = rest.trim_start_matches('/');
    let mut target_url = if sub_path.is_empty() {
        format!("{}/", upstream.trim_end_matches('/'))
    } else {
        format!("{}/{sub_path}", upstream.trim_end_matches('/'))
    };
    if let Some(query) = uri.query() {
        target_url.push('?');
        target_url.push_str(query);
    }

    let req_method = reqwest::Method::from_bytes(method.as_str().as_bytes())
        .map_err(|err| ApiError::BadRequest(format!("Unsupported HTTP method: {err}")))?;

    let client = crate::aws::default_http_client();
    let mut builder = client
        .request(req_method, &target_url)
        .timeout(Duration::from_secs(30));

    for (name, value) in &headers {
        if !is_hop_by_hop_header(name.as_str()) {
            builder = builder.header(name.as_str(), value.as_bytes());
        }
    }

    if !body.is_empty() {
        builder = builder.body(body.to_vec());
    }

    let upstream_resp = match builder.send().await {
        Ok(resp) => resp,
        Err(err) => {
            return Ok((
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": format!("Upstream container request failed: {err}") })),
            )
                .into_response());
        }
    };

    let status =
        StatusCode::from_u16(upstream_resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);

    let mut resp_headers = HeaderMap::new();
    for (name, value) in upstream_resp.headers() {
        if !is_hop_by_hop_header(name.as_str())
            && let (Ok(h_name), Ok(h_val)) = (
                HeaderName::from_bytes(name.as_str().as_bytes()),
                HeaderValue::from_bytes(value.as_bytes()),
            )
        {
            resp_headers.append(h_name, h_val);
        }
    }

    let resp_bytes = match upstream_resp.bytes().await {
        Ok(bytes) => bytes,
        Err(err) => {
            return Ok((
                StatusCode::BAD_GATEWAY,
                Json(json!({
                    "error": format!("Failed reading upstream container response: {err}")
                })),
            )
                .into_response());
        }
    };

    Ok((status, resp_headers, resp_bytes).into_response())
}

fn is_hop_by_hop_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "upgrade"
            | "host"
            | "content-length"
    )
}
