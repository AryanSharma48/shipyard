use crate::error::ApiError;
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

type HmacSha256 = Hmac<Sha256>;

pub fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[derive(Clone, Debug)]
pub struct AwsCredentials {
    pub region: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
}

impl AwsCredentials {
    pub fn new(
        region: impl Into<String>,
        access_key_id: impl Into<String>,
        secret_access_key: impl Into<String>,
        session_token: Option<String>,
    ) -> Self {
        Self {
            region: region.into(),
            access_key_id: access_key_id.into(),
            secret_access_key: secret_access_key.into(),
            session_token: session_token
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        }
    }

    pub fn from_env(fallback_region: Option<&str>) -> Self {
        let region = non_empty_env("AWS_REGION")
            .or_else(|| non_empty_env("AWS_DEFAULT_REGION"))
            .or_else(|| {
                fallback_region
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "ap-southeast-2".to_string());
        let access_key_id = non_empty_env("AWS_ACCESS_KEY_ID").unwrap_or_default();
        let secret_access_key = non_empty_env("AWS_SECRET_ACCESS_KEY").unwrap_or_default();
        let session_token = non_empty_env("AWS_SESSION_TOKEN");

        Self::new(region, access_key_id, secret_access_key, session_token)
    }

    pub fn is_configured(&self) -> bool {
        !self.access_key_id.trim().is_empty() && !self.secret_access_key.trim().is_empty()
    }
}

pub struct SigV4Request<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub service: &'a str,
    pub content_type: &'a str,
    pub target: Option<&'a str>,
    pub body: &'a [u8],
}

/// Builds a `reqwest::Client` that bypasses OS/environment HTTP proxies so loopback
/// mock servers and direct ECS container IP health checks are not intercepted.
pub fn default_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

/// Shared AWS SigV4 HTTP client reused by SQS, CodeBuild, ECR, CloudWatch Logs, and App Runner.
#[derive(Clone)]
pub struct AwsSigV4Client {
    client: reqwest::Client,
    credentials: AwsCredentials,
}

impl AwsSigV4Client {
    pub fn new(credentials: AwsCredentials) -> Self {
        Self {
            client: default_http_client(),
            credentials,
        }
    }

    pub fn with_client(client: reqwest::Client, credentials: AwsCredentials) -> Self {
        Self {
            client,
            credentials,
        }
    }

    pub fn credentials(&self) -> &AwsCredentials {
        &self.credentials
    }

    pub fn region(&self) -> &str {
        &self.credentials.region
    }

    pub fn sign_headers(
        &self,
        req: &SigV4Request<'_>,
        now: DateTime<Utc>,
    ) -> Result<HeaderMap, ApiError> {
        if !self.credentials.is_configured() {
            return Err(ApiError::Internal(format!(
                "AWS credentials (AWS_ACCESS_KEY_ID / AWS_SECRET_ACCESS_KEY) are not configured for {}",
                req.service
            )));
        }

        let parsed = reqwest::Url::parse(req.url)
            .map_err(|err| ApiError::Internal(format!("Invalid AWS URL '{}': {err}", req.url)))?;
        let host_base = parsed
            .host_str()
            .ok_or_else(|| ApiError::Internal(format!("AWS URL '{}' is missing host", req.url)))?;
        let host = match parsed.port() {
            Some(port) => format!("{host_base}:{port}"),
            None => host_base.to_string(),
        };
        let canonical_uri = if parsed.path().is_empty() {
            "/"
        } else {
            parsed.path()
        };
        let canonical_query = parsed.query().unwrap_or("");

        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();
        let payload_hash = hex::encode(Sha256::digest(req.body));

        let mut signed_map: BTreeMap<&'static str, String> = BTreeMap::new();
        signed_map.insert("content-type", req.content_type.to_string());
        signed_map.insert("host", host);
        if req.service == "s3" {
            // S3/R2 SigV4 strictly requires x-amz-content-sha256 even for empty-body requests.
            signed_map.insert("x-amz-content-sha256", payload_hash.clone());
        }
        signed_map.insert("x-amz-date", amz_date.clone());
        if let Some(token) = &self.credentials.session_token {
            signed_map.insert("x-amz-security-token", token.clone());
        }
        if let Some(target) = req.target {
            signed_map.insert("x-amz-target", target.to_string());
        }

        let mut canonical_headers = String::new();
        let mut signed_headers = Vec::with_capacity(signed_map.len());
        for (name, val) in &signed_map {
            canonical_headers.push_str(name);
            canonical_headers.push(':');
            canonical_headers.push_str(val.trim());
            canonical_headers.push('\n');
            signed_headers.push(*name);
        }
        let signed_headers_str = signed_headers.join(";");

        let canonical_request = format!(
            "{}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers_str}\n{payload_hash}",
            req.method
        );
        let credential_scope = format!(
            "{date_stamp}/{}/{}/aws4_request",
            self.credentials.region, req.service
        );
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{}",
            hex::encode(Sha256::digest(canonical_request.as_bytes()))
        );

        let k_date = hmac_sha256(
            format!("AWS4{}", self.credentials.secret_access_key).as_bytes(),
            date_stamp.as_bytes(),
        )?;
        let k_region = hmac_sha256(&k_date, self.credentials.region.as_bytes())?;
        let k_service = hmac_sha256(&k_region, req.service.as_bytes())?;
        let k_signing = hmac_sha256(&k_service, b"aws4_request")?;
        let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes())?);

        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{credential_scope}, SignedHeaders={signed_headers_str}, Signature={signature}",
            self.credentials.access_key_id
        );

        let mut headers = HeaderMap::new();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_str(req.content_type)
                .map_err(|e| ApiError::Internal(format!("Invalid content-type header: {e}")))?,
        );
        if req.service == "s3" {
            headers.insert(
                HeaderName::from_static("x-amz-content-sha256"),
                HeaderValue::from_str(&payload_hash).map_err(|e| {
                    ApiError::Internal(format!("Invalid x-amz-content-sha256 header: {e}"))
                })?,
            );
        }
        headers.insert(
            HeaderName::from_static("x-amz-date"),
            HeaderValue::from_str(&amz_date)
                .map_err(|e| ApiError::Internal(format!("Invalid x-amz-date header: {e}")))?,
        );
        if let Some(target) = req.target {
            headers.insert(
                HeaderName::from_static("x-amz-target"),
                HeaderValue::from_str(target)
                    .map_err(|e| ApiError::Internal(format!("Invalid x-amz-target header: {e}")))?,
            );
        }
        if let Some(token) = &self.credentials.session_token {
            headers.insert(
                HeaderName::from_static("x-amz-security-token"),
                HeaderValue::from_str(token).map_err(|e| {
                    ApiError::Internal(format!("Invalid x-amz-security-token header: {e}"))
                })?,
            );
        }
        headers.insert(
            reqwest::header::AUTHORIZATION,
            HeaderValue::from_str(&authorization)
                .map_err(|e| ApiError::Internal(format!("Invalid authorization header: {e}")))?,
        );

        Ok(headers)
    }

    /// Generates an AWS SigV4 query-string presigned URL with `UNSIGNED-PAYLOAD` (used for
    /// single-object staging uploads without exposing IAM/R2 secret keys to untrusted builders).
    pub fn presign_url(
        &self,
        method: &str,
        url: &str,
        service: &str,
        expires_secs: u64,
        now: DateTime<Utc>,
    ) -> Result<String, ApiError> {
        if !self.credentials.is_configured() {
            return Err(ApiError::Internal(format!(
                "Credentials are not configured for {service} presigning"
            )));
        }
        let parsed = reqwest::Url::parse(url)
            .map_err(|err| ApiError::Internal(format!("Invalid URL '{url}': {err}")))?;
        let host_base = parsed
            .host_str()
            .ok_or_else(|| ApiError::Internal(format!("URL '{url}' is missing host")))?;
        let host = match parsed.port() {
            Some(port) => format!("{host_base}:{port}"),
            None => host_base.to_string(),
        };
        let canonical_uri = if parsed.path().is_empty() {
            "/"
        } else {
            parsed.path()
        };

        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();
        let credential_scope = format!(
            "{date_stamp}/{}/{service}/aws4_request",
            self.credentials.region
        );
        let credential = format!("{}/{credential_scope}", self.credentials.access_key_id);

        let mut query_params: BTreeMap<String, String> = BTreeMap::new();
        query_params.insert(
            "X-Amz-Algorithm".to_string(),
            "AWS4-HMAC-SHA256".to_string(),
        );
        query_params.insert("X-Amz-Credential".to_string(), credential);
        query_params.insert("X-Amz-Date".to_string(), amz_date.clone());
        query_params.insert("X-Amz-Expires".to_string(), expires_secs.to_string());
        query_params.insert("X-Amz-SignedHeaders".to_string(), "host".to_string());
        if let Some(token) = &self.credentials.session_token {
            query_params.insert("X-Amz-Security-Token".to_string(), token.clone());
        }

        let canonical_query = query_params
            .iter()
            .map(|(k, v)| format!("{}={}", percent_encode_uri(k), percent_encode_uri(v)))
            .collect::<Vec<_>>()
            .join("&");

        let canonical_headers = format!("host:{host}\n");
        let canonical_request = format!(
            "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\nhost\nUNSIGNED-PAYLOAD"
        );
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{}",
            hex::encode(Sha256::digest(canonical_request.as_bytes()))
        );

        let k_date = hmac_sha256(
            format!("AWS4{}", self.credentials.secret_access_key).as_bytes(),
            date_stamp.as_bytes(),
        )?;
        let k_region = hmac_sha256(&k_date, self.credentials.region.as_bytes())?;
        let k_service = hmac_sha256(&k_region, service.as_bytes())?;
        let k_signing = hmac_sha256(&k_service, b"aws4_request")?;
        let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes())?);

        Ok(format!(
            "{}://{host}{canonical_uri}?{canonical_query}&X-Amz-Signature={signature}",
            parsed.scheme()
        ))
    }

    pub async fn post_json_rpc(
        &self,
        url: &str,
        service: &str,
        content_type: &str,
        target: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, ApiError> {
        let body_bytes = serde_json::to_vec(body).map_err(|err| {
            ApiError::Internal(format!(
                "Failed to serialize AWS {service} {target} request: {err}"
            ))
        })?;

        let sigv4_req = SigV4Request {
            method: "POST",
            url,
            service,
            content_type,
            target: Some(target),
            body: &body_bytes,
        };
        let headers = self.sign_headers(&sigv4_req, Utc::now())?;

        let resp = self
            .client
            .post(url)
            .headers(headers)
            .body(body_bytes)
            .send()
            .await
            .map_err(|err| {
                ApiError::Internal(format!("AWS {service} HTTP request failed: {err}"))
            })?;

        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(ApiError::Internal(format!(
                "AWS {service} {target} returned HTTP {status}: {text}"
            )));
        }

        if text.trim().is_empty() {
            Ok(serde_json::json!({}))
        } else {
            serde_json::from_str(&text).map_err(|err| {
                ApiError::Internal(format!("Invalid AWS {service} JSON response: {err}"))
            })
        }
    }

    pub async fn fetch_cloudwatch_logs(
        &self,
        logs_endpoint: &str,
        log_group: Option<&str>,
        log_stream: Option<&str>,
    ) -> Result<Vec<String>, ApiError> {
        let (Some(group), Some(stream)) = (log_group, log_stream) else {
            return Ok(Vec::new());
        };
        if group.trim().is_empty() || stream.trim().is_empty() {
            return Ok(Vec::new());
        }

        let mut lines = Vec::new();
        let mut next_token: Option<String> = None;

        // shortcut: capped at 10 pages (~10MB) per fetch; switch to FilterLogEvents/streaming if needed
        for _ in 0..10 {
            let mut payload = serde_json::json!({
                "logGroupName": group,
                "logStreamName": stream,
                "startFromHead": true,
            });
            if let Some(token) = &next_token {
                payload["nextToken"] = serde_json::Value::String(token.clone());
            }

            let response = self
                .post_json_rpc(
                    logs_endpoint,
                    "logs",
                    "application/x-amz-json-1.1",
                    "Logs_20140328.GetLogEvents",
                    &payload,
                )
                .await?;

            let Some(events) = response.get("events").and_then(|v| v.as_array()) else {
                break;
            };
            if events.is_empty() {
                break;
            }

            for ev in events {
                if let Some(msg) = ev.get("message").and_then(|v| v.as_str()) {
                    lines.push(msg.trim_end_matches(['\r', '\n']).to_string());
                }
            }

            let new_token = response
                .get("nextForwardToken")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            if new_token.is_none() || new_token == next_token {
                break;
            }
            next_token = new_token;
        }

        Ok(lines)
    }

    /// Fetches a single page of new CloudWatch log events starting from `next_token` (or head).
    /// Returns `(new_lines, next_forward_token)` so live pollers only transfer deltas.
    pub async fn fetch_cloudwatch_log_chunk(
        &self,
        logs_endpoint: &str,
        log_group: &str,
        log_stream: &str,
        next_token: Option<&str>,
    ) -> Result<(Vec<String>, Option<String>), ApiError> {
        if log_group.trim().is_empty() || log_stream.trim().is_empty() {
            return Ok((Vec::new(), next_token.map(str::to_string)));
        }

        let mut payload = serde_json::json!({
            "logGroupName": log_group,
            "logStreamName": log_stream,
            "startFromHead": true,
        });
        if let Some(token) = next_token.filter(|t| !t.trim().is_empty()) {
            payload["nextToken"] = serde_json::Value::String(token.to_string());
        }

        let response = self
            .post_json_rpc(
                logs_endpoint,
                "logs",
                "application/x-amz-json-1.1",
                "Logs_20140328.GetLogEvents",
                &payload,
            )
            .await?;

        let lines = response
            .get("events")
            .and_then(|v| v.as_array())
            .map(|events| {
                events
                    .iter()
                    .filter_map(|ev| ev.get("message").and_then(|v| v.as_str()))
                    .map(|msg| msg.trim_end_matches(['\r', '\n']).to_string())
                    .collect()
            })
            .unwrap_or_default();

        let next_forward_token = response
            .get("nextForwardToken")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or_else(|| next_token.map(str::to_string));

        Ok((lines, next_forward_token))
    }
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Result<Vec<u8>, ApiError> {
    let mut mac = HmacSha256::new_from_slice(key)
        .map_err(|err| ApiError::Internal(format!("SigV4 HMAC initialization failed: {err}")))?;
    mac.update(data);
    Ok(mac.finalize().into_bytes().to_vec())
}

/// RFC 3986 percent-encoding for AWS SigV4 query parameters and S3/R2 path segments.
pub fn percent_encode_uri(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{b:02X}"));
        }
    }
    out
}
