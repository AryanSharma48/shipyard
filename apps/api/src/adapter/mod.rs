pub mod ecs;
pub mod mock;

use crate::error::ApiError;
use crate::models::Deployment;
use crate::store::BoxFuture;
use uuid::Uuid;

pub use ecs::{EcsConfig, EcsFargateRuntimeAdapter};
pub use mock::MockRuntimeAdapter;

pub trait RuntimeAdapter: Send + Sync {
    /// Deploys a release and optionally returns its live HTTPS target URL.
    fn deploy(&self, deployment: &Deployment) -> BoxFuture<'_, Result<Option<String>, ApiError>>;
    fn check_health(&self, deployment: &Deployment) -> BoxFuture<'_, Result<bool, ApiError>>;
    fn rollback(
        &self,
        _failed_deployment: &Deployment,
        _previous_healthy: Option<&Deployment>,
    ) -> BoxFuture<'_, Result<(), ApiError>> {
        Box::pin(async { Ok(()) })
    }

    /// Resolves the live container URL for `(project_id, environment)`, waking it if scaled to 0.
    fn resolve_upstream(
        &self,
        _project_id: Uuid,
        _environment: &str,
    ) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
        Box::pin(async { Ok(None) })
    }

    /// Returns true if `(project_id, environment)` currently has an awake running container.
    fn is_awake(&self, _project_id: Uuid, _environment: &str) -> BoxFuture<'_, bool> {
        Box::pin(async { false })
    }

    /// Scales down services that exceeded the idle timeout and returns the count put to sleep.
    fn sleep_idle_services(&self) -> BoxFuture<'_, Result<usize, ApiError>> {
        Box::pin(async { Ok(0) })
    }

    /// Scales all active running services to 0 (used during graceful control-plane shutdown).
    fn sleep_all_services(&self) -> BoxFuture<'_, Result<usize, ApiError>> {
        Box::pin(async { Ok(0) })
    }

    /// Re-registers active running services into the idle tracker after an unclean restart.
    fn sync_running_services(&self) -> BoxFuture<'_, Result<usize, ApiError>> {
        Box::pin(async { Ok(0) })
    }

    /// Tags a verified healthy deployment's image as active and prunes stale historical images.
    fn promote_release(&self, _deployment: &Deployment) -> BoxFuture<'_, Result<(), ApiError>> {
        Box::pin(async { Ok(()) })
    }

    /// Marks an upgraded streaming/WebSocket connection open so idle scale-to-zero does not sleep it.
    fn on_connection_open(&self, _project_id: Uuid, _environment: &str) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    /// Marks an upgraded streaming/WebSocket connection closed and refreshes its idle timer.
    fn on_connection_close(&self, _project_id: Uuid, _environment: &str) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}
