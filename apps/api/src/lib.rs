pub mod adapter;
pub mod auth;
pub mod aws;
pub mod builder;
pub mod cloudflare;
pub mod error;
pub mod eval_runner;
pub mod github_app;
pub mod models;
pub mod orchestrator;
pub mod queue;
pub mod r2;
pub mod routes;
pub mod store;

use adapter::RuntimeAdapter;
use auth::{AuthSessionStore, OAuthConfig};
use aws::{AwsCredentials, non_empty_env};
use axum::{
    Router,
    http::{HeaderValue, Method, header},
    middleware,
    routing::{any, delete, get, post, put},
};
use cloudflare::CloudflareKvClient;
use github_app::GitHubAppClient;
use queue::JobQueue;
use routes::builds::LiveBuildLogCache;
use routes::telemetry::EdgeTelemetryBuffer;
use std::sync::Arc;
use std::time::Duration;
use store::ProjectStore;
use tower_http::cors::CorsLayer;

#[derive(Clone)]
pub struct AppState {
    pub store: Arc<dyn ProjectStore>,
    pub adapter: Arc<dyn RuntimeAdapter>,
    pub queue: Arc<dyn JobQueue>,
    pub webhook_secret: String,
    pub api_key: Option<String>,
    pub github_api_base: String,
    github_api_configured: bool,
    pub github_app: Option<Arc<GitHubAppClient>>,
    pub oauth: OAuthConfig,
    pub auth_sessions: Arc<AuthSessionStore>,
    pub ecs_log_group_name: String,
    pub cloudwatch_logs_endpoint: Option<String>,
    pub aws_credentials: Option<AwsCredentials>,
    pub live_build_logs: Arc<LiveBuildLogCache>,
    pub cf_kv: Option<CloudflareKvClient>,
    pub edge_internal_secret: Option<String>,
    pub default_monthly_fargate_seconds_limit: Option<i64>,
    pub edge_telemetry_buffer: Option<Arc<EdgeTelemetryBuffer>>,
}

impl AppState {
    pub fn new(
        store: Arc<dyn ProjectStore>,
        adapter: Arc<dyn RuntimeAdapter>,
        queue: Arc<dyn JobQueue>,
        webhook_secret: String,
    ) -> Self {
        Self {
            store,
            adapter,
            queue,
            webhook_secret,
            api_key: None,
            github_api_base: "https://api.github.com".to_string(),
            github_api_configured: false,
            github_app: None,
            oauth: OAuthConfig::default(),
            auth_sessions: Arc::new(AuthSessionStore::new()),
            ecs_log_group_name: non_empty_env("ECS_LOG_GROUP_NAME")
                .unwrap_or_else(|| "/ecs/shipyard-apps".to_string()),
            cloudwatch_logs_endpoint: None,
            aws_credentials: None,
            live_build_logs: Arc::new(LiveBuildLogCache::new()),
            cf_kv: None,
            edge_internal_secret: None,
            default_monthly_fargate_seconds_limit: Some(
                models::DEFAULT_MONTHLY_FARGATE_SECONDS_LIMIT,
            ),
            edge_telemetry_buffer: None,
        }
    }

    pub fn with_edge_telemetry_flush_interval(mut self, flush_interval: Duration) -> Self {
        self.edge_telemetry_buffer = if flush_interval.is_zero() {
            None
        } else {
            Some(Arc::new(EdgeTelemetryBuffer::new(flush_interval)))
        };
        self
    }

    pub fn with_edge_internal_secret(mut self, secret: Option<String>) -> Self {
        self.edge_internal_secret = secret
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self
    }

    pub fn with_default_monthly_fargate_seconds_limit(mut self, limit: Option<i64>) -> Self {
        self.default_monthly_fargate_seconds_limit = limit.filter(|&v| v > 0);
        self
    }

    pub fn with_cf_kv(mut self, cf_kv: Option<CloudflareKvClient>) -> Self {
        self.cf_kv = cf_kv;
        self
    }

    pub fn with_cloudwatch_logs(
        mut self,
        log_group_name: impl Into<String>,
        endpoint: Option<String>,
        credentials: Option<AwsCredentials>,
    ) -> Self {
        let group = log_group_name.into().trim().to_string();
        if !group.is_empty() {
            self.ecs_log_group_name = group;
        }
        self.cloudwatch_logs_endpoint = endpoint
            .map(|e| e.trim().to_string())
            .filter(|e| !e.is_empty());
        self.aws_credentials = credentials;
        self
    }

    pub fn with_api_key(mut self, api_key: Option<String>) -> Self {
        self.api_key = api_key
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty());
        self
    }

    pub fn with_oauth_config(mut self, oauth: OAuthConfig) -> Self {
        self.oauth = oauth;
        self
    }

    pub fn with_github_config(mut self, api_base: impl Into<String>) -> Self {
        let base = api_base.into().trim().trim_end_matches('/').to_string();
        if !base.is_empty() {
            self.github_api_base = base;
            self.github_api_configured = true;
        }
        self
    }

    pub fn eval_github_api_base(&self) -> Option<&str> {
        self.github_api_configured
            .then_some(self.github_api_base.as_str())
    }

    pub fn with_github_app(mut self, github_app: Option<Arc<GitHubAppClient>>) -> Self {
        self.github_app = github_app;
        self
    }

    pub fn with_queue(mut self, queue: Arc<dyn JobQueue>) -> Self {
        self.queue = queue;
        self
    }

    pub fn with_adapter(mut self, adapter: Arc<dyn RuntimeAdapter>) -> Self {
        self.adapter = adapter;
        self
    }

    pub fn in_memory() -> Self {
        let secret = std::env::var("GITHUB_WEBHOOK_SECRET")
            .unwrap_or_else(|_| "shipyard-test-secret".to_string());
        Self::new(
            Arc::new(store::MemoryProjectStore::new()),
            Arc::new(adapter::MockRuntimeAdapter::new()),
            Arc::new(queue::MemoryJobQueue::new()),
            secret,
        )
    }

    pub fn with_store(store: Arc<dyn ProjectStore>) -> Self {
        let secret = std::env::var("GITHUB_WEBHOOK_SECRET")
            .unwrap_or_else(|_| "shipyard-test-secret".to_string());
        Self::new(
            store,
            Arc::new(adapter::MockRuntimeAdapter::new()),
            Arc::new(queue::MemoryJobQueue::new()),
            secret,
        )
    }

    pub fn in_memory_with_secret(webhook_secret: String) -> Self {
        Self::new(
            Arc::new(store::MemoryProjectStore::new()),
            Arc::new(adapter::MockRuntimeAdapter::new()),
            Arc::new(queue::MemoryJobQueue::new()),
            webhook_secret,
        )
    }

    pub fn in_memory_with_adapter(adapter: Arc<dyn RuntimeAdapter>) -> Self {
        let secret = std::env::var("GITHUB_WEBHOOK_SECRET")
            .unwrap_or_else(|_| "shipyard-test-secret".to_string());
        Self::new(
            Arc::new(store::MemoryProjectStore::new()),
            adapter,
            Arc::new(queue::MemoryJobQueue::new()),
            secret,
        )
    }

    pub fn in_memory_with_queue(queue: Arc<dyn JobQueue>) -> Self {
        let secret = std::env::var("GITHUB_WEBHOOK_SECRET")
            .unwrap_or_else(|_| "shipyard-test-secret".to_string());
        Self::new(
            Arc::new(store::MemoryProjectStore::new()),
            Arc::new(adapter::MockRuntimeAdapter::new()),
            queue,
            secret,
        )
    }

    pub fn in_memory_with_api_key(api_key: String) -> Self {
        Self::in_memory().with_api_key(Some(api_key))
    }
}

pub fn create_app(state: AppState) -> Router {
    let protected = Router::new()
        .route(
            "/github/installation",
            get(routes::projects::get_github_installation),
        )
        .route(
            "/projects",
            post(routes::projects::create_project).get(routes::projects::list_projects),
        )
        .route(
            "/projects/inspect",
            post(routes::projects::inspect_project_repo),
        )
        .route(
            "/projects/{id}",
            get(routes::projects::get_project)
                .patch(routes::projects::update_project)
                .delete(routes::projects::delete_project),
        )
        .route(
            "/projects/{id}/env",
            put(routes::env_vars::upsert_project_env_vars)
                .get(routes::env_vars::list_project_env_vars),
        )
        .route(
            "/projects/{id}/env/{key}",
            delete(routes::env_vars::delete_project_env_var),
        )
        .route(
            "/projects/{id}/deployments",
            get(routes::deployments::list_project_deployments),
        )
        .route(
            "/projects/{id}/builds",
            get(routes::builds::list_project_builds).post(routes::builds::trigger_project_build),
        )
        .route("/projects/{id}/logs", get(routes::logs::get_project_logs))
        .route(
            "/projects/{id}/telemetry",
            get(routes::telemetry::get_project_telemetry),
        )
        .route("/usage", get(routes::telemetry::get_usage))
        .route("/deployments", post(routes::deployments::create_deployment))
        .route(
            "/deployments/{id}",
            get(routes::deployments::get_deployment),
        )
        .route(
            "/deployments/{id}/rollback",
            post(routes::deployments::rollback_deployment),
        )
        .route("/builds/{id}", get(routes::builds::get_build))
        .route("/builds/{id}/logs", get(routes::builds::get_build_logs))
        .route(
            "/admin/access-requests",
            get(routes::access_requests::list_access_requests),
        )
        .route(
            "/admin/access-requests/{github_id}/approve",
            post(routes::access_requests::approve_access_request),
        )
        .route(
            "/admin/access-requests/{github_id}/reject",
            post(routes::access_requests::reject_access_request),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_api_key,
        ));

    let cors = {
        let mut layer = CorsLayer::new()
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::PATCH,
                Method::DELETE,
                Method::OPTIONS,
            ])
            .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE, header::ACCEPT])
            .allow_credentials(true);

        if let Ok(origin) = HeaderValue::from_str(&state.oauth.frontend_base_url) {
            layer = layer.allow_origin(origin);
        }
        layer
    };

    Router::new()
        .route("/health", get(routes::health::health))
        .route("/oauth/github", get(routes::auth::github_oauth_redirect))
        .route(
            "/oauth/github/callback",
            get(routes::auth::github_oauth_callback),
        )
        .route("/auth/me", get(routes::auth::me))
        .route("/auth/exchange", post(routes::auth::exchange_oauth_code))
        .route("/auth/logout", post(routes::auth::logout))
        .route(
            "/access-requests",
            post(routes::access_requests::submit_access_request),
        )
        .route(
            "/webhooks/github",
            post(routes::webhooks::handle_github_webhook),
        )
        .route(
            "/internal/edge/telemetry",
            post(routes::telemetry::ingest_edge_telemetry),
        )
        .route(
            "/internal/edge/wake/{project_id}",
            post(routes::telemetry::wake_project_from_edge),
        )
        .route("/apps/{project_ref}", any(routes::proxy::proxy_app_root))
        .route("/apps/{project_ref}/", any(routes::proxy::proxy_app_root))
        .route(
            "/apps/{project_ref}/{*rest}",
            any(routes::proxy::proxy_app_path),
        )
        .merge(protected)
        .layer(cors)
        .with_state(state)
}
