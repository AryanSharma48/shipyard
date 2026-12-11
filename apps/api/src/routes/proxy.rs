use crate::AppState;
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
use std::sync::OnceLock;
use std::time::Duration;
use uuid::Uuid;

// shortcut: 10 MiB buffered cap, switch to streaming if apps need large files or SSE
const MAX_PROXY_RESPONSE_BYTES: usize = 10 * 1024 * 1024;

fn proxy_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .expect("failed to build proxy HTTP client")
    })
}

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
    state
        .store
        .get_project_by_slug(&needle)
        .await?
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

    let client = proxy_http_client();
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

    let mut upstream_resp = match builder.send().await {
        Ok(resp) => resp,
        Err(err) => {
            return Ok((
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": format!("Upstream container request failed: {err}") })),
            )
                .into_response());
        }
    };

    if upstream_resp
        .content_length()
        .is_some_and(|len| len > MAX_PROXY_RESPONSE_BYTES as u64)
    {
        return Ok((
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "error": "Upstream container response exceeded maximum allowed size"
            })),
        )
            .into_response());
    }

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

    let mut resp_bytes = Vec::new();
    while let Some(chunk) = match upstream_resp.chunk().await {
        Ok(chunk) => chunk,
        Err(err) => {
            return Ok((
                StatusCode::BAD_GATEWAY,
                Json(json!({
                    "error": format!("Failed reading upstream container response: {err}")
                })),
            )
                .into_response());
        }
    } {
        if resp_bytes.len().saturating_add(chunk.len()) > MAX_PROXY_RESPONSE_BYTES {
            return Ok((
                StatusCode::BAD_GATEWAY,
                Json(json!({
                    "error": "Upstream container response exceeded maximum allowed size"
                })),
            )
                .into_response());
        }
        resp_bytes.extend_from_slice(&chunk);
    }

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
