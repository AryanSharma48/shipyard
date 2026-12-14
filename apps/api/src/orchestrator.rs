use crate::adapter::RuntimeAdapter;
use crate::error::ApiError;
use crate::models::{Deployment, DeploymentStatus, TargetType};
use crate::store::ProjectStore;
use chrono::Utc;
use std::sync::Arc;
use uuid::Uuid;

/// Executes the end-to-end deployment lifecycle for a project commit.
///
/// State Machine:
/// Queued -> Deploying -> Verifying -> Healthy
/// Deploying / Verifying -> Failed (-> RollingBack -> RolledBack when a prior Healthy release exists)
pub async fn execute_deployment(
    store: &Arc<dyn ProjectStore>,
    adapter: &Arc<dyn RuntimeAdapter>,
    project_id: Uuid,
    commit_sha: &str,
    target_type: Option<TargetType>,
    build_id: Option<Uuid>,
    environment: Option<&str>,
) -> Result<Deployment, ApiError> {
    if let Some(bid) = build_id {
        let build = store
            .get_build(bid)
            .await?
            .ok_or_else(|| ApiError::NotFound(format!("Build with ID '{bid}' not found")))?;
        if build.project_id != project_id {
            return Err(ApiError::BadRequest(format!(
                "Build '{bid}' does not belong to project '{project_id}'"
            )));
        }
    }

    let env_name = environment
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .unwrap_or("production")
        .to_string();

    // Check if there is a previous Healthy release in this environment to revert to on failure
    let previous_healthy = store.find_healthy_deployment(project_id, &env_name).await?;

    // 2. Initialize Queued deployment record
    let now = Utc::now();
    let deployment = Deployment {
        id: Uuid::new_v4(),
        project_id,
        build_id,
        environment: env_name,
        commit_sha: commit_sha.trim().to_string(),
        target_type: target_type.unwrap_or_default(),
        status: DeploymentStatus::Queued,
        target_url: None,
        created_at: now,
        started_at: None,
        finished_at: None,
        failure_reason: None,
    };

    let saved = store.create_deployment(deployment).await?;

    // 3. Transition: Queued -> Deploying
    let deploying = match store
        .update_deployment_status(saved.id, DeploymentStatus::Deploying, None)
        .await
    {
        Ok(dep) => dep,
        Err(err) => return Err(fail_on_db_error(store, saved.id, err).await),
    };

    // 4. Trigger runtime adapter deploy and persist live target_url if returned
    let target_url = match adapter.deploy(&deploying).await {
        Ok(url) => url,
        Err(err) => {
            return handle_failure_and_auto_rollback(
                store,
                adapter,
                saved.id,
                err.to_string(),
                previous_healthy.as_ref(),
            )
            .await;
        }
    };

    if let Some(url) = target_url
        && let Err(err) = store.set_deployment_target_url(saved.id, url).await
    {
        return Err(fail_on_db_error(store, saved.id, err).await);
    }

    // 5. Transition: Deploying -> Verifying and run health gate
    let verifying = match store
        .update_deployment_status(saved.id, DeploymentStatus::Verifying, None)
        .await
    {
        Ok(dep) => dep,
        Err(err) => return Err(fail_on_db_error(store, saved.id, err).await),
    };

    match adapter.check_health(&verifying).await {
        Ok(true) => {
            let healthy = match store
                .update_deployment_status(saved.id, DeploymentStatus::Healthy, None)
                .await
            {
                Ok(dep) => dep,
                Err(err) => return Err(fail_on_db_error(store, saved.id, err).await),
            };
            if let Err(err) = adapter.promote_release(&healthy).await {
                eprintln!(
                    "Warning: failed to promote/prune ECR image for healthy deployment '{}': {err}",
                    healthy.id
                );
            }
            Ok(healthy)
        }
        Ok(false) => {
            let reason = format!(
                "Health check verification failed for deployment '{}'",
                saved.id
            );
            handle_failure_and_auto_rollback(
                store,
                adapter,
                saved.id,
                reason,
                previous_healthy.as_ref(),
            )
            .await
        }
        Err(err) => {
            let reason = format!("Health check error: {err}");
            handle_failure_and_auto_rollback(
                store,
                adapter,
                saved.id,
                reason,
                previous_healthy.as_ref(),
            )
            .await
        }
    }
}

/// Rolls back a deployment:
/// - `Superseded`: redeploys that release's existing build/commit as a new deployment.
/// - `Failed`: transitions `RollingBack -> RolledBack`, restoring the prior healthy release.
pub async fn execute_rollback(
    store: &Arc<dyn ProjectStore>,
    adapter: &Arc<dyn RuntimeAdapter>,
    deployment: Deployment,
) -> Result<Deployment, ApiError> {
    match deployment.status {
        DeploymentStatus::Superseded => {
            execute_deployment(
                store,
                adapter,
                deployment.project_id,
                &deployment.commit_sha,
                Some(deployment.target_type),
                deployment.build_id,
                Some(&deployment.environment),
            )
            .await
        }
        DeploymentStatus::Failed => {
            let deployment_id = deployment.id;
            let previous_healthy = store
                .find_healthy_deployment(deployment.project_id, &deployment.environment)
                .await?
                .filter(|d| d.id != deployment_id);

            rollback_deployment_internal(store, adapter, deployment_id, previous_healthy.as_ref())
                .await
        }
        other => Err(ApiError::Conflict(format!(
            "Cannot rollback deployment '{}' from status '{other:?}'",
            deployment.id
        ))),
    }
}

async fn handle_failure_and_auto_rollback(
    store: &Arc<dyn ProjectStore>,
    adapter: &Arc<dyn RuntimeAdapter>,
    deployment_id: Uuid,
    reason: String,
    previous_healthy: Option<&Deployment>,
) -> Result<Deployment, ApiError> {
    let failed = store
        .update_deployment_status(deployment_id, DeploymentStatus::Failed, Some(reason))
        .await?;

    if previous_healthy.is_some() {
        rollback_deployment_internal(store, adapter, failed.id, previous_healthy).await
    } else {
        // Allow the runtime adapter to scale down or clean up the unhealthy initial release.
        let _ = adapter.rollback(&failed, None).await;
        Ok(failed)
    }
}

async fn rollback_deployment_internal(
    store: &Arc<dyn ProjectStore>,
    adapter: &Arc<dyn RuntimeAdapter>,
    deployment_id: Uuid,
    previous_healthy: Option<&Deployment>,
) -> Result<Deployment, ApiError> {
    let rolling_back = store
        .update_deployment_status(deployment_id, DeploymentStatus::RollingBack, None)
        .await?;

    match adapter.rollback(&rolling_back, previous_healthy).await {
        Ok(()) => {
            let rolled_back = store
                .update_deployment_status(deployment_id, DeploymentStatus::RolledBack, None)
                .await?;
            Ok(rolled_back)
        }
        Err(err) => {
            let _ = store
                .update_deployment_status(
                    deployment_id,
                    DeploymentStatus::Failed,
                    Some(err.to_string()),
                )
                .await;
            Err(err)
        }
    }
}

async fn fail_on_db_error(
    store: &Arc<dyn ProjectStore>,
    deployment_id: Uuid,
    err: ApiError,
) -> ApiError {
    let _ = store
        .update_deployment_status(
            deployment_id,
            DeploymentStatus::Failed,
            Some(format!("Deployment interrupted by store error: {err}")),
        )
        .await;
    err
}
