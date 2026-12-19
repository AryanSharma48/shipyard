use crate::aws::non_empty_env;
use crate::error::ApiError;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use chrono::{DateTime, Duration, Utc};
use reqwest::StatusCode;
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::sync::Arc;
use tokio::sync::RwLock;

const TOKEN_CACHE_TTL_SECS: i64 = 50 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepoInstallation {
    pub id: i64,
    pub account_id: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct InstallationAccount {
    id: i64,
}

#[derive(Debug, Deserialize)]
struct InstallationResponse {
    id: i64,
    #[serde(default)]
    account: Option<InstallationAccount>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitHubInstallationRepo {
    pub full_name: String,
    pub html_url: String,
    pub default_branch: String,
    pub private: bool,
}

#[derive(Debug, Deserialize)]
struct InstallationReposResponse {
    #[serde(default)]
    repositories: Vec<GitHubInstallationRepo>,
}

#[derive(Debug, Deserialize)]
struct AccessTokenResponse {
    token: String,
}

type TokenCache = Arc<RwLock<HashMap<i64, (String, DateTime<Utc>)>>>;

/// Client for authenticating as a GitHub App and minting short-lived installation tokens.
#[derive(Clone)]
pub struct GitHubAppClient {
    app_id: String,
    key_pair: Arc<RsaKeyPair>,
    api_base: String,
    http: reqwest::Client,
    token_cache: TokenCache,
}

impl GitHubAppClient {
    pub fn new(
        app_id: impl Into<String>,
        private_key_pem: &[u8],
        api_base: impl Into<String>,
    ) -> Result<Self, ApiError> {
        let app_id = app_id.into().trim().to_string();
        if app_id.is_empty() {
            return Err(ApiError::Internal(
                "GITHUB_APP_ID cannot be empty".to_string(),
            ));
        }

        let key_pair = parse_rsa_pem(private_key_pem)?;

        let api_base = api_base.into().trim().trim_end_matches('/').to_string();
        let api_base = if api_base.is_empty() {
            "https://api.github.com".to_string()
        } else {
            api_base
        };

        Ok(Self {
            app_id,
            key_pair: Arc::new(key_pair),
            api_base,
            http: crate::aws::default_http_client(),
            token_cache: Arc::new(RwLock::new(HashMap::new())),
        })
    }

    /// Loads `GITHUB_APP_ID` and `GITHUB_APP_PRIVATE_KEY` from the environment.
    ///
    /// Returns `Ok(None)` when neither variable is set so public repositories work without a GitHub App.
    /// `GITHUB_APP_PRIVATE_KEY` accepts either inline PEM text (with literal `\n` or real newlines)
    /// or a filesystem path to a `.pem` file.
    pub fn from_env(api_base: impl Into<String>) -> Result<Option<Self>, ApiError> {
        let app_id = non_empty_env("GITHUB_APP_ID");
        let raw_key = non_empty_env("GITHUB_APP_PRIVATE_KEY");

        match (app_id, raw_key) {
            (None, None) => Ok(None),
            (Some(_), None) | (None, Some(_)) => Err(ApiError::Internal(
                "Both GITHUB_APP_ID and GITHUB_APP_PRIVATE_KEY must be set to enable GitHub App auth"
                    .to_string(),
            )),
            (Some(id), Some(key_spec)) => {
                let pem = load_private_key_pem(&key_spec)?;
                Self::new(id, pem.as_bytes(), api_base).map(Some)
            }
        }
    }

    /// Signs a short-lived RS256 JWT (9-minute lifetime) identifying this GitHub App.
    pub fn sign_app_jwt(&self) -> Result<String, ApiError> {
        let now = Utc::now().timestamp();
        let header_b64 = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
        let claims_json = serde_json::json!({
            "iat": now - 60,
            "exp": now + 540,
            "iss": self.app_id,
        })
        .to_string();
        let claims_b64 = URL_SAFE_NO_PAD.encode(claims_json.as_bytes());
        let signing_input = format!("{header_b64}.{claims_b64}");

        let rng = SystemRandom::new();
        let mut signature = vec![0u8; self.key_pair.public().modulus_len()];
        self.key_pair
            .sign(
                &RSA_PKCS1_SHA256,
                &rng,
                signing_input.as_bytes(),
                &mut signature,
            )
            .map_err(|_| ApiError::Internal("Failed to sign GitHub App JWT".to_string()))?;

        let sig_b64 = URL_SAFE_NO_PAD.encode(&signature);
        Ok(format!("{signing_input}.{sig_b64}"))
    }

    /// Looks up the GitHub App installation for `owner/repo`.
    /// Returns `Ok(None)` when the app is not installed on that repository (HTTP 404).
    pub async fn lookup_repo_installation(
        &self,
        owner: &str,
        repo: &str,
    ) -> Result<Option<RepoInstallation>, ApiError> {
        let jwt = self.sign_app_jwt()?;
        let url = format!("{}/repos/{owner}/{repo}/installation", self.api_base);
        let resp = self
            .http
            .get(&url)
            .header("User-Agent", "shipyard-cloud")
            .header("Accept", "application/vnd.github+json")
            .bearer_auth(&jwt)
            .send()
            .await
            .map_err(|err| ApiError::Internal(format!("GitHub App lookup failed: {err}")))?;

        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(ApiError::Internal(format!(
                "GitHub App installation lookup returned HTTP {status}: {body}"
            )));
        }

        let parsed: InstallationResponse = resp.json().await.map_err(|err| {
            ApiError::Internal(format!(
                "Failed to parse GitHub installation response: {err}"
            ))
        })?;
        Ok(Some(RepoInstallation {
            id: parsed.id,
            account_id: parsed.account.map(|a| a.id),
        }))
    }

    /// Looks up the GitHub App installation for a GitHub username (`GET /users/{username}/installation`).
    /// Returns `Ok(None)` when the user has not installed the app (HTTP 404).
    pub async fn lookup_user_installation(
        &self,
        username: &str,
    ) -> Result<Option<RepoInstallation>, ApiError> {
        let jwt = self.sign_app_jwt()?;
        let url = format!("{}/users/{username}/installation", self.api_base);
        let resp = self
            .http
            .get(&url)
            .header("User-Agent", "shipyard-cloud")
            .header("Accept", "application/vnd.github+json")
            .bearer_auth(&jwt)
            .send()
            .await
            .map_err(|err| {
                ApiError::Internal(format!("GitHub App user installation lookup failed: {err}"))
            })?;

        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(ApiError::Internal(format!(
                "GitHub App user installation lookup returned HTTP {status}: {body}"
            )));
        }

        let parsed: InstallationResponse = resp.json().await.map_err(|err| {
            ApiError::Internal(format!(
                "Failed to parse GitHub user installation response: {err}"
            ))
        })?;
        Ok(Some(RepoInstallation {
            id: parsed.id,
            account_id: parsed.account.map(|a| a.id),
        }))
    }

    /// Lists all repositories accessible to the given installation ID, paginating
    /// through 100-repo pages (capped at 20 pages = 2,000 repos as a safety bound).
    pub async fn list_installation_repos(
        &self,
        installation_id: i64,
    ) -> Result<Vec<GitHubInstallationRepo>, ApiError> {
        let Some(token) = self.create_installation_token(installation_id).await? else {
            return Ok(Vec::new());
        };

        const PAGE_SIZE: u32 = 100;
        const MAX_PAGES: u32 = 20;
        let mut repos = Vec::new();
        for page in 1..=MAX_PAGES {
            let url = format!(
                "{}/installation/repositories?per_page={PAGE_SIZE}&page={page}",
                self.api_base
            );
            let resp = self
                .http
                .get(&url)
                .header("User-Agent", "shipyard-cloud")
                .header("Accept", "application/vnd.github+json")
                .bearer_auth(&token)
                .send()
                .await
                .map_err(|err| {
                    ApiError::Internal(format!("GitHub installation repos request failed: {err}"))
                })?;

            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(ApiError::Internal(format!(
                    "GitHub installation repos returned HTTP {status}: {body}"
                )));
            }

            let parsed: InstallationReposResponse = resp.json().await.map_err(|err| {
                ApiError::Internal(format!(
                    "Failed to parse GitHub installation repos response: {err}"
                ))
            })?;
            let page_len = parsed.repositories.len();
            repos.extend(parsed.repositories);
            if (page_len as u32) < PAGE_SIZE {
                break;
            }
        }
        Ok(repos)
    }

    /// Returns a cached 1-hour installation access token or mints a fresh one if expired/missing.
    pub async fn create_installation_token(
        &self,
        installation_id: i64,
    ) -> Result<Option<String>, ApiError> {
        let now = Utc::now();
        if let Some((token, expires_at)) = self.token_cache.read().await.get(&installation_id)
            && *expires_at > now
        {
            return Ok(Some(token.clone()));
        }

        let jwt = self.sign_app_jwt()?;
        let url = format!(
            "{}/app/installations/{installation_id}/access_tokens",
            self.api_base
        );
        let resp = self
            .http
            .post(&url)
            .header("User-Agent", "shipyard-cloud")
            .header("Accept", "application/vnd.github+json")
            .bearer_auth(&jwt)
            .send()
            .await
            .map_err(|err| ApiError::Internal(format!("GitHub App token request failed: {err}")))?;

        if resp.status() == StatusCode::NOT_FOUND {
            self.token_cache.write().await.remove(&installation_id);
            return Ok(None);
        }
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(ApiError::Internal(format!(
                "GitHub App token creation returned HTTP {status}: {body}"
            )));
        }

        let parsed: AccessTokenResponse = resp.json().await.map_err(|err| {
            ApiError::Internal(format!(
                "Failed to parse GitHub installation token response: {err}"
            ))
        })?;

        let expires_at = Utc::now() + Duration::seconds(TOKEN_CACHE_TTL_SECS);
        self.token_cache
            .write()
            .await
            .insert(installation_id, (parsed.token.clone(), expires_at));
        Ok(Some(parsed.token))
    }

    /// Resolves a short-lived installation token for `owner/repo`.
    ///
    /// When `required_account_id` is `Some(uid)`, verifies the repo's installation belongs to `uid`
    /// before minting a token to prevent cross-tenant private repo access.
    pub async fn token_for_repo(
        &self,
        owner: &str,
        repo: &str,
        cached_installation_id: Option<i64>,
        required_account_id: Option<i64>,
    ) -> Result<Option<(i64, String)>, ApiError> {
        // When we already trust the stored installation_id on a project (or have no tenant constraint),
        // try the cached installation directly before hitting the lookup endpoint.
        if let Some(id) = cached_installation_id
            && required_account_id.is_none()
            && let Some(token) = self.create_installation_token(id).await?
        {
            return Ok(Some((id, token)));
        }

        let Some(inst) = self.lookup_repo_installation(owner, repo).await? else {
            return Ok(None);
        };

        if let Some(expected_uid) = required_account_id
            && inst.account_id != Some(expected_uid)
        {
            return Ok(None);
        }

        let Some(token) = self.create_installation_token(inst.id).await? else {
            return Ok(None);
        };
        Ok(Some((inst.id, token)))
    }
}

fn load_private_key_pem(spec: &str) -> Result<String, ApiError> {
    let trimmed = spec.trim();
    if trimmed.contains("-----BEGIN") {
        return Ok(trimmed.replace("\\n", "\n"));
    }
    fs::read_to_string(trimmed).map_err(|err| {
        ApiError::Internal(format!(
            "Failed to read GITHUB_APP_PRIVATE_KEY file '{trimmed}': {err}"
        ))
    })
}

fn parse_rsa_pem(pem_bytes: &[u8]) -> Result<RsaKeyPair, ApiError> {
    let text = std::str::from_utf8(pem_bytes)
        .map_err(|_| ApiError::Internal("GITHUB_APP_PRIVATE_KEY is not valid UTF-8".to_string()))?;

    let is_pkcs1 = text.contains("-----BEGIN RSA PRIVATE KEY-----");
    let is_pkcs8 = text.contains("-----BEGIN PRIVATE KEY-----");
    if !is_pkcs1 && !is_pkcs8 {
        return Err(ApiError::Internal(
            "GITHUB_APP_PRIVATE_KEY must be an RSA PRIVATE KEY or PKCS#8 PRIVATE KEY PEM"
                .to_string(),
        ));
    }

    let b64: String = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("-----"))
        .collect();
    let der = STANDARD.decode(&b64).map_err(|err| {
        ApiError::Internal(format!("Invalid base64 in GITHUB_APP_PRIVATE_KEY: {err}"))
    })?;

    if is_pkcs1 {
        RsaKeyPair::from_der(&der)
            .map_err(|err| ApiError::Internal(format!("Invalid PKCS#1 RSA private key PEM: {err}")))
    } else {
        RsaKeyPair::from_pkcs8(&der)
            .map_err(|err| ApiError::Internal(format!("Invalid PKCS#8 RSA private key PEM: {err}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_pem_and_malformed_rsa_keys() {
        assert!(parse_rsa_pem(b"not a pem").is_err());
        assert!(
            parse_rsa_pem(
                b"-----BEGIN RSA PRIVATE KEY-----\nnot-base64!!!\n-----END RSA PRIVATE KEY-----"
            )
            .is_err()
        );
        assert!(
            parse_rsa_pem(b"-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----").is_err()
        );
    }

    #[test]
    fn unescapes_inline_pem_newlines() {
        let inline = "-----BEGIN RSA PRIVATE KEY-----\\nLINE1\\n-----END RSA PRIVATE KEY-----";
        let loaded = load_private_key_pem(inline).unwrap();
        assert_eq!(
            loaded,
            "-----BEGIN RSA PRIVATE KEY-----\nLINE1\n-----END RSA PRIVATE KEY-----"
        );
    }
}
