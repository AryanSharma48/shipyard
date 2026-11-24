use crate::adapter::RuntimeAdapter;
use crate::error::ApiError;
use crate::models::Deployment;
use crate::store::BoxFuture;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct MockRuntimeAdapter {
    pub should_fail: AtomicBool,
    pub should_fail_health: AtomicBool,
}

impl Default for MockRuntimeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl MockRuntimeAdapter {
    pub fn new() -> Self {
        Self {
            should_fail: AtomicBool::new(false),
            should_fail_health: AtomicBool::new(false),
        }
    }

    pub fn with_failure() -> Self {
        Self {
            should_fail: AtomicBool::new(true),
            should_fail_health: AtomicBool::new(false),
        }
    }

    pub fn with_unhealthy() -> Self {
        Self {
            should_fail: AtomicBool::new(false),
            should_fail_health: AtomicBool::new(true),
        }
    }

    pub fn set_should_fail(&self, fail: bool) {
        self.should_fail.store(fail, Ordering::SeqCst);
    }

    pub fn set_should_fail_health(&self, fail: bool) {
        self.should_fail_health.store(fail, Ordering::SeqCst);
    }
}

impl RuntimeAdapter for MockRuntimeAdapter {
    fn deploy(&self, deployment: &Deployment) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
        let fails = self.should_fail.load(Ordering::SeqCst);
        let dep_id = deployment.id;
        let project_id = deployment.project_id;

        Box::pin(async move {
            if fails {
                Err(ApiError::Internal(format!(
                    "Mock adapter failed to deploy deployment '{dep_id}'"
                )))
            } else {
                Ok(Some(format!("https://{project_id}.mock.shipyard.local")))
            }
        })
    }

    fn check_health(&self, _deployment: &Deployment) -> BoxFuture<'_, Result<bool, ApiError>> {
        let unhealthy = self.should_fail.load(Ordering::SeqCst)
            || self.should_fail_health.load(Ordering::SeqCst);
        Box::pin(async move { Ok(!unhealthy) })
    }

    fn rollback(
        &self,
        _failed_deployment: &Deployment,
        _previous_healthy: Option<&Deployment>,
    ) -> BoxFuture<'_, Result<(), ApiError>> {
        Box::pin(async { Ok(()) })
    }
}
