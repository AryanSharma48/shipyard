use crate::error::ApiError;
use crate::models::{EvalStatus, normalize_root_dir};
use reqwest::header::{ACCEPT, HeaderName, HeaderValue, USER_AGENT};
use reqwest::{Client, Method, StatusCode};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub const EVAL_CONFIG_FILENAME: &str = "shipyard.eval.json";
pub const DEFAULT_MIN_PASS_RATE: f64 = 1.0;
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;
pub const MAX_TIMEOUT_MS: u64 = 30_000;
pub const MAX_EVAL_CASES: usize = 50;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_EVAL_CONFIG_BYTES: usize = 512 * 1024;
const PASS_RATE_EPSILON: f64 = 1e-9;

fn default_min_pass_rate() -> f64 {
    DEFAULT_MIN_PASS_RATE
}

fn default_timeout_ms() -> u64 {
    DEFAULT_TIMEOUT_MS
}

fn default_method() -> String {
    "GET".to_string()
}

fn default_expect_status() -> u16 {
    200
}

fn deserialize_string_list<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }

    let value = Option::<OneOrMany>::deserialize(deserializer)?;
    Ok(match value {
        None => Vec::new(),
        Some(OneOrMany::One(single)) => vec![single],
        Some(OneOrMany::Many(items)) => items,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EvalConfig {
    #[serde(default = "default_min_pass_rate")]
    pub min_pass_rate: f64,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    pub cases: Vec<EvalCase>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EvalCase {
    pub name: String,
    #[serde(default = "default_method")]
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Option<serde_json::Value>,
    #[serde(default = "default_expect_status")]
    pub expect_status: u16,
    #[serde(default)]
    pub max_latency_ms: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_string_list")]
    pub expect_contains: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_string_list")]
    pub expect_not_contains: Vec<String>,
    #[serde(default)]
    pub expect_json_path: BTreeMap<String, serde_json::Value>,
}

impl EvalConfig {
    pub fn parse(raw: &str) -> Result<Self, ApiError> {
        let config: EvalConfig = serde_json::from_str(raw).map_err(|err| {
            ApiError::BadRequest(format!("Invalid {EVAL_CONFIG_FILENAME}: {err}"))
        })?;
        config.validate()
    }

    pub fn validate(mut self) -> Result<Self, ApiError> {
        if !self.min_pass_rate.is_finite() || !(0.0..=1.0).contains(&self.min_pass_rate) {
            return Err(ApiError::BadRequest(format!(
                "{EVAL_CONFIG_FILENAME}: min_pass_rate must be between 0 and 1"
            )));
        }
        if self.timeout_ms == 0 {
            return Err(ApiError::BadRequest(format!(
                "{EVAL_CONFIG_FILENAME}: timeout_ms must be greater than 0"
            )));
        }
        self.timeout_ms = self.timeout_ms.min(MAX_TIMEOUT_MS);
        if self.cases.is_empty() || self.cases.len() > MAX_EVAL_CASES {
            return Err(ApiError::BadRequest(format!(
                "{EVAL_CONFIG_FILENAME}: cases must contain between 1 and {MAX_EVAL_CASES} entries"
            )));
        }
        for (index, case) in self.cases.iter().enumerate() {
            case.validate(index)?;
        }
        Ok(self)
    }
}

impl EvalCase {
    fn validate(&self, index: usize) -> Result<(), ApiError> {
        let label = if self.name.trim().is_empty() {
            format!("case #{}", index + 1)
        } else {
            format!("case '{}'", self.name.trim())
        };
        if self.name.trim().is_empty() {
            return Err(ApiError::BadRequest(format!(
                "{EVAL_CONFIG_FILENAME}: {label} must have a non-empty name"
            )));
        }

        let method = self.method.trim().to_ascii_uppercase();
        if method.is_empty() || Method::from_bytes(method.as_bytes()).is_err() {
            return Err(ApiError::BadRequest(format!(
                "{EVAL_CONFIG_FILENAME}: {label} has an invalid HTTP method"
            )));
        }

        let path = self.path.trim();
        if !path.starts_with('/')
            || path.starts_with("//")
            || path.contains("://")
            || path.contains('\\')
            || path.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(ApiError::BadRequest(format!(
                "{EVAL_CONFIG_FILENAME}: {label} path must be a relative path starting with '/' and must not include a scheme or host"
            )));
        }

        if !(100..=599).contains(&self.expect_status) {
            return Err(ApiError::BadRequest(format!(
                "{EVAL_CONFIG_FILENAME}: {label} expect_status must be a valid HTTP status code"
            )));
        }

        for (name, value) in &self.headers {
            let lower = name.trim().to_ascii_lowercase();
            if lower == "host" || lower == "content-length" {
                return Err(ApiError::BadRequest(format!(
                    "{EVAL_CONFIG_FILENAME}: {label} may not override the '{name}' header"
                )));
            }
            HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
                ApiError::BadRequest(format!(
                    "{EVAL_CONFIG_FILENAME}: {label} has an invalid header name '{name}'"
                ))
            })?;
            HeaderValue::from_str(value).map_err(|_| {
                ApiError::BadRequest(format!(
                    "{EVAL_CONFIG_FILENAME}: {label} has an invalid value for header '{name}'"
                ))
            })?;
        }

        for json_path in self.expect_json_path.keys() {
            if json_path.is_empty() || json_path.split('.').any(|segment| segment.is_empty()) {
                return Err(ApiError::BadRequest(format!(
                    "{EVAL_CONFIG_FILENAME}: {label} has an invalid expect_json_path '{json_path}'"
                )));
            }
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EvalCaseResult {
    pub name: String,
    pub passed: bool,
    pub status_code: Option<u16>,
    pub latency_ms: u64,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EvalSummary {
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub pass_rate: f64,
    pub min_pass_rate: f64,
    pub cases: Vec<EvalCaseResult>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EvalOutcome {
    pub status: EvalStatus,
    pub pass_rate: f64,
    pub summary: EvalSummary,
}

pub fn gate_failure_reason(summary: &EvalSummary) -> String {
    format!(
        "Eval gate failed: {}/{} cases passed ({:.1}% < {:.1}%)",
        summary.passed,
        summary.total,
        summary.pass_rate * 100.0,
        summary.min_pass_rate * 100.0
    )
}

pub fn lookup_json_path<'a>(
    root: &'a serde_json::Value,
    path: &str,
) -> Option<&'a serde_json::Value> {
    let mut current = root;
    for segment in path.split('.') {
        current = match current {
            serde_json::Value::Object(map) => map.get(segment)?,
            serde_json::Value::Array(items) => {
                let index: usize = segment.parse().ok()?;
                items.get(index)?
            }
            _ => return None,
        };
    }
    Some(current)
}

pub async fn fetch_repo_eval_config(
    http: &Client,
    github_api_base: &str,
    access_token: Option<&str>,
    owner: &str,
    repo: &str,
    commit_sha: &str,
    root_dir: Option<&str>,
) -> Result<Option<EvalConfig>, ApiError> {
    let base = github_api_base.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(ApiError::Internal(
            "GitHub API base URL is not configured".to_string(),
        ));
    }

    let normalized_root = normalize_root_dir(root_dir)?;
    let mut candidates = Vec::new();
    if let Some(sub) = normalized_root.as_deref() {
        candidates.push(format!("{sub}/{EVAL_CONFIG_FILENAME}"));
    }
    if !candidates.iter().any(|path| path == EVAL_CONFIG_FILENAME) {
        candidates.push(EVAL_CONFIG_FILENAME.to_string());
    }

    for candidate in candidates {
        let url = format!("{base}/repos/{owner}/{repo}/contents/{candidate}?ref={commit_sha}");
        let mut request = http
            .get(&url)
            .header(USER_AGENT, "shipyard-cloud")
            .header(ACCEPT, "application/vnd.github.raw+json");
        if let Some(token) = access_token {
            request = request.bearer_auth(token);
        }

        let response = request.send().await.map_err(|err| {
            ApiError::Internal(format!("GitHub API request for {candidate} failed: {err}"))
        })?;
        let status = response.status();
        if status == StatusCode::NOT_FOUND {
            continue;
        }
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            let snippet: String = body.chars().take(300).collect();
            return Err(ApiError::Internal(format!(
                "GitHub API returned HTTP {status} while fetching {candidate}: {snippet}"
            )));
        }

        let bytes = response.bytes().await.map_err(|err| {
            ApiError::Internal(format!(
                "Failed to read GitHub contents response for {candidate}: {err}"
            ))
        })?;
        if bytes.len() > MAX_EVAL_CONFIG_BYTES {
            return Err(ApiError::BadRequest(format!(
                "{candidate} exceeds the maximum supported size of {MAX_EVAL_CONFIG_BYTES} bytes"
            )));
        }
        let raw = String::from_utf8_lossy(&bytes);
        let config = EvalConfig::parse(&raw)?;
        return Ok(Some(config));
    }

    Ok(None)
}

pub async fn run_evals(config: &EvalConfig, base_url: &str, http: &Client) -> EvalOutcome {
    let base = base_url.trim().trim_end_matches('/');
    let mut results = Vec::with_capacity(config.cases.len());
    for case in &config.cases {
        results.push(run_case(case, base, config.timeout_ms, http).await);
    }

    let total = results.len();
    let passed = results.iter().filter(|result| result.passed).count();
    let failed = total.saturating_sub(passed);
    let pass_rate = if total == 0 {
        0.0
    } else {
        passed as f64 / total as f64
    };
    let status = if pass_rate + PASS_RATE_EPSILON >= config.min_pass_rate {
        EvalStatus::Passed
    } else {
        EvalStatus::Failed
    };

    EvalOutcome {
        status,
        pass_rate,
        summary: EvalSummary {
            total,
            passed,
            failed,
            pass_rate,
            min_pass_rate: config.min_pass_rate,
            cases: results,
        },
    }
}

async fn run_case(
    case: &EvalCase,
    base_url: &str,
    timeout_ms: u64,
    http: &Client,
) -> EvalCaseResult {
    let mut reasons: Vec<String> = Vec::new();
    let url = format!("{base_url}{}", case.path.trim());
    let method = Method::from_bytes(case.method.trim().to_ascii_uppercase().as_bytes())
        .unwrap_or(Method::GET);

    let mut request = http
        .request(method, &url)
        .timeout(Duration::from_millis(timeout_ms));
    for (name, value) in &case.headers {
        request = request.header(name, value);
    }
    if let Some(body) = &case.body {
        request = match body {
            serde_json::Value::String(text) => request.body(text.clone()),
            other => request.json(other),
        };
    }

    let started = Instant::now();
    let mut response = match request.send().await {
        Ok(response) => response,
        Err(err) => {
            return EvalCaseResult {
                name: case.name.clone(),
                passed: false,
                status_code: None,
                latency_ms: started.elapsed().as_millis() as u64,
                reasons: vec![format!("request failed: {err}")],
            };
        }
    };
    let latency_ms = started.elapsed().as_millis() as u64;
    let status = response.status();
    let status_code = Some(status.as_u16());

    if status.as_u16() != case.expect_status {
        reasons.push(format!(
            "expected status {}, got {}",
            case.expect_status,
            status.as_u16()
        ));
    }
    if let Some(max_latency) = case.max_latency_ms
        && latency_ms > max_latency
    {
        reasons.push(format!(
            "latency {latency_ms}ms exceeded max_latency_ms {max_latency}"
        ));
    }

    let mut buffer: Vec<u8> = Vec::new();
    loop {
        if buffer.len() >= MAX_RESPONSE_BYTES {
            break;
        }
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let remaining = MAX_RESPONSE_BYTES.saturating_sub(buffer.len());
                buffer.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
            }
            Ok(None) => break,
            Err(err) => {
                reasons.push(format!("failed to read response body: {err}"));
                break;
            }
        }
    }

    let body_text = String::from_utf8_lossy(&buffer);
    for needle in &case.expect_contains {
        if !body_text.contains(needle) {
            reasons.push(format!("response body did not contain '{needle}'"));
        }
    }
    for needle in &case.expect_not_contains {
        if body_text.contains(needle) {
            reasons.push(format!("response body contained forbidden text '{needle}'"));
        }
    }

    if !case.expect_json_path.is_empty() {
        match serde_json::from_str::<serde_json::Value>(&body_text) {
            Ok(json) => {
                for (path, expected) in &case.expect_json_path {
                    match lookup_json_path(&json, path) {
                        Some(actual) if actual == expected => {}
                        Some(actual) => reasons.push(format!(
                            "JSON path '{path}' expected {expected}, got {actual}"
                        )),
                        None => reasons.push(format!("JSON path '{path}' not found")),
                    }
                }
            }
            Err(_) => reasons.push("response body is not valid JSON".to_string()),
        }
    }

    EvalCaseResult {
        name: case.name.clone(),
        passed: reasons.is_empty(),
        status_code,
        latency_ms,
        reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::http::{HeaderMap, StatusCode as AxumStatusCode, Uri};
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    async fn spawn_server(app: Router) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    fn candidate_router() -> Router {
        async fn status() -> axum::Json<serde_json::Value> {
            axum::Json(serde_json::json!({
                "status": "ok",
                "services": [{"healthy": true}],
                "items": [{"id": "first"}, {"id": "second"}]
            }))
        }
        async fn created() -> (AxumStatusCode, axum::Json<serde_json::Value>) {
            (
                AxumStatusCode::CREATED,
                axum::Json(serde_json::json!({"created": true})),
            )
        }
        async fn slow() -> &'static str {
            tokio::time::sleep(Duration::from_millis(60)).await;
            "ok"
        }
        async fn fail() -> (AxumStatusCode, &'static str) {
            (AxumStatusCode::INTERNAL_SERVER_ERROR, "error happened")
        }
        async fn echo(
            axum::Json(value): axum::Json<serde_json::Value>,
        ) -> axum::Json<serde_json::Value> {
            axum::Json(value)
        }

        Router::new()
            .route("/api/status", get(status))
            .route("/api/created", get(created))
            .route("/api/slow", get(slow))
            .route("/api/fail", get(fail))
            .route("/api/echo", post(echo))
    }

    #[test]
    fn parses_defaults_and_accepts_string_or_array_assertions() {
        let config = EvalConfig::parse(
            r#"{
                "cases": [
                    {
                        "name": "Simple",
                        "path": "/",
                        "expect_contains": "ok",
                        "expect_not_contains": ["error"]
                    }
                ]
            }"#,
        )
        .unwrap();

        assert_eq!(config.min_pass_rate, DEFAULT_MIN_PASS_RATE);
        assert_eq!(config.timeout_ms, DEFAULT_TIMEOUT_MS);
        assert_eq!(config.cases[0].method, "GET");
        assert_eq!(config.cases[0].expect_status, 200);
        assert_eq!(config.cases[0].expect_contains, vec!["ok".to_string()]);
        assert_eq!(
            config.cases[0].expect_not_contains,
            vec!["error".to_string()]
        );
    }

    #[test]
    fn validates_config_bounds_and_paths() {
        assert!(EvalConfig::parse(r#"{"cases": []}"#).is_err());
        assert!(
            EvalConfig::parse(r#"{"min_pass_rate": 1.5, "cases": [{"name": "a", "path": "/"}]}"#)
                .is_err()
        );
        assert!(
            EvalConfig::parse(r#"{"min_pass_rate": -0.1, "cases": [{"name": "a", "path": "/"}]}"#)
                .is_err()
        );
        assert!(
            EvalConfig::parse(r#"{"timeout_ms": 0, "cases": [{"name": "a", "path": "/"}]}"#)
                .is_err()
        );
        assert!(
            EvalConfig::parse(r#"{"cases": [{"name": "a", "path": "no-leading-slash"}]}"#).is_err()
        );
        assert!(
            EvalConfig::parse(r#"{"cases": [{"name": "a", "path": "https://evil.example/x"}]}"#)
                .is_err()
        );
        assert!(
            EvalConfig::parse(r#"{"cases": [{"name": "a", "path": "//evil.example/x"}]}"#).is_err()
        );
        assert!(EvalConfig::parse(r#"{"cases": [{"name": " ", "path": "/"}]}"#).is_err());
        assert!(
            EvalConfig::parse(
                r#"{"cases": [{"name": "a", "path": "/", "expect_json_path": {"a..b": 1}}]}"#
            )
            .is_err()
        );

        let too_many = serde_json::json!({
            "cases": (0..=MAX_EVAL_CASES).map(|i| serde_json::json!({"name": format!("c{i}"), "path": "/"})).collect::<Vec<_>>()
        });
        assert!(EvalConfig::parse(&too_many.to_string()).is_err());

        let capped =
            EvalConfig::parse(r#"{"timeout_ms": 999999, "cases": [{"name": "a", "path": "/"}]}"#)
                .unwrap();
        assert_eq!(capped.timeout_ms, MAX_TIMEOUT_MS);
    }

    #[tokio::test]
    async fn runs_http_assertions_and_marks_passed() {
        let base = spawn_server(candidate_router()).await;
        let http = crate::aws::default_http_client();
        let config = EvalConfig::parse(
            r#"{
                "min_pass_rate": 1.0,
                "cases": [
                    {
                        "name": "Status JSON",
                        "method": "GET",
                        "path": "/api/status",
                        "headers": {"Accept": "application/json"},
                        "expect_status": 200,
                        "max_latency_ms": 2000,
                        "expect_contains": ["services", "healthy"],
                        "expect_not_contains": ["error"],
                        "expect_json_path": {
                            "status": "ok",
                            "services.0.healthy": true,
                            "items.1.id": "second"
                        }
                    },
                    {
                        "name": "Created status",
                        "method": "GET",
                        "path": "/api/created",
                        "expect_status": 201,
                        "expect_json_path": {"created": true}
                    },
                    {
                        "name": "Echo payload",
                        "method": "post",
                        "path": "/api/echo",
                        "headers": {"Content-Type": "application/json"},
                        "body": {"ping": "pong"},
                        "expect_json_path": {"ping": "pong"}
                    }
                ]
            }"#,
        )
        .unwrap();

        let outcome = run_evals(&config, &base, &http).await;
        assert_eq!(outcome.status, EvalStatus::Passed);
        assert_eq!(outcome.pass_rate, 1.0);
        assert_eq!(outcome.summary.total, 3);
        assert_eq!(outcome.summary.passed, 3);
        assert_eq!(outcome.summary.failed, 0);
        assert!(outcome.summary.cases.iter().all(|case| case.passed));
        assert_eq!(outcome.summary.cases[0].status_code, Some(200));
    }

    #[tokio::test]
    async fn reports_failures_and_respects_min_pass_rate() {
        let base = spawn_server(candidate_router()).await;
        let http = crate::aws::default_http_client();
        let config = EvalConfig::parse(
            r#"{
                "min_pass_rate": 0.5,
                "cases": [
                    {"name": "Ok", "path": "/api/status", "expect_status": 200},
                    {"name": "Fails status", "path": "/api/fail", "expect_status": 200},
                    {"name": "Slow", "path": "/api/slow", "expect_status": 200, "max_latency_ms": 1},
                    {"name": "Missing text", "path": "/api/status", "expect_contains": "definitely-present", "expect_not_contains": "ok"}
                ]
            }"#,
        )
        .unwrap();

        let outcome = run_evals(&config, &base, &http).await;
        assert_eq!(outcome.status, EvalStatus::Failed);
        assert_eq!(outcome.summary.total, 4);
        assert_eq!(outcome.summary.passed, 1);
        assert_eq!(outcome.summary.failed, 3);
        assert_eq!(outcome.pass_rate, 0.25);
        assert_eq!(outcome.summary.cases[1].status_code, Some(500));
        assert!(
            outcome.summary.cases[1]
                .reasons
                .iter()
                .any(|reason| reason.contains("expected status 200, got 500"))
        );
        assert!(
            outcome.summary.cases[2]
                .reasons
                .iter()
                .any(|reason| reason.contains("max_latency_ms"))
        );
        assert!(
            outcome.summary.cases[3]
                .reasons
                .iter()
                .any(|reason| reason.contains("did not contain 'definitely-present'"))
        );
        assert!(
            outcome.summary.cases[3]
                .reasons
                .iter()
                .any(|reason| reason.contains("forbidden text 'ok'"))
        );
        assert_eq!(
            gate_failure_reason(&outcome.summary),
            "Eval gate failed: 1/4 cases passed (25.0% < 50.0%)"
        );

        let half_config = EvalConfig::parse(
            r#"{
                "min_pass_rate": 0.5,
                "cases": [
                    {"name": "Ok", "path": "/api/status"},
                    {"name": "Fail", "path": "/api/fail"}
                ]
            }"#,
        )
        .unwrap();
        let half_outcome = run_evals(&half_config, &base, &http).await;
        assert_eq!(half_outcome.status, EvalStatus::Passed);
        assert_eq!(half_outcome.pass_rate, 0.5);

        let strict_config = EvalConfig::parse(
            r#"{
                "cases": [
                    {"name": "Ok", "path": "/api/status"},
                    {"name": "Fail", "path": "/api/fail"}
                ]
            }"#,
        )
        .unwrap();
        let strict_outcome = run_evals(&strict_config, &base, &http).await;
        assert_eq!(strict_outcome.status, EvalStatus::Failed);
    }

    struct GithubFixture {
        files: HashMap<String, (AxumStatusCode, String)>,
        seen_auth: Arc<Mutex<Vec<String>>>,
        seen_paths: Arc<Mutex<Vec<String>>>,
    }

    async fn spawn_mock_github(fixture: GithubFixture) -> String {
        let files = Arc::new(fixture.files);
        let seen_auth = fixture.seen_auth;
        let seen_paths = fixture.seen_paths;
        let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
            let files = files.clone();
            let seen_auth = seen_auth.clone();
            let seen_paths = seen_paths.clone();
            async move {
                if let Some(auth) = headers
                    .get(axum::http::header::AUTHORIZATION)
                    .and_then(|value| value.to_str().ok())
                {
                    seen_auth.lock().unwrap().push(auth.to_string());
                }
                let path = uri.path();
                let marker = "/repos/acme/api/contents/";
                let file = path.strip_prefix(marker).unwrap_or("").to_string();
                seen_paths.lock().unwrap().push(file.clone());
                match files.get(&file) {
                    Some((status, body)) => (*status, body.clone()).into_response(),
                    None => (AxumStatusCode::NOT_FOUND, "not found".to_string()).into_response(),
                }
            }
        });
        spawn_server(app).await
    }

    #[tokio::test]
    async fn fetch_returns_none_on_404_and_config_on_200() {
        let seen_auth = Arc::new(Mutex::new(Vec::new()));
        let seen_paths = Arc::new(Mutex::new(Vec::new()));
        let base = spawn_mock_github(GithubFixture {
            files: HashMap::new(),
            seen_auth: seen_auth.clone(),
            seen_paths: seen_paths.clone(),
        })
        .await;
        let http = crate::aws::default_http_client();

        let missing =
            fetch_repo_eval_config(&http, &base, Some("tok"), "acme", "api", "sha-1", None)
                .await
                .unwrap();
        assert!(missing.is_none());
        assert_eq!(
            seen_auth.lock().unwrap().as_slice(),
            ["Bearer tok".to_string()]
        );

        let mut files = HashMap::new();
        files.insert(
            EVAL_CONFIG_FILENAME.to_string(),
            (
                AxumStatusCode::OK,
                r#"{"cases": [{"name": "Root", "path": "/health"}]}"#.to_string(),
            ),
        );
        let base = spawn_mock_github(GithubFixture {
            files,
            seen_auth: Arc::new(Mutex::new(Vec::new())),
            seen_paths: Arc::new(Mutex::new(Vec::new())),
        })
        .await;
        let found = fetch_repo_eval_config(&http, &base, None, "acme", "api", "sha-2", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(found.cases.len(), 1);
        assert_eq!(found.cases[0].name, "Root");
    }

    #[tokio::test]
    async fn fetch_falls_back_from_backend_root_to_repo_root() {
        let mut files = HashMap::new();
        files.insert(
            "apps/api/shipyard.eval.json".to_string(),
            (
                AxumStatusCode::OK,
                r#"{"cases": [{"name": "Backend", "path": "/api"}]}"#.to_string(),
            ),
        );
        files.insert(
            EVAL_CONFIG_FILENAME.to_string(),
            (
                AxumStatusCode::OK,
                r#"{"cases": [{"name": "Root", "path": "/"}]}"#.to_string(),
            ),
        );
        let seen_paths = Arc::new(Mutex::new(Vec::new()));
        let base = spawn_mock_github(GithubFixture {
            files,
            seen_auth: Arc::new(Mutex::new(Vec::new())),
            seen_paths: seen_paths.clone(),
        })
        .await;
        let http = crate::aws::default_http_client();

        let found =
            fetch_repo_eval_config(&http, &base, None, "acme", "api", "sha-3", Some("apps/api"))
                .await
                .unwrap()
                .unwrap();
        assert_eq!(found.cases[0].name, "Backend");
        assert_eq!(
            seen_paths.lock().unwrap().as_slice(),
            ["apps/api/shipyard.eval.json".to_string()]
        );

        let mut root_only = HashMap::new();
        root_only.insert(
            EVAL_CONFIG_FILENAME.to_string(),
            (
                AxumStatusCode::OK,
                r#"{"cases": [{"name": "Root only", "path": "/"}]}"#.to_string(),
            ),
        );
        let seen_paths = Arc::new(Mutex::new(Vec::new()));
        let base = spawn_mock_github(GithubFixture {
            files: root_only,
            seen_auth: Arc::new(Mutex::new(Vec::new())),
            seen_paths: seen_paths.clone(),
        })
        .await;
        let found =
            fetch_repo_eval_config(&http, &base, None, "acme", "api", "sha-4", Some("apps/api"))
                .await
                .unwrap()
                .unwrap();
        assert_eq!(found.cases[0].name, "Root only");
        assert_eq!(
            seen_paths.lock().unwrap().as_slice(),
            [
                "apps/api/shipyard.eval.json".to_string(),
                "shipyard.eval.json".to_string()
            ]
        );
    }

    #[tokio::test]
    async fn fetch_errors_on_malformed_json_and_non_404_status() {
        let mut malformed = HashMap::new();
        malformed.insert(
            EVAL_CONFIG_FILENAME.to_string(),
            (AxumStatusCode::OK, "{not valid json".to_string()),
        );
        let base = spawn_mock_github(GithubFixture {
            files: malformed,
            seen_auth: Arc::new(Mutex::new(Vec::new())),
            seen_paths: Arc::new(Mutex::new(Vec::new())),
        })
        .await;
        let http = crate::aws::default_http_client();
        let err = fetch_repo_eval_config(&http, &base, None, "acme", "api", "sha-5", None)
            .await
            .unwrap_err();
        assert!(matches!(err, ApiError::BadRequest(_)));

        let mut server_error = HashMap::new();
        server_error.insert(
            EVAL_CONFIG_FILENAME.to_string(),
            (AxumStatusCode::INTERNAL_SERVER_ERROR, "boom".to_string()),
        );
        let base = spawn_mock_github(GithubFixture {
            files: server_error,
            seen_auth: Arc::new(Mutex::new(Vec::new())),
            seen_paths: Arc::new(Mutex::new(Vec::new())),
        })
        .await;
        let err = fetch_repo_eval_config(&http, &base, None, "acme", "api", "sha-6", None)
            .await
            .unwrap_err();
        assert!(matches!(err, ApiError::Internal(_)));
    }
}
