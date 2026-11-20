use super::{BuildJob, JobQueue};
use crate::error::ApiError;
use crate::store::BoxFuture;
use chrono::Utc;
use hmac::{Hmac, Mac};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;

/// AWS SQS queue implementation speaking the SQS JSON 1.0 protocol with SigV4 signing.
#[derive(Clone)]
pub struct SqsJobQueue {
    client: reqwest::Client,
    queue_url: String,
    region: String,
    access_key_id: String,
    secret_access_key: String,
    session_token: Option<String>,
}

impl SqsJobQueue {
    pub fn new(
        queue_url: impl Into<String>,
        region: impl Into<String>,
        access_key_id: impl Into<String>,
        secret_access_key: impl Into<String>,
        session_token: Option<String>,
    ) -> Self {
        Self {
            client: reqwest::Client::new(),
            queue_url: queue_url.into(),
            region: region.into(),
            access_key_id: access_key_id.into(),
            secret_access_key: secret_access_key.into(),
            session_token: session_token.filter(|s| !s.trim().is_empty()),
        }
    }

    pub async fn from_env(queue_url: impl Into<String>) -> Self {
        let queue_url = queue_url.into();
        let region = non_empty_env("AWS_REGION")
            .or_else(|| non_empty_env("AWS_DEFAULT_REGION"))
            .or_else(|| parse_region_from_sqs_url(&queue_url))
            .unwrap_or_else(|| "ap-southeast-2".to_string());
        let access_key_id = non_empty_env("AWS_ACCESS_KEY_ID").unwrap_or_default();
        let secret_access_key = non_empty_env("AWS_SECRET_ACCESS_KEY").unwrap_or_default();
        let session_token = non_empty_env("AWS_SESSION_TOKEN");

        Self::new(
            queue_url,
            region,
            access_key_id,
            secret_access_key,
            session_token,
        )
    }

    async fn send_sqs_json(
        &self,
        target: &str,
        body_json: &str,
    ) -> Result<serde_json::Value, ApiError> {
        if self.access_key_id.is_empty() || self.secret_access_key.is_empty() {
            return Err(ApiError::Internal(
                "AWS credentials (AWS_ACCESS_KEY_ID / AWS_SECRET_ACCESS_KEY) are not configured for SQS"
                    .to_string(),
            ));
        }

        let parsed = reqwest::Url::parse(&self.queue_url)
            .map_err(|err| ApiError::Internal(format!("Invalid SQS_QUEUE_URL: {err}")))?;
        let host_base = parsed
            .host_str()
            .ok_or_else(|| ApiError::Internal("SQS_QUEUE_URL is missing host".to_string()))?;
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

        let now = Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();
        let payload_hash = hex::encode(Sha256::digest(body_json.as_bytes()));

        let mut canonical_headers = format!(
            "content-type:application/x-amz-json-1.0\nhost:{host}\nx-amz-date:{amz_date}\n"
        );
        let mut signed_headers = "content-type;host;x-amz-date".to_string();

        if let Some(token) = &self.session_token {
            canonical_headers.push_str(&format!("x-amz-security-token:{token}\n"));
            signed_headers.push_str(";x-amz-security-token");
        }
        canonical_headers.push_str(&format!("x-amz-target:{target}\n"));
        signed_headers.push_str(";x-amz-target");

        let canonical_request = format!(
            "POST\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
        );
        let credential_scope = format!("{date_stamp}/{}/sqs/aws4_request", self.region);
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{}",
            hex::encode(Sha256::digest(canonical_request.as_bytes()))
        );

        let k_date = hmac_sha256(
            format!("AWS4{}", self.secret_access_key).as_bytes(),
            date_stamp.as_bytes(),
        )?;
        let k_region = hmac_sha256(&k_date, self.region.as_bytes())?;
        let k_service = hmac_sha256(&k_region, b"sqs")?;
        let k_signing = hmac_sha256(&k_service, b"aws4_request")?;
        let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes())?);

        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}",
            self.access_key_id
        );

        let mut headers = HeaderMap::new();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/x-amz-json-1.0"),
        );
        headers.insert(
            HeaderName::from_static("x-amz-date"),
            HeaderValue::from_str(&amz_date)
                .map_err(|e| ApiError::Internal(format!("Invalid x-amz-date header: {e}")))?,
        );
        headers.insert(
            HeaderName::from_static("x-amz-target"),
            HeaderValue::from_str(target)
                .map_err(|e| ApiError::Internal(format!("Invalid x-amz-target header: {e}")))?,
        );
        headers.insert(
            reqwest::header::AUTHORIZATION,
            HeaderValue::from_str(&authorization)
                .map_err(|e| ApiError::Internal(format!("Invalid authorization header: {e}")))?,
        );
        if let Some(token) = &self.session_token {
            headers.insert(
                HeaderName::from_static("x-amz-security-token"),
                HeaderValue::from_str(token).map_err(|e| {
                    ApiError::Internal(format!("Invalid x-amz-security-token header: {e}"))
                })?,
            );
        }

        let resp = self
            .client
            .post(&self.queue_url)
            .headers(headers)
            .body(body_json.to_string())
            .send()
            .await
            .map_err(|err| ApiError::Internal(format!("SQS HTTP request failed: {err}")))?;

        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(ApiError::Internal(format!(
                "SQS {target} returned HTTP {status}: {text}"
            )));
        }

        if text.trim().is_empty() {
            Ok(serde_json::json!({}))
        } else {
            serde_json::from_str(&text)
                .map_err(|err| ApiError::Internal(format!("Invalid SQS JSON response: {err}")))
        }
    }
}

impl JobQueue for SqsJobQueue {
    fn enqueue(&self, job: BuildJob) -> BoxFuture<'_, Result<(), ApiError>> {
        Box::pin(async move {
            let payload = serde_json::to_string(&job).map_err(|err| {
                ApiError::Internal(format!("Failed to serialize build job for SQS: {err}"))
            })?;
            let body = serde_json::json!({
                "QueueUrl": self.queue_url,
                "MessageBody": payload,
            })
            .to_string();

            self.send_sqs_json("AmazonSQS.SendMessage", &body).await?;
            Ok(())
        })
    }

    fn dequeue(&self) -> BoxFuture<'_, Result<Option<BuildJob>, ApiError>> {
        Box::pin(async move {
            let body = serde_json::json!({
                "QueueUrl": self.queue_url,
                "MaxNumberOfMessages": 1,
                "WaitTimeSeconds": 5,
            })
            .to_string();

            let json = self
                .send_sqs_json("AmazonSQS.ReceiveMessage", &body)
                .await?;
            let Some(msg) = json
                .get("Messages")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.first())
            else {
                return Ok(None);
            };

            let msg_body = msg.get("Body").and_then(|v| v.as_str()).ok_or_else(|| {
                ApiError::Internal("SQS build message has empty body".to_string())
            })?;

            let mut job: BuildJob = serde_json::from_str(msg_body).map_err(|err| {
                ApiError::Internal(format!("Failed to deserialize SQS build job: {err}"))
            })?;
            job.receipt_handle = msg
                .get("ReceiptHandle")
                .and_then(|v| v.as_str())
                .map(str::to_string);

            Ok(Some(job))
        })
    }

    fn ack(&self, job: &BuildJob) -> BoxFuture<'_, Result<(), ApiError>> {
        let receipt_handle = job.receipt_handle.clone();
        Box::pin(async move {
            let Some(handle) = receipt_handle else {
                return Ok(());
            };

            let body = serde_json::json!({
                "QueueUrl": self.queue_url,
                "ReceiptHandle": handle,
            })
            .to_string();

            self.send_sqs_json("AmazonSQS.DeleteMessage", &body).await?;
            Ok(())
        })
    }
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn parse_region_from_sqs_url(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let host = parsed.host_str()?;
    let mut parts = host.split('.');
    if parts.next() == Some("sqs") {
        return parts.next().map(str::to_string);
    }
    None
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Result<Vec<u8>, ApiError> {
    let mut mac = HmacSha256::new_from_slice(key)
        .map_err(|err| ApiError::Internal(format!("SigV4 HMAC initialization failed: {err}")))?;
    mac.update(data);
    Ok(mac.finalize().into_bytes().to_vec())
}
