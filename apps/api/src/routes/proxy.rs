use crate::AppState;
use crate::error::ApiError;
use crate::models::Project;
use crate::routes::telemetry::check_project_compute_cap;
use axum::{
    Json,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header},
    response::{Html, IntoResponse, Response},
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
    let project = match resolve_project(&state, &project_ref).await {
        Ok(project) => project,
        Err(ApiError::NotFound(msg)) => {
            return Ok(proxy_error_response(
                &headers,
                StatusCode::NOT_FOUND,
                "Boo! App not found!",
                &format!("No project named '{project_ref}' exists on Shipyard."),
                msg,
            ));
        }
        Err(err) => return Err(err),
    };

    let sub_path = rest.trim_start_matches('/');
    let no_wake_requested = headers
        .get("x-shipyard-no-wake")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim() == "1");
    let probe_path = sub_path.trim_end_matches('/');
    let is_probe = method == Method::HEAD
        || probe_path.eq_ignore_ascii_case("health")
        || probe_path.eq_ignore_ascii_case("api/health")
        || probe_path.eq_ignore_ascii_case("healthz");

    if !state.adapter.is_awake(project.id, "production").await {
        if no_wake_requested || is_probe {
            return Ok(proxy_error_response(
                &headers,
                StatusCode::SERVICE_UNAVAILABLE,
                "Anchored for the night!",
                &format!(
                    "Project '{}' is currently sleeping and did not wake for a probe request.",
                    project.name
                ),
                format!(
                    "Project '{}' is sleeping; probe requests do not wake Fargate tasks",
                    project.name
                ),
            ));
        }

        if let Some(cap) = check_project_compute_cap(&state, &project).await? {
            return Ok(proxy_error_response(
                &headers,
                StatusCode::TOO_MANY_REQUESTS,
                "Monthly compute limit reached",
                &format!(
                    "Project '{}' cannot wake because the account reached its monthly Fargate compute limit ({}s / {}s).",
                    project.name, cap.used_seconds, cap.limit_seconds
                ),
                format!(
                    "Monthly Fargate compute limit reached ({}s / {}s)",
                    cap.used_seconds, cap.limit_seconds
                ),
            ));
        }
    }

    let sub_path = rest.trim_start_matches('/');
    let no_wake_requested = headers
        .get("x-shipyard-no-wake")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim() == "1");
    let is_probe = method == Method::HEAD
        || sub_path.eq_ignore_ascii_case("health")
        || sub_path.eq_ignore_ascii_case("api/health");

    if !state.adapter.is_awake(project.id, "production").await {
        if no_wake_requested || is_probe {
            return Ok(proxy_error_response(
                &headers,
                StatusCode::SERVICE_UNAVAILABLE,
                "Anchored for the night!",
                &format!(
                    "Project '{}' is currently sleeping and did not wake for a probe request.",
                    project.name
                ),
                format!(
                    "Project '{}' is sleeping; probe requests do not wake Fargate tasks",
                    project.name
                ),
            ));
        }

        if let Some(cap) = check_project_compute_cap(&state, &project).await? {
            return Ok(proxy_error_response(
                &headers,
                StatusCode::TOO_MANY_REQUESTS,
                "Monthly compute limit reached",
                &format!(
                    "Project '{}' cannot wake because the account reached its monthly Fargate compute limit ({}s / {}s).",
                    project.name, cap.used_seconds, cap.limit_seconds
                ),
                format!(
                    "Monthly Fargate compute limit reached ({}s / {}s)",
                    cap.used_seconds, cap.limit_seconds
                ),
            ));
        }
    }

    let Some(upstream) = state
        .adapter
        .resolve_upstream(project.id, "production")
        .await?
    else {
        return Ok(proxy_error_response(
            &headers,
            StatusCode::SERVICE_UNAVAILABLE,
            "Docked for repairs!",
            &format!(
                "Project '{}' has no active deployment running right now.",
                project.name
            ),
            format!(
                "No active runtime service found for project '{}'",
                project.name
            ),
        ));
    };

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
        if !is_hop_by_hop_header(name.as_str())
            && !name.as_str().eq_ignore_ascii_case("x-shipyard-no-wake")
        {
            builder = builder.header(name.as_str(), value.as_bytes());
        }
    }

    if !body.is_empty() {
        builder = builder.body(body.to_vec());
    }

    let mut upstream_resp = match builder.send().await {
        Ok(resp) => resp,
        Err(err) => {
            eprintln!("Upstream container request failed: {err}");
            return Ok(proxy_error_response(
                &headers,
                StatusCode::BAD_GATEWAY,
                "Sparks in the hull!",
                "The app container failed to respond.",
                "Upstream container request failed".to_string(),
            ));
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
            eprintln!("Failed reading upstream container response: {err}");
            return Ok((
                StatusCode::BAD_GATEWAY,
                Json(json!({
                    "error": "Failed reading upstream container response"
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

fn wants_html(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.contains("text/html"))
}

fn escape_html(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn proxy_error_response(
    headers: &HeaderMap,
    status: StatusCode,
    title: &str,
    subtitle: &str,
    json_message: String,
) -> Response {
    if !wants_html(headers) {
        return (status, Json(json!({ "error": json_message }))).into_response();
    }

    let code = status.as_u16();
    let d1 = code / 100;
    let d3 = code % 10;
    let home_url = std::env::var("SHIPYARD_APP_DOMAIN")
        .ok()
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty())
        .map(|d| format!("https://{d}"))
        .unwrap_or_else(|| "/".to_string());

    let html = format!(
        r##"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>{code} - {title}</title>
  <style>
    * {{ box-sizing: border-box; margin: 0; padding: 0; }}
    body {{
      min-height: 100vh;
      background: #f7f8fa;
      color: #14161c;
      font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
      display: flex;
      flex-direction: column;
      align-items: center;
      justify-content: center;
      padding: 4rem 1.5rem;
      text-align: center;
    }}
    .hero {{ display: flex; align-items: center; justify-content: center; gap: 1.25rem; }}
    .digit {{ font-size: clamp(4rem, 10vw, 6rem); font-weight: 700; line-height: 1; color: rgba(20, 22, 28, 0.65); user-select: none; }}
    .ghost {{ height: 9rem; width: auto; }}
    h1 {{ margin-top: 2rem; font-size: clamp(1.75rem, 4vw, 2.25rem); font-weight: 700; letter-spacing: -0.03em; }}
    p {{ margin-top: 0.75rem; max-width: 28rem; font-size: 1rem; color: #7b7f8a; line-height: 1.5; }}
    a {{
      margin-top: 2.5rem;
      display: inline-flex;
      align-items: center;
      border-radius: 0.375rem;
      background: #2b8bf2;
      padding: 0.625rem 1.25rem;
      font-size: 0.875rem;
      font-weight: 500;
      color: #ffffff;
      text-decoration: none;
    }}
    a:hover {{ background: #1d74d8; }}
  </style>
</head>
<body>
  <div class="hero">
    <span class="digit">{d1}</span>
    <svg class="ghost" viewBox="0 0 140 180" fill="none" xmlns="http://www.w3.org/2000/svg" role="img" aria-label="Shipyard ghost">
      <path d="M70 14 C53 14 45 27 44 43 C43 52 40 57 34 55 C26 52 19 60 19 71 C19 82 20 93 17 104 C22 103 26 98 29 94 C31 99 31 107 34 111 C37 106 39 101 41 97 C42 108 42 121 43 132 C45 129 48 125 51 122 C52 134 52 146 56 156 C58 152 60 148 62 145 C64 155 64 166 67 171 C70 165 73 155 75 145 C78 148 80 152 82 155 C85 144 86 133 88 122 C91 125 93 129 95 132 C97 120 97 107 98 96 C101 100 103 105 106 109 C109 105 110 98 112 94 C116 97 120 100 123 99 C121 88 122 76 121 65 C120 53 114 45 106 47 C100 49 97 46 96 39 C94 24 85 14 70 14 Z" fill="#ffffff" stroke="#3f3f46" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" />
      <ellipse cx="62" cy="41" rx="2.7" ry="5.6" transform="rotate(-4 62 41)" fill="#27272a" />
      <ellipse cx="77" cy="40" rx="2.8" ry="5.6" transform="rotate(3 77 40)" fill="#27272a" />
      <ellipse cx="70" cy="52" rx="1.2" ry="1.8" fill="#3f3f46" />
    </svg>
    <span class="digit">{d3}</span>
  </div>
  <h1>{title}</h1>
  <p>{subtitle}</p>
  <a href="{home_url}">Go to Shipyard</a>
</body>
</html>"##,
        code = code,
        d1 = d1,
        d3 = d3,
        title = escape_html(title),
        subtitle = escape_html(subtitle),
        home_url = escape_html(&home_url),
    );

    (status, Html(html)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    #[tokio::test]
    async fn proxy_error_response_negotiates_html_and_json() {
        let mut html_headers = HeaderMap::new();
        html_headers.insert(
            header::ACCEPT,
            HeaderValue::from_static("text/html,application/xhtml+xml"),
        );
        let html_resp = proxy_error_response(
            &html_headers,
            StatusCode::NOT_FOUND,
            "Boo! App not found!",
            "No project named '<xyz>' exists on Shipyard.",
            "Project '<xyz>' not found".to_string(),
        );
        assert_eq!(html_resp.status(), StatusCode::NOT_FOUND);
        let body = to_bytes(html_resp.into_body(), 64 * 1024).await.unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("Boo! App not found!"));
        assert!(text.contains("&lt;xyz&gt;"));
        assert!(!text.contains("<xyz>"));

        let json_headers = HeaderMap::new();
        let json_resp = proxy_error_response(
            &json_headers,
            StatusCode::NOT_FOUND,
            "Boo! App not found!",
            "No project named 'xyz' exists on Shipyard.",
            "Project 'xyz' not found".to_string(),
        );
        assert_eq!(json_resp.status(), StatusCode::NOT_FOUND);
        let body = to_bytes(json_resp.into_body(), 64 * 1024).await.unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("\"error\":\"Project 'xyz' not found\""));
    }
}
