use crate::AppState;
use crate::adapter::RuntimeAdapter;
use crate::error::ApiError;
use crate::models::Project;
use crate::routes::telemetry::check_project_compute_cap;
use axum::{
    Json,
    body::Body,
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use hyper_util::rt::TokioIo;
use serde_json::json;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use uuid::Uuid;

// shortcut: 10 MiB buffered cap for standard HTTP requests; upgraded WebSockets stream bidirectionally
const MAX_PROXY_RESPONSE_BYTES: usize = 10 * 1024 * 1024;

struct ActiveConnectionGuard {
    adapter: Arc<dyn RuntimeAdapter>,
    project_id: Uuid,
    environment: &'static str,
}

impl Drop for ActiveConnectionGuard {
    fn drop(&mut self) {
        let adapter = self.adapter.clone();
        let project_id = self.project_id;
        let environment = self.environment;
        tokio::spawn(async move {
            adapter.on_connection_close(project_id, environment).await;
        });
    }
}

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

fn proxy_ws_http_client() -> &'static reqwest::Client {
    static WS_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    WS_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .http1_only()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .expect("failed to build WebSocket proxy HTTP/1.1 client")
    })
}

pub fn is_websocket_upgrade(method: &Method, headers: &HeaderMap) -> bool {
    if *method != Method::GET {
        return false;
    }
    let has_upgrade = headers
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("websocket"));
    let has_conn_upgrade = headers
        .get(header::CONNECTION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .any(|tok| tok.trim().eq_ignore_ascii_case("upgrade"))
        });
    has_upgrade && has_conn_upgrade
}

pub async fn proxy_app_root(
    State(state): State<AppState>,
    Path(project_ref): Path<String>,
    req: Request,
) -> Result<Response, ApiError> {
    forward_to_app(state, project_ref, "", req).await
}

pub async fn proxy_app_path(
    State(state): State<AppState>,
    Path((project_ref, rest)): Path<(String, String)>,
    req: Request,
) -> Result<Response, ApiError> {
    forward_to_app(state, project_ref, &rest, req).await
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
    req: Request,
) -> Result<Response, ApiError> {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let headers = req.headers().clone();
    let is_ws = is_websocket_upgrade(&method, &headers);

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
    let no_wake_requested = !is_ws
        && headers
            .get("x-shipyard-no-wake")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim() == "1");
    let probe_path = sub_path.trim_end_matches('/');
    let is_probe = !is_ws
        && (method == Method::HEAD
            || probe_path.eq_ignore_ascii_case("health")
            || probe_path.eq_ignore_ascii_case("api/health")
            || probe_path.eq_ignore_ascii_case("healthz"));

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

    if is_ws {
        return forward_websocket_upgrade(state, project.id, req, &headers, &target_url).await;
    }

    let (_parts, req_body) = req.into_parts();
    let body = axum::body::to_bytes(req_body, MAX_PROXY_RESPONSE_BYTES)
        .await
        .map_err(|_| {
            ApiError::BadRequest("Request body exceeded maximum allowed size".to_string())
        })?;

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

async fn forward_websocket_upgrade(
    state: AppState,
    project_id: Uuid,
    req: Request,
    headers: &HeaderMap,
    target_url: &str,
) -> Result<Response, ApiError> {
    let client_on_upgrade = hyper::upgrade::on(req);

    let mut builder = proxy_ws_http_client().get(target_url);
    for (name, value) in headers {
        let lower = name.as_str();
        if !is_ws_stripped_header(lower) && !lower.eq_ignore_ascii_case("x-shipyard-no-wake") {
            builder = builder.header(lower, value.as_bytes());
        }
    }
    builder = builder
        .header("connection", "Upgrade")
        .header("upgrade", "websocket");

    let mut upstream_resp = match builder.send().await {
        Ok(resp) => resp,
        Err(err) => {
            eprintln!("Upstream WebSocket handshake failed: {err}");
            return Ok(proxy_error_response(
                headers,
                StatusCode::BAD_GATEWAY,
                "Sparks in the hull!",
                "The app container failed to accept the WebSocket connection.",
                "Upstream WebSocket handshake failed".to_string(),
            ));
        }
    };

    if upstream_resp.status().as_u16() != StatusCode::SWITCHING_PROTOCOLS.as_u16() {
        let status = StatusCode::from_u16(upstream_resp.status().as_u16())
            .unwrap_or(StatusCode::BAD_GATEWAY);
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
        while let Ok(Some(chunk)) = upstream_resp.chunk().await {
            if resp_bytes.len().saturating_add(chunk.len()) > MAX_PROXY_RESPONSE_BYTES {
                break;
            }
            resp_bytes.extend_from_slice(&chunk);
        }
        return Ok((status, resp_headers, resp_bytes).into_response());
    }

    let mut resp_headers = HeaderMap::new();
    for (name, value) in upstream_resp.headers() {
        if !is_ws_stripped_header(name.as_str())
            && let (Ok(h_name), Ok(h_val)) = (
                HeaderName::from_bytes(name.as_str().as_bytes()),
                HeaderValue::from_bytes(value.as_bytes()),
            )
        {
            resp_headers.append(h_name, h_val);
        }
    }

    state
        .adapter
        .on_connection_open(project_id, "production")
        .await;
    let adapter = state.adapter.clone();

    tokio::spawn(async move {
        let _guard = ActiveConnectionGuard {
            adapter,
            project_id,
            environment: "production",
        };
        match tokio::try_join!(
            async { client_on_upgrade.await.map_err(|e| e.to_string()) },
            async { upstream_resp.upgrade().await.map_err(|e| e.to_string()) },
        ) {
            Ok((client_upgraded, mut upstream_io)) => {
                let mut client_io = TokioIo::new(client_upgraded);
                let _ = tokio::io::copy_bidirectional(&mut client_io, &mut upstream_io).await;
            }
            Err(err) => {
                eprintln!("WebSocket upgrade stream failed for project '{project_id}': {err}");
            }
        }
    });

    Ok((StatusCode::SWITCHING_PROTOCOLS, resp_headers, Body::empty()).into_response())
}

fn is_ws_stripped_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "host"
            | "content-length"
    )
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

    #[tokio::test]
    async fn tunnels_bidirectional_websocket_upgrade_through_app_proxy() {
        use crate::adapter::RuntimeAdapter;
        use crate::create_app;
        use crate::models::{Deployment, Project, ProjectMode};
        use crate::store::{BoxFuture, MemoryProjectStore, ProjectStore};
        use chrono::Utc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        struct WsMockAdapter {
            upstream: String,
            open_calls: AtomicUsize,
            close_calls: AtomicUsize,
        }

        impl RuntimeAdapter for WsMockAdapter {
            fn deploy(&self, _d: &Deployment) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
                Box::pin(async { Ok(None) })
            }
            fn check_health(&self, _d: &Deployment) -> BoxFuture<'_, Result<bool, ApiError>> {
                Box::pin(async { Ok(true) })
            }
            fn is_awake(&self, _pid: Uuid, _env: &str) -> BoxFuture<'_, bool> {
                Box::pin(async { true })
            }
            fn resolve_upstream(
                &self,
                _pid: Uuid,
                _env: &str,
            ) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
                let u = self.upstream.clone();
                Box::pin(async move { Ok(Some(u)) })
            }
            fn on_connection_open(&self, _pid: Uuid, _env: &str) -> BoxFuture<'_, ()> {
                self.open_calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async {})
            }
            fn on_connection_close(&self, _pid: Uuid, _env: &str) -> BoxFuture<'_, ()> {
                self.close_calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async {})
            }
        }

        // 1. Spawn a minimal upstream server that upgrades /socket.io/ and echoes bytes back
        let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = upstream_listener.local_addr().unwrap();
        let upstream_app = axum::Router::new().route(
            "/socket.io/",
            axum::routing::get(|req: Request| async move {
                assert_eq!(
                    req.headers().get("upgrade").and_then(|v| v.to_str().ok()),
                    Some("websocket")
                );
                let on_upgrade = hyper::upgrade::on(req);
                tokio::spawn(async move {
                    if let Ok(upgraded) = on_upgrade.await {
                        let mut io = TokioIo::new(upgraded);
                        let mut buf = [0u8; 64];
                        if let Ok(n) = io.read(&mut buf).await
                            && n > 0
                        {
                            let _ = io.write_all(b"pong:").await;
                            let _ = io.write_all(&buf[..n]).await;
                            let _ = io.shutdown().await;
                        }
                    }
                });
                Response::builder()
                    .status(StatusCode::SWITCHING_PROTOCOLS)
                    .header("upgrade", "websocket")
                    .header("connection", "Upgrade")
                    .header("sec-websocket-accept", "test-accept-key")
                    .body(Body::empty())
                    .unwrap()
            }),
        );
        tokio::spawn(async move {
            axum::serve(upstream_listener, upstream_app).await.unwrap();
        });

        // 2. Spawn Shipyard control-plane app with WsMockAdapter pointing to upstream
        let store = Arc::new(MemoryProjectStore::new());
        let project_id = Uuid::new_v4();
        let now = Utc::now();
        store
            .create_project(Project {
                id: project_id,
                name: "online-buzzer".to_string(),
                repo_url: "https://github.com/acme/online-buzzer".to_string(),
                default_branch: "main".to_string(),
                root_dir: None,
                project_mode: ProjectMode::Fullstack,
                frontend_repo_url: None,
                frontend_root_dir: Some("frontend".to_string()),
                frontend_build_output: None,
                backend_root_dir: Some("backend".to_string()),
                strip_api_prefix: true,
                edge_cache_enabled: true,
                eval_gate_enabled: false,
                subdomain: None,
                owner_github_id: None,
                owner_username: None,
                github_installation_id: None,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();

        let adapter = Arc::new(WsMockAdapter {
            upstream: format!("http://{upstream_addr}"),
            open_calls: AtomicUsize::new(0),
            close_calls: AtomicUsize::new(0),
        });
        let state = AppState::with_store(store).with_adapter(adapter.clone());
        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = proxy_listener.local_addr().unwrap();
        let app = create_app(state);
        tokio::spawn(async move {
            axum::serve(proxy_listener, app).await.unwrap();
        });

        // 3. Connect client via HTTP/1.1 Upgrade and exchange bidirectional bytes
        let client = reqwest::Client::builder()
            .no_proxy()
            .http1_only()
            .build()
            .unwrap();
        let resp = client
            .get(format!(
                "http://{proxy_addr}/apps/online-buzzer/socket.io/?EIO=4&transport=websocket"
            ))
            .header("connection", "Upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
            .header("sec-websocket-version", "13")
            .send()
            .await
            .unwrap();

        assert_eq!(resp.status().as_u16(), 101);
        assert_eq!(
            resp.headers()
                .get("sec-websocket-accept")
                .and_then(|v| v.to_str().ok()),
            Some("test-accept-key")
        );
        assert_eq!(adapter.open_calls.load(Ordering::SeqCst), 1);

        let mut ws_stream = resp.upgrade().await.unwrap();
        ws_stream.write_all(b"buzz!").await.unwrap();
        let mut reply = Vec::new();
        ws_stream.read_to_end(&mut reply).await.unwrap();
        assert_eq!(reply, b"pong:buzz!");
        drop(ws_stream);

        // Give drop guard task a brief tick to record close
        for _ in 0..20 {
            if adapter.close_calls.load(Ordering::SeqCst) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(adapter.close_calls.load(Ordering::SeqCst), 1);
    }
}
