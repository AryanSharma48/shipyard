use super::{BuildJob, JobQueue};
use crate::aws::{AwsCredentials, AwsSigV4Client};
use crate::error::ApiError;
use crate::store::BoxFuture;

/// AWS SQS queue implementation speaking the SQS JSON 1.0 protocol with SigV4 signing.
#[derive(Clone)]
pub struct SqsJobQueue {
    aws: AwsSigV4Client,
    queue_url: String,
}

impl SqsJobQueue {
    pub fn new(
        queue_url: impl Into<String>,
        region: impl Into<String>,
        access_key_id: impl Into<String>,
        secret_access_key: impl Into<String>,
        session_token: Option<String>,
    ) -> Self {
        let credentials =
            AwsCredentials::new(region, access_key_id, secret_access_key, session_token);
        Self {
            aws: AwsSigV4Client::new(credentials),
            queue_url: queue_url.into(),
        }
    }

    pub async fn from_env(queue_url: impl Into<String>) -> Self {
        let queue_url = queue_url.into();
        let fallback_region = parse_region_from_sqs_url(&queue_url);
        let credentials = AwsCredentials::from_env(fallback_region.as_deref());

        Self {
            aws: AwsSigV4Client::new(credentials),
            queue_url,
        }
    }

    async fn send_sqs_json(
        &self,
        target: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, ApiError> {
        self.aws
            .post_json_rpc(
                &self.queue_url,
                "sqs",
                "application/x-amz-json-1.0",
                target,
                body,
            )
            .await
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
            });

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
            });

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
            });

            self.send_sqs_json("AmazonSQS.DeleteMessage", &body).await?;
            Ok(())
        })
    }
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
