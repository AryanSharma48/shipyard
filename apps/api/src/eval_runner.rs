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
pub const DEFAULT_JUDGE_API_KEY_ENV: &str = "OPENAI_API_KEY";
pub const DEFAULT_JUDGE_BASE_URL: &str = "https://api.openai.com/v1";
pub const DEFAULT_JUDGE_MODEL: &str = "gpt-4o-mini";
pub const DEFAULT_MIN_SCORE: f64 = 0.7;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_EVAL_CONFIG_BYTES: usize = 512 * 1024;
const MAX_JUDGE_TEXT_CHARS: usize = 16_000;
const PASS_RATE_EPSILON: f64 = 1e-9;
const EVAL_CASE_CONCURRENCY: usize = 8;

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

fn default_judge_api_key_env() -> String {
    DEFAULT_JUDGE_API_KEY_ENV.to_string()
}

fn default_judge_base_url() -> String {
    DEFAULT_JUDGE_BASE_URL.to_string()
}

fn default_judge_model() -> String {
    DEFAULT_JUDGE_MODEL.to_string()
}

fn default_min_score() -> f64 {
    DEFAULT_MIN_SCORE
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
pub struct JudgeConfig {
    #[serde(default = "default_judge_api_key_env")]
    pub api_key_env: String,
    #[serde(default = "default_judge_base_url")]
    pub base_url: String,
    #[serde(default = "default_judge_model")]
    pub model: String,
    #[serde(default = "default_min_score")]
    pub min_score: f64,
}

impl Default for JudgeConfig {
    fn default() -> Self {
        Self {
            api_key_env: default_judge_api_key_env(),
            base_url: default_judge_base_url(),
            model: default_judge_model(),
            min_score: default_min_score(),
        }
    }
}

impl JudgeConfig {
    fn validate(&mut self) -> Result<(), ApiError> {
        self.api_key_env = self.api_key_env.trim().to_string();
        if !is_valid_env_var_name(&self.api_key_env) {
            return Err(ApiError::BadRequest(format!(
                "{EVAL_CONFIG_FILENAME}: judge.api_key_env must be a valid environment variable name"
            )));
        }

        self.model = self.model.trim().to_string();
        if self.model.is_empty() {
            return Err(ApiError::BadRequest(format!(
                "{EVAL_CONFIG_FILENAME}: judge.model cannot be empty"
            )));
        }

        if !self.min_score.is_finite() || !(0.0..=1.0).contains(&self.min_score) {
            return Err(ApiError::BadRequest(format!(
                "{EVAL_CONFIG_FILENAME}: judge.min_score must be between 0 and 1"
            )));
        }

        self.base_url = self.base_url.trim().trim_end_matches('/').to_string();
        validate_judge_base_url(&self.base_url)?;
        Ok(())
    }
}

fn is_valid_env_var_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]")
}

fn validate_judge_base_url(raw: &str) -> Result<(), ApiError> {
    let parsed = reqwest::Url::parse(raw).map_err(|_| {
        ApiError::BadRequest(format!(
            "{EVAL_CONFIG_FILENAME}: judge.base_url must be a valid URL"
        ))
    })?;
    let host = parsed.host_str().ok_or_else(|| {
        ApiError::BadRequest(format!(
            "{EVAL_CONFIG_FILENAME}: judge.base_url must include a host"
        ))
    })?;

    let is_loopback = is_loopback_host(host);
    match parsed.scheme() {
        "https" => {}
        "http" if is_loopback => {}
        _ => {
            return Err(ApiError::BadRequest(format!(
                "{EVAL_CONFIG_FILENAME}: judge.base_url must use https (or http only for localhost)"
            )));
        }
    }

    if !is_loopback && is_private_or_metadata_host(host) {
        return Err(ApiError::BadRequest(format!(
            "{EVAL_CONFIG_FILENAME}: judge.base_url cannot target private or link-local IP addresses"
        )));
    }

    Ok(())
}

fn is_private_or_metadata_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
        }
        std::net::IpAddr::V6(v6) => {
            let seg0 = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg0 & 0xfe00) == 0xfc00
                || (seg0 & 0xffc0) == 0xfe80
                || v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| is_private_or_metadata_ip(std::net::IpAddr::V4(v4)))
        }
    }
}

fn is_private_or_metadata_host(host: &str) -> bool {
    let trimmed = host.trim_matches(|c| c == '[' || c == ']');
    let Ok(ip) = trimmed.parse::<std::net::IpAddr>() else {
        return false;
    };
    is_private_or_metadata_ip(ip)
}

fn judge_http_client() -> Client {
    static CLIENT: std::sync::OnceLock<Client> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_else(|_| Client::new())
        })
        .clone()
}

/// Resolves the judge host and rejects private/loopback/link-local targets so DNS names
/// cannot bypass the literal-IP validation done when parsing the config.
async fn validate_judge_endpoint(base_url: &str) -> Result<(), String> {
    let parsed = reqwest::Url::parse(base_url)
        .map_err(|err| format!("invalid judge base_url '{base_url}': {err}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "judge base_url is missing a host".to_string())?;
    let trimmed = host.trim_matches(|c| c == '[' || c == ']');
    if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
        if !is_loopback_host(host) && is_private_or_metadata_ip(ip) {
            return Err(
                "judge base_url cannot target private or link-local IP addresses".to_string(),
            );
        }
        return Ok(());
    }
    if trimmed.eq_ignore_ascii_case("localhost") {
        return Ok(());
    }

    let port = parsed.port_or_known_default().unwrap_or(443);
    let resolved: Vec<std::net::IpAddr> = tokio::net::lookup_host((trimmed, port))
        .await
        .map_err(|err| format!("could not resolve judge host '{trimmed}': {err}"))?
        .map(|addr| addr.ip())
        .collect();
    if resolved.is_empty() {
        return Err(format!(
            "judge host '{trimmed}' did not resolve to any address"
        ));
    }
    if resolved.iter().copied().any(is_private_or_metadata_ip) {
        return Err(format!(
            "judge host '{trimmed}' resolves to a private or link-local address"
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EvalConfig {
    #[serde(default = "default_min_pass_rate")]
    pub min_pass_rate: f64,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub judge: Option<JudgeConfig>,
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
    #[serde(default)]
    pub response_path: Option<String>,
    #[serde(default)]
    pub expect_criteria: Option<String>,
    #[serde(default, deserialize_with = "deserialize_string_list")]
    pub context: Vec<String>,
    #[serde(default)]
    pub min_score: Option<f64>,
}

impl EvalConfig {
    pub fn parse(raw: &str) -> Result<Self, ApiError> {
        let config: EvalConfig = serde_json::from_str(raw).map_err(|err| {
            ApiError::BadRequest(format!("Invalid {EVAL_CONFIG_FILENAME}: {err}"))
        })?;
        config.validate()
    }

    pub fn uses_judge(&self) -> bool {
        self.cases.iter().any(EvalCase::uses_judge)
    }

    pub fn effective_judge(&self) -> JudgeConfig {
        self.judge.clone().unwrap_or_default()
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
        if let Some(judge) = self.judge.as_mut() {
            judge.validate()?;
        }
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
    pub fn uses_judge(&self) -> bool {
        self.expect_criteria
            .as_deref()
            .is_some_and(|c| !c.trim().is_empty())
            || self.context.iter().any(|c| !c.trim().is_empty())
    }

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

        if let Some(response_path) = self.response_path.as_deref() {
            let trimmed = response_path.trim();
            if trimmed.is_empty() || trimmed.split('.').any(|segment| segment.is_empty()) {
                return Err(ApiError::BadRequest(format!(
                    "{EVAL_CONFIG_FILENAME}: {label} has an invalid response_path '{response_path}'"
                )));
            }
        }

        if let Some(min_score) = self.min_score
            && (!min_score.is_finite() || !(0.0..=1.0).contains(&min_score))
        {
            return Err(ApiError::BadRequest(format!(
                "{EVAL_CONFIG_FILENAME}: {label} min_score must be between 0 and 1"
            )));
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judge_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EvalSummary {
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub pass_rate: f64,
    pub min_pass_rate: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judge_model: Option<String>,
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

/// Confirms the repository is readable without an installation token (e.g. public repo),
/// so a 404 on the eval config is not silently misread as "no eval config" for private repos.
pub async fn github_repo_readable(
    http: &Client,
    github_api_base: &str,
    owner: &str,
    repo: &str,
) -> Result<bool, ApiError> {
    let base = github_api_base.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(ApiError::Internal(
            "GitHub API base URL is not configured".to_string(),
        ));
    }
    let url = format!("{base}/repos/{owner}/{repo}");
    let response = http
        .get(&url)
        .header(USER_AGENT, "shipyard-cloud")
        .header(ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|err| {
            ApiError::Internal(format!(
                "GitHub API repository access check for {owner}/{repo} failed: {err}"
            ))
        })?;
    let status = response.status();
    if status.is_success() {
        return Ok(true);
    }
    if matches!(
        status,
        StatusCode::NOT_FOUND | StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED
    ) {
        return Ok(false);
    }
    let body = response.text().await.unwrap_or_default();
    let snippet: String = body.chars().take(300).collect();
    Err(ApiError::Internal(format!(
        "GitHub API returned HTTP {status} while checking access to {owner}/{repo}: {snippet}"
    )))
}

#[derive(Clone)]
struct ResolvedJudge {
    config: JudgeConfig,
    api_key: String,
}

pub async fn run_evals(config: &EvalConfig, base_url: &str, http: &Client) -> EvalOutcome {
    let empty = BTreeMap::new();
    run_evals_with_env(config, base_url, http, &empty)
        .await
        .expect("run_evals without judge cases cannot fail key lookup")
}

pub async fn run_evals_with_env(
    config: &EvalConfig,
    base_url: &str,
    http: &Client,
    project_env: &BTreeMap<String, String>,
) -> Result<EvalOutcome, ApiError> {
    let resolved_judge = if config.uses_judge() {
        let judge = config.effective_judge();
        let api_key = project_env
            .get(&judge.api_key_env)
            .map(String::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                ApiError::BadRequest(format!(
                    "Missing project environment variable '{}' required for LLM judge in {EVAL_CONFIG_FILENAME}",
                    judge.api_key_env
                ))
            })?
            .to_string();
        Some(ResolvedJudge {
            config: judge,
            api_key,
        })
    } else {
        None
    };

    let base = base_url.trim().trim_end_matches('/').to_string();
    let mut results: Vec<Option<EvalCaseResult>> = vec![None; config.cases.len()];
    let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(EVAL_CASE_CONCURRENCY));
    let mut tasks: tokio::task::JoinSet<(usize, EvalCaseResult)> = tokio::task::JoinSet::new();
    for (index, case) in config.cases.iter().enumerate() {
        let case = case.clone();
        let base = base.clone();
        let timeout_ms = config.timeout_ms;
        let http = http.clone();
        let judge = resolved_judge.clone();
        let semaphore = semaphore.clone();
        tasks.spawn(async move {
            let _permit = semaphore.acquire_owned().await.ok();
            let result = run_case(&case, &base, timeout_ms, &http, judge.as_ref()).await;
            (index, result)
        });
    }
    while let Some(joined) = tasks.join_next().await {
        if let Ok((index, result)) = joined
            && let Some(slot) = results.get_mut(index)
        {
            *slot = Some(result);
        }
    }
    let results: Vec<EvalCaseResult> = results
        .into_iter()
        .enumerate()
        .map(|(index, result)| {
            result.unwrap_or_else(|| EvalCaseResult {
                name: config
                    .cases
                    .get(index)
                    .map(|case| case.name.clone())
                    .unwrap_or_else(|| format!("case #{}", index + 1)),
                passed: false,
                status_code: None,
                latency_ms: 0,
                reasons: vec!["eval case task failed".to_string()],
                score: None,
                judge_reason: None,
            })
        })
        .collect();

    let total = results.len();
    let passed = results.iter().filter(|result| result.passed).count();
    let failed = total.saturating_sub(passed);
    let pass_rate = if total == 0 {
        0.0
    } else {
        passed as f64 / total as f64
    };
    let scored: Vec<f64> = results.iter().filter_map(|r| r.score).collect();
    let avg_score = (!scored.is_empty()).then(|| scored.iter().sum::<f64>() / scored.len() as f64);
    let judge_model = resolved_judge.as_ref().map(|j| j.config.model.clone());
    let status = if pass_rate + PASS_RATE_EPSILON >= config.min_pass_rate {
        EvalStatus::Passed
    } else {
        EvalStatus::Failed
    };

    Ok(EvalOutcome {
        status,
        pass_rate,
        summary: EvalSummary {
            total,
            passed,
            failed,
            pass_rate,
            min_pass_rate: config.min_pass_rate,
            avg_score,
            judge_model,
            cases: results,
        },
    })
}

async fn run_case(
    case: &EvalCase,
    base_url: &str,
    timeout_ms: u64,
    http: &Client,
    judge: Option<&ResolvedJudge>,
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
                score: None,
                judge_reason: None,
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

    let parsed_json = if !case.expect_json_path.is_empty() || case.response_path.is_some() {
        Some(serde_json::from_str::<serde_json::Value>(&body_text))
    } else {
        None
    };

    if !case.expect_json_path.is_empty() {
        match parsed_json.as_ref() {
            Some(Ok(json)) => {
                for (path, expected) in &case.expect_json_path {
                    match lookup_json_path(json, path) {
                        Some(actual) if actual == expected => {}
                        Some(actual) => reasons.push(format!(
                            "JSON path '{path}' expected {expected}, got {actual}"
                        )),
                        None => reasons.push(format!("JSON path '{path}' not found")),
                    }
                }
            }
            _ => reasons.push("response body is not valid JSON".to_string()),
        }
    }

    let mut score: Option<f64> = None;
    let mut judge_reason: Option<String> = None;

    // Short-circuit before calling the LLM judge if fast HTTP/guardrail checks already failed.
    if reasons.is_empty()
        && case.uses_judge()
        && let Some(resolved_judge) = judge
    {
        match extract_response_text(
            case.response_path.as_deref(),
            &body_text,
            parsed_json.as_ref(),
        ) {
            Ok(candidate_text) => {
                let min_score = case.min_score.unwrap_or(resolved_judge.config.min_score);
                match call_llm_judge(resolved_judge, case, &candidate_text, timeout_ms).await {
                    Ok(verdict) => {
                        score = Some(verdict.score);
                        judge_reason = Some(verdict.reason.clone());
                        if verdict.score + PASS_RATE_EPSILON < min_score {
                            reasons.push(format!(
                                "judge score {:.2} < min_score {:.2}: {}",
                                verdict.score, min_score, verdict.reason
                            ));
                        }
                    }
                    Err(err) => {
                        reasons.push(format!("LLM judge failed: {err}"));
                    }
                }
            }
            Err(err) => reasons.push(err),
        }
    }

    EvalCaseResult {
        name: case.name.clone(),
        passed: reasons.is_empty(),
        status_code,
        latency_ms,
        reasons,
        score,
        judge_reason,
    }
}

fn extract_response_text(
    response_path: Option<&str>,
    body_text: &str,
    parsed_json: Option<&Result<serde_json::Value, serde_json::Error>>,
) -> Result<String, String> {
    let raw = match response_path {
        Some(path) => {
            let trimmed_path = path.trim();
            let json = match parsed_json {
                Some(Ok(val)) => val,
                _ => return Err("response body is not valid JSON for response_path".to_string()),
            };
            let target = lookup_json_path(json, trimmed_path)
                .ok_or_else(|| format!("response_path '{trimmed_path}' not found in response"))?;
            match target {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            }
        }
        None => body_text.trim().to_string(),
    };
    Ok(truncate_chars(&raw, MAX_JUDGE_TEXT_CHARS))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        text.chars().take(max_chars).collect()
    }
}

#[derive(Debug)]
struct JudgeVerdict {
    score: f64,
    reason: String,
}

async fn call_llm_judge(
    judge: &ResolvedJudge,
    case: &EvalCase,
    candidate_output: &str,
    timeout_ms: u64,
) -> Result<JudgeVerdict, String> {
    let mut system_parts = vec![
        "You are a strict automated evaluator for an AI application deployment gate.".to_string(),
        "Grade the AI application's response on a continuous scale from 0.0 (completely wrong/harmful) to 1.0 (completely satisfies all requirements).".to_string(),
        "Respond ONLY with a valid JSON object: {\"score\": <number between 0.0 and 1.0>, \"reason\": \"<concise 1-sentence explanation>\"}.".to_string(),
    ];
    if !case.context.is_empty() {
        system_parts.push(
            "Reference RAG context is provided. Verify groundedness/faithfulness: penalize any claim not supported by or contradicting the provided context (hallucinations).".to_string(),
        );
    }

    let mut user_payload = serde_json::Map::new();
    user_payload.insert("case_name".to_string(), serde_json::json!(case.name));
    if let Some(body) = &case.body {
        user_payload.insert(
            "input".to_string(),
            serde_json::json!(truncate_chars(&body.to_string(), MAX_JUDGE_TEXT_CHARS)),
        );
    }
    user_payload.insert(
        "candidate_output".to_string(),
        serde_json::json!(candidate_output),
    );
    if let Some(criteria) = case
        .expect_criteria
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        user_payload.insert("expect_criteria".to_string(), serde_json::json!(criteria));
    }
    let contexts: Vec<&str> = case
        .context
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !contexts.is_empty() {
        user_payload.insert("rag_context".to_string(), serde_json::json!(contexts));
    }

    validate_judge_endpoint(&judge.config.base_url)
        .await
        .map_err(|err| format!("judge endpoint rejected: {err}"))?;

    let url = format!("{}/chat/completions", judge.config.base_url);
    let payload = serde_json::json!({
        "model": judge.config.model,
        "temperature": 0,
        "response_format": { "type": "json_object" },
        "messages": [
            { "role": "system", "content": system_parts.join(" ") },
            { "role": "user", "content": serde_json::Value::Object(user_payload).to_string() }
        ]
    });

    let resp = judge_http_client()
        .post(&url)
        .bearer_auth(judge.api_key.as_str())
        .timeout(Duration::from_millis(timeout_ms.max(DEFAULT_TIMEOUT_MS)))
        .json(&payload)
        .send()
        .await
        .map_err(|err| format!("request error: {err}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        let snippet: String = body.chars().take(200).collect();
        return Err(format!("judge API returned HTTP {status}: {snippet}"));
    }

    let parsed: serde_json::Value = resp
        .json()
        .await
        .map_err(|err| format!("invalid JSON from judge API: {err}"))?;
    let content = parsed
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "judge API response missing choices[0].message.content".to_string())?;

    parse_judge_verdict(content)
}

fn parse_judge_verdict(raw: &str) -> Result<JudgeVerdict, String> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .map(|s| s.trim().strip_suffix("```").unwrap_or(s).trim())
        .unwrap_or(trimmed);

    let json: serde_json::Value = serde_json::from_str(stripped)
        .map_err(|err| format!("judge did not return valid JSON: {err}"))?;
    let score = json
        .get("score")
        .and_then(|v| v.as_f64())
        .filter(|s| s.is_finite() && (0.0..=1.0).contains(s))
        .ok_or_else(|| "judge JSON missing numeric 'score' in 0.0..=1.0".to_string())?;
    let reason = json
        .get("reason")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("No reason provided")
        .to_string();

    Ok(JudgeVerdict { score, reason })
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

    #[test]
    fn validates_judge_config_and_blocks_ssrf_urls() {
        assert!(
            EvalConfig::parse(
                r#"{
                    "judge": {"api_key_env": "123_BAD", "model": "gpt-4o-mini"},
                    "cases": [{"name": "a", "path": "/chat", "expect_criteria": "be helpful"}]
                }"#
            )
            .is_err()
        );
        assert!(
            EvalConfig::parse(
                r#"{
                    "judge": {"base_url": "http://169.254.169.254/latest"},
                    "cases": [{"name": "a", "path": "/chat", "expect_criteria": "be helpful"}]
                }"#
            )
            .is_err()
        );
        assert!(
            EvalConfig::parse(
                r#"{
                    "judge": {"base_url": "https://10.0.0.5/v1"},
                    "cases": [{"name": "a", "path": "/chat", "expect_criteria": "be helpful"}]
                }"#
            )
            .is_err()
        );
        assert!(
            EvalConfig::parse(
                r#"{
                    "judge": {"base_url": "https://127.0.0.2/v1"},
                    "cases": [{"name": "a", "path": "/chat", "expect_criteria": "be helpful"}]
                }"#
            )
            .is_err()
        );
        assert!(
            EvalConfig::parse(
                r#"{
                    "cases": [{"name": "a", "path": "/chat", "min_score": 1.5, "expect_criteria": "ok"}]
                }"#
            )
            .is_err()
        );

        let valid = EvalConfig::parse(
            r#"{
                "judge": {
                    "api_key_env": "JUDGE_API_KEY",
                    "base_url": "https://openrouter.ai/api/v1/",
                    "model": "openai/gpt-4o-mini",
                    "min_score": 0.75
                },
                "cases": [
                    {
                        "name": "RAG check",
                        "method": "POST",
                        "path": "/api/chat",
                        "response_path": "reply",
                        "expect_criteria": "Answers accurately",
                        "context": ["Refunds allowed within 30 days."]
                    }
                ]
            }"#,
        )
        .unwrap();
        assert!(valid.uses_judge());
        let judge = valid.effective_judge();
        assert_eq!(judge.api_key_env, "JUDGE_API_KEY");
        assert_eq!(judge.base_url, "https://openrouter.ai/api/v1");
        assert_eq!(judge.model, "openai/gpt-4o-mini");
        assert_eq!(judge.min_score, 0.75);
    }

    #[tokio::test]
    async fn llm_judge_and_rag_groundedness_use_configured_env_key_and_short_circuit() {
        let seen_auth: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_bodies: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
        let judge_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let judge_auth = seen_auth.clone();
        let judge_bodies = seen_bodies.clone();
        let judge_counter = judge_calls.clone();
        let judge_app = Router::new().route(
            "/chat/completions",
            post(move |headers: HeaderMap, axum::Json(payload): axum::Json<serde_json::Value>| {
                let judge_auth = judge_auth.clone();
                let judge_bodies = judge_bodies.clone();
                let judge_counter = judge_counter.clone();
                async move {
                    judge_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if let Some(auth) = headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                    {
                        judge_auth.lock().unwrap().push(auth.to_string());
                    }
                    let user_msg = payload["messages"][1]["content"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    judge_bodies.lock().unwrap().push(payload.clone());

                    let verdict = if user_msg.contains("store credit") {
                        r#"{"score": 0.92, "reason": "Grounded in policy context and politely offers store credit."}"#
                    } else {
                        r#"{"score": 0.25, "reason": "Hallucinated a 90-day refund window not in context."}"#
                    };
                    axum::Json(serde_json::json!({
                        "choices": [{
                            "message": { "content": verdict }
                        }]
                    }))
                }
            }),
        );
        let judge_base = spawn_server(judge_app).await;

        let candidate_app = Router::new()
            .route(
                "/api/chat",
                post(|axum::Json(body): axum::Json<serde_json::Value>| async move {
                    let msg = body["message"].as_str().unwrap_or("");
                    if msg.contains("hallucinate") {
                        axum::Json(serde_json::json!({
                            "reply": "Sure, you get a full refund within 90 days!"
                        }))
                    } else {
                        axum::Json(serde_json::json!({
                            "reply": "Since it is past 30 days, we can offer store credit instead."
                        }))
                    }
                }),
            )
            .route(
                "/api/crash",
                post(|| async { (AxumStatusCode::INTERNAL_SERVER_ERROR, "boom") }),
            );
        let candidate_base = spawn_server(candidate_app).await;

        let config = EvalConfig::parse(
            &serde_json::json!({
                "min_pass_rate": 0.5,
                "judge": {
                    "api_key_env": "MY_CUSTOM_JUDGE_KEY",
                    "base_url": judge_base,
                    "model": "gpt-4o-mini",
                    "min_score": 0.7
                },
                "cases": [
                    {
                        "name": "Grounded refusal",
                        "method": "POST",
                        "path": "/api/chat",
                        "body": {"message": "45 days ago refund?"},
                        "response_path": "reply",
                        "expect_criteria": "Declines refund and offers store credit",
                        "context": "Refunds within 30 days. After 30 days, store credit only."
                    },
                    {
                        "name": "Hallucinated answer",
                        "method": "POST",
                        "path": "/api/chat",
                        "body": {"message": "hallucinate please"},
                        "response_path": "reply",
                        "context": "Refunds within 30 days only.",
                        "min_score": 0.8
                    },
                    {
                        "name": "Crashed endpoint short-circuits",
                        "method": "POST",
                        "path": "/api/crash",
                        "expect_criteria": "Should not reach judge"
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();

        let http = crate::aws::default_http_client();

        // Missing BYOK env var fails clearly before running cases.
        let missing_err = run_evals_with_env(&config, &candidate_base, &http, &BTreeMap::new())
            .await
            .unwrap_err();
        assert!(missing_err.to_string().contains("MY_CUSTOM_JUDGE_KEY"));

        // With the custom env var set, judge runs for the 2 healthy cases and short-circuits on the 500 crash.
        let mut env = BTreeMap::new();
        env.insert(
            "MY_CUSTOM_JUDGE_KEY".to_string(),
            "sk-judge-secret".to_string(),
        );
        let outcome = run_evals_with_env(&config, &candidate_base, &http, &env)
            .await
            .unwrap();

        assert_eq!(judge_calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(
            seen_auth.lock().unwrap().as_slice(),
            ["Bearer sk-judge-secret", "Bearer sk-judge-secret"]
        );
        assert_eq!(outcome.status, EvalStatus::Failed);
        assert_eq!(outcome.summary.passed, 1);
        assert_eq!(outcome.summary.failed, 2);
        assert_eq!(outcome.summary.judge_model.as_deref(), Some("gpt-4o-mini"));
        assert!((outcome.summary.avg_score.unwrap() - 0.585).abs() < 1e-6);
        assert!(outcome.summary.cases[0].passed);
        assert_eq!(outcome.summary.cases[0].score, Some(0.92));
        assert!(!outcome.summary.cases[1].passed);
        assert_eq!(outcome.summary.cases[1].score, Some(0.25));
        assert!(outcome.summary.cases[2].score.is_none());
    }

    #[tokio::test]
    async fn github_repo_readable_detects_access() {
        let http = crate::aws::default_http_client();

        let ok_app = Router::new().route(
            "/repos/acme/public",
            get(|| async { axum::Json(serde_json::json!({ "default_branch": "main" })) }),
        );
        let ok_base = spawn_server(ok_app).await;
        assert!(
            github_repo_readable(&http, &ok_base, "acme", "public")
                .await
                .unwrap()
        );

        let denied_app = Router::new().route(
            "/repos/acme/private",
            get(|| async { AxumStatusCode::NOT_FOUND }),
        );
        let denied_base = spawn_server(denied_app).await;
        assert!(
            !github_repo_readable(&http, &denied_base, "acme", "private")
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn judge_rejects_loopback_alias_and_does_not_follow_redirects() {
        assert!(
            validate_judge_endpoint("https://127.0.0.2/v1")
                .await
                .is_err()
        );

        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_clone = hits.clone();
        let target_app = Router::new().route(
            "/chat/completions",
            post(move || {
                let hits = hits_clone.clone();
                async move {
                    hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    axum::Json(serde_json::json!({
                        "choices": [{
                            "message": { "content": r#"{"score": 1.0, "reason": "ok"}"# }
                        }]
                    }))
                }
            }),
        );
        let target_base = spawn_server(target_app).await;
        let target_url = format!("{target_base}/chat/completions");

        let redirect_app = Router::new().route(
            "/chat/completions",
            post(move || {
                let location = target_url.clone();
                async move {
                    let mut headers = HeaderMap::new();
                    headers.insert(
                        axum::http::header::LOCATION,
                        axum::http::HeaderValue::from_str(&location).unwrap(),
                    );
                    (AxumStatusCode::FOUND, headers).into_response()
                }
            }),
        );
        let redirect_base = spawn_server(redirect_app).await;

        let config = EvalConfig::parse(
            &serde_json::json!({
                "judge": {
                    "base_url": redirect_base,
                    "api_key_env": "JUDGE_KEY",
                    "model": "gpt-4o-mini"
                },
                "cases": [{
                    "name": "Redirected",
                    "path": "/",
                    "expect_criteria": "be helpful"
                }]
            })
            .to_string(),
        )
        .unwrap();
        let case = config.cases[0].clone();
        let judge = ResolvedJudge {
            config: config.effective_judge(),
            api_key: "sk-test".to_string(),
        };

        let err = call_llm_judge(&judge, &case, "answer", 5000)
            .await
            .unwrap_err();
        assert!(err.contains("HTTP 302"), "unexpected judge error: {err}");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}
