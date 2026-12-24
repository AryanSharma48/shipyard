pub mod memory;
pub mod sqs;

use crate::error::ApiError;
use crate::models::BuildTarget;
use crate::store::BoxFuture;
use chrono::{DateTime, Utc};
pub use memory::MemoryJobQueue;
use serde::{Deserialize, Serialize};
pub use sqs::SqsJobQueue;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BuildJob {
    pub job_id: Uuid,
    pub build_id: Uuid,
    pub project_id: Uuid,
    pub commit_sha: String,
    pub branch: String,
    pub repo_url: String,
    #[serde(default)]
    pub root_dir: Option<String>,
    #[serde(default)]
    pub target: BuildTarget,
    #[serde(default)]
    pub build_output_dir: Option<String>,
    pub enqueued_at: DateTime<Utc>,
    #[serde(skip)]
    pub receipt_handle: Option<String>,
}

impl BuildJob {
    pub fn new(
        build_id: Uuid,
        project_id: Uuid,
        commit_sha: String,
        branch: String,
        repo_url: String,
    ) -> Self {
        Self {
            job_id: Uuid::new_v4(),
            build_id,
            project_id,
            commit_sha,
            branch,
            repo_url,
            root_dir: None,
            target: BuildTarget::Backend,
            build_output_dir: None,
            enqueued_at: Utc::now(),
            receipt_handle: None,
        }
    }

    pub fn with_root_dir(mut self, root_dir: Option<String>) -> Self {
        self.root_dir = root_dir;
        self
    }

    pub fn with_target(mut self, target: BuildTarget) -> Self {
        self.target = target;
        self
    }

    pub fn with_build_output_dir(mut self, build_output_dir: Option<String>) -> Self {
        self.build_output_dir = build_output_dir;
        self
    }
}

pub trait JobQueue: Send + Sync {
    fn enqueue(&self, job: BuildJob) -> BoxFuture<'_, Result<(), ApiError>>;
    fn dequeue(&self) -> BoxFuture<'_, Result<Option<BuildJob>, ApiError>>;
    fn ack(&self, _job: &BuildJob) -> BoxFuture<'_, Result<(), ApiError>> {
        Box::pin(async { Ok(()) })
    }
}
