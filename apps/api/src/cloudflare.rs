use crate::adapter::ecs::is_reserved_project_slug;
use crate::aws::{default_http_client, non_empty_env, percent_encode_uri};
use crate::error::ApiError;
use crate::models::{ProjectMode, normalize_subdomain};
use reqwest::header::CONTENT_TYPE;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const DEFAULT_CLOUDFLARE_API_BASE: &str = "https://api.cloudflare.com/client/v4";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudflareKvConfig {
    pub account_id: String,
    pub api_token: String,
    pub namespace_id: String,
    pub api_base_url: String,
}

impl CloudflareKvConfig {
    pub fn from_env() -> Option<Self> {
        let account_id =
            non_empty_env("CF_ACCOUNT_ID").or_else(|| non_empty_env("R2_ACCOUNT_ID"))?;
        let api_token =
            non_empty_env("CF_KV_API_TOKEN").or_else(|| non_empty_env("CF_API_TOKEN"))?;
        let namespace_id = non_empty_env("CF_KV_NAMESPACE_ID")?;
        let api_base_url = non_empty_env("CF_API_BASE_URL")
            .unwrap_or_else(|| DEFAULT_CLOUDFLARE_API_BASE.to_string());

        Some(Self {
            account_id,
            api_token,
            namespace_id,
            api_base_url: api_base_url.trim_end_matches('/').to_string(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeRouteRecord {
    pub project_id: Uuid,
    pub mode: ProjectMode,
    pub active_deploy: Option<String>,
    pub backend_url: Option<String>,
    pub strip_api_prefix: bool,
    pub cache_enabled: bool,
}

impl EdgeRouteRecord {
    pub fn validate(&self) -> Result<(), ApiError> {
        let has_frontend = self
            .active_deploy
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let has_backend = self
            .backend_url
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());

        if let Some(deploy) = self.active_deploy.as_deref() {
            let trimmed = deploy.trim();
            if !trimmed.is_empty()
                && (trimmed.contains("://")
                    || trimmed.contains('\\')
                    || trimmed.contains('\0')
                    || trimmed.split('/').any(|seg| seg == "." || seg == ".."))
            {
                return Err(ApiError::BadRequest(format!(
                    "Invalid active_deploy '{deploy}': must be a safe relative prefix"
                )));
            }
        }

        if let Some(url) = self.backend_url.as_deref() {
            let trimmed = url.trim();
            if !trimmed.is_empty() {
                let parsed = reqwest::Url::parse(trimmed).map_err(|_| {
                    ApiError::BadRequest(format!("Invalid backend_url '{url}': malformed URL"))
                })?;
                if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                    return Err(ApiError::BadRequest(format!(
                        "Invalid backend_url '{url}': must be an http:// or https:// URL with a host"
                    )));
                }
            }
        }

        match self.mode {
            ProjectMode::Static if !has_frontend => Err(ApiError::BadRequest(
                "Static route requires active_deploy".to_string(),
            )),
            ProjectMode::Backend if !has_backend => Err(ApiError::BadRequest(
                "Backend route requires backend_url".to_string(),
            )),
            ProjectMode::Fullstack if !has_frontend && !has_backend => Err(ApiError::BadRequest(
                "Fullstack route requires active_deploy or backend_url".to_string(),
            )),
            _ => Ok(()),
        }
    }
}

pub fn route_kv_key(subdomain: &str) -> Result<String, ApiError> {
    let normalized = normalize_subdomain(Some(subdomain))?
        .ok_or_else(|| ApiError::BadRequest("Subdomain cannot be empty".to_string()))?;

    if is_reserved_project_slug(&normalized) {
        return Err(ApiError::BadRequest(format!(
            "Subdomain '{normalized}' is reserved"
        )));
    }

    Ok(format!("route:{normalized}"))
}

/// Minimal HTTP client for reading and flipping per-subdomain route pointers in Cloudflare KV.
#[derive(Clone)]
pub struct CloudflareKvClient {
    http: reqwest::Client,
    config: CloudflareKvConfig,
}

impl CloudflareKvClient {
    pub fn new(config: CloudflareKvConfig) -> Self {
        Self {
            http: default_http_client(),
            config,
        }
    }

    pub fn config(&self) -> &CloudflareKvConfig {
        &self.config
    }

    fn value_url(&self, key: &str) -> String {
        format!(
            "{}/accounts/{}/storage/kv/namespaces/{}/values/{}",
            self.config.api_base_url,
            percent_encode_uri(&self.config.account_id),
            percent_encode_uri(&self.config.namespace_id),
            percent_encode_uri(key),
        )
    }

    pub async fn put_route(
        &self,
        subdomain: &str,
        record: &EdgeRouteRecord,
    ) -> Result<(), ApiError> {
        let key = route_kv_key(subdomain)?;
        record.validate()?;
        let body = serde_json::to_vec(record).map_err(|err| {
            ApiError::Internal(format!("Failed to serialize route record: {err}"))
        })?;

        let url = self.value_url(&key);
        let resp = self
            .http
            .put(&url)
            .bearer_auth(&self.config.api_token)
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|err| ApiError::Internal(format!("Cloudflare KV PUT failed: {err}")))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(ApiError::Internal(format!(
                "Cloudflare KV PUT '{key}' returned HTTP {status}: {text}"
            )));
        }

        Ok(())
    }

    pub async fn get_route(&self, subdomain: &str) -> Result<Option<EdgeRouteRecord>, ApiError> {
        let key = route_kv_key(subdomain)?;
        let url = self.value_url(&key);
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&self.config.api_token)
            .send()
            .await
            .map_err(|err| ApiError::Internal(format!("Cloudflare KV GET failed: {err}")))?;

        let status = resp.status();
        if status.as_u16() == 404 {
            return Ok(None);
        }
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(ApiError::Internal(format!(
                "Cloudflare KV GET '{key}' returned HTTP {status}: {text}"
            )));
        }

        let record = resp.json::<EdgeRouteRecord>().await.map_err(|err| {
            ApiError::Internal(format!(
                "Failed to parse Cloudflare KV route '{key}': {err}"
            ))
        })?;
        Ok(Some(record))
    }

    pub async fn delete_route(&self, subdomain: &str) -> Result<(), ApiError> {
        let key = route_kv_key(subdomain)?;
        let url = self.value_url(&key);
        let resp = self
            .http
            .delete(&url)
            .bearer_auth(&self.config.api_token)
            .send()
            .await
            .map_err(|err| ApiError::Internal(format!("Cloudflare KV DELETE failed: {err}")))?;

        let status = resp.status();
        if !status.is_success() && status.as_u16() != 404 {
            let text = resp.text().await.unwrap_or_default();
            return Err(ApiError::Internal(format!(
                "Cloudflare KV DELETE '{key}' returned HTTP {status}: {text}"
            )));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        body::Bytes,
        extract::{Path, State},
        http::{HeaderMap, Method, StatusCode, header::AUTHORIZATION},
        response::IntoResponse,
        routing::any,
    };
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    #[test]
    fn route_kv_key_validates_and_normalizes_subdomains() {
        assert_eq!(route_kv_key("My-App").unwrap(), "route:my-app");
        assert!(route_kv_key("").is_err());
        assert!(route_kv_key("api").is_err());
        assert!(route_kv_key("bad_sub").is_err());
    }

    #[test]
    fn edge_route_record_validates_modes_and_backend_urls() {
        let project_id = Uuid::new_v4();
        let valid_static = EdgeRouteRecord {
            project_id,
            mode: ProjectMode::Static,
            active_deploy: Some(format!("{project_id}/build-1/")),
            backend_url: None,
            strip_api_prefix: false,
            cache_enabled: true,
        };
        assert!(valid_static.validate().is_ok());
        assert!(
            EdgeRouteRecord {
                active_deploy: None,
                ..valid_static.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            EdgeRouteRecord {
                active_deploy: Some("../other/build/".to_string()),
                ..valid_static.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            EdgeRouteRecord {
                active_deploy: Some("https://evil.example/prefix".to_string()),
                ..valid_static.clone()
            }
            .validate()
            .is_err()
        );

        let valid_backend = EdgeRouteRecord {
            mode: ProjectMode::Backend,
            active_deploy: None,
            backend_url: Some("https://api.example.com/apps/demo".to_string()),
            ..valid_static
        };
        assert!(valid_backend.validate().is_ok());
        assert!(
            EdgeRouteRecord {
                backend_url: Some("ftp://bad.example.com".to_string()),
                ..valid_backend.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            EdgeRouteRecord {
                backend_url: Some("https://".to_string()),
                ..valid_backend.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            EdgeRouteRecord {
                backend_url: Some("https:// bad host".to_string()),
                ..valid_backend.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            EdgeRouteRecord {
                mode: ProjectMode::Fullstack,
                backend_url: None,
                ..valid_backend
            }
            .validate()
            .is_err()
        );
    }

    #[tokio::test]
    async fn kv_client_put_get_delete_round_trip() {
        type Store = Arc<Mutex<HashMap<String, Vec<u8>>>>;
        let store: Store = Arc::new(Mutex::new(HashMap::new()));

        async fn mock_kv(
            State(store): State<Store>,
            Path((account, ns, key)): Path<(String, String, String)>,
            method: Method,
            headers: HeaderMap,
            body: Bytes,
        ) -> impl IntoResponse {
            if account != "acc-1" || ns != "ns-1" {
                return StatusCode::BAD_REQUEST.into_response();
            }
            if headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok())
                != Some("Bearer secret-token")
            {
                return StatusCode::UNAUTHORIZED.into_response();
            }
            let mut map = store.lock().unwrap();
            match method {
                Method::GET => map
                    .get(&key)
                    .cloned()
                    .map(|v| (StatusCode::OK, Bytes::from(v)).into_response())
                    .unwrap_or_else(|| StatusCode::NOT_FOUND.into_response()),
                Method::PUT => {
                    map.insert(key, body.to_vec());
                    StatusCode::OK.into_response()
                }
                Method::DELETE => match map.remove(&key) {
                    Some(_) => StatusCode::OK.into_response(),
                    None => StatusCode::NOT_FOUND.into_response(),
                },
                _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
            }
        }

        let app = Router::new()
            .route(
                "/accounts/{account}/storage/kv/namespaces/{ns}/values/{key}",
                any(mock_kv),
            )
            .with_state(store);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client = CloudflareKvClient::new(CloudflareKvConfig {
            account_id: "acc-1".to_string(),
            api_token: "secret-token".to_string(),
            namespace_id: "ns-1".to_string(),
            api_base_url: format!("http://{addr}"),
        });

        assert_eq!(client.get_route("demo").await.unwrap(), None);

        let record = EdgeRouteRecord {
            project_id: Uuid::new_v4(),
            mode: ProjectMode::Fullstack,
            active_deploy: Some("proj/build-1/".to_string()),
            backend_url: Some("https://api.example.com/apps/demo".to_string()),
            strip_api_prefix: true,
            cache_enabled: false,
        };
        client.put_route("demo", &record).await.unwrap();
        assert_eq!(client.get_route("demo").await.unwrap(), Some(record));

        client.delete_route("demo").await.unwrap();
        assert_eq!(client.get_route("demo").await.unwrap(), None);
        client.delete_route("demo").await.unwrap();

        server.abort();
    }
}
