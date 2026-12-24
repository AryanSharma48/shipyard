use crate::AppState;
use crate::error::ApiError;
use crate::models::{
    Build, BuildStatus, BuildTarget, GitHubInstallationEvent, GitHubInstallationRepositoriesEvent,
    GitHubPushEvent, ProjectMode,
};
use crate::store::normalize_repo_full_name;
use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use chrono::Utc;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use uuid::Uuid;

type HmacSha256 = Hmac<Sha256>;

pub fn verify_signature(
    secret: &[u8],
    body: &[u8],
    signature_header: Option<&str>,
) -> Result<(), ApiError> {
    let header_val = signature_header
        .ok_or_else(|| ApiError::Unauthorized("Missing X-Hub-Signature-256 header".to_string()))?;

    let hex_sig = header_val
        .strip_prefix("sha256=")
        .ok_or_else(|| ApiError::Unauthorized("Invalid signature format".to_string()))?;

    let decoded_sig = hex::decode(hex_sig)
        .map_err(|_| ApiError::Unauthorized("Invalid hex signature".to_string()))?;

    if secret.is_empty() {
        return Err(ApiError::Unauthorized(
            "Webhook secret is not configured".to_string(),
        ));
    }

    let mut mac = HmacSha256::new_from_slice(secret)
        .map_err(|_| ApiError::Internal("HMAC initialization failed".to_string()))?;
    mac.update(body);

    mac.verify_slice(&decoded_sig)
        .map_err(|_| ApiError::Unauthorized("Invalid webhook signature".to_string()))
}

pub async fn handle_github_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    // 1. Verify cryptographic signature
    let sig_header = headers
        .get("x-hub-signature-256")
        .and_then(|h| h.to_str().ok());
    verify_signature(state.webhook_secret.as_bytes(), &body, sig_header)?;

    // 2. Atomically claim the delivery (idempotency)
    let delivery_id = headers
        .get("x-github-delivery")
        .and_then(|h| h.to_str().ok())
        .map(str::to_string);
    if let Some(id) = &delivery_id
        && !state.store.claim_delivery(id).await?
    {
        return Ok((
            StatusCode::OK,
            Json(serde_json::json!({ "status": "already_processed" })),
        ));
    }

    // 3. Process; release the claim on failure so a GitHub retry is not dropped.
    let event_type = headers
        .get("x-github-event")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("unknown");
    let result = process_event(&state, event_type, &body, delivery_id.as_deref()).await;
    if result.is_err()
        && let Some(id) = &delivery_id
    {
        let _ = state.store.release_delivery(id).await;
    }
    result
}

async fn process_event(
    state: &AppState,
    event_type: &str,
    body: &[u8],
    delivery_id: Option<&str>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    match event_type {
        "ping" => Ok((
            StatusCode::OK,
            Json(serde_json::json!({ "status": "pong" })),
        )),
        "push" => {
            let push_event: GitHubPushEvent = serde_json::from_slice(body).map_err(|err| {
                ApiError::BadRequest(format!("Failed to parse push event: {err}"))
            })?;

            if push_event.is_branch_deletion() {
                return Ok((
                    StatusCode::OK,
                    Json(serde_json::json!({ "status": "ignored_branch_deletion" })),
                ));
            }

            // Resolve matching project by repo full name or URL
            let project = match state
                .store
                .find_project_by_repo(&push_event.repository.full_name)
                .await?
            {
                Some(p) => p,
                None => {
                    return Ok((
                        StatusCode::OK,
                        Json(serde_json::json!({ "status": "ignored_untracked_repo" })),
                    ));
                }
            };

            // GitHub push payloads omit installation.account, so only enforce account ownership
            // when linking a new installation ID or when account metadata is present.
            if let Some(inst) = &push_event.installation {
                let already_linked = project.github_installation_id == Some(inst.id);
                let owner_verified =
                    installation_matches_project_owner(project.owner_github_id, inst);
                if !already_linked && owner_verified {
                    if let Err(err) = state
                        .store
                        .set_project_github_installation(project.id, Some(inst.id))
                        .await
                    {
                        eprintln!(
                            "Warning: failed to sync github_installation_id for project {}: {err}",
                            project.id
                        );
                    }
                } else if !already_linked && inst.account.is_some() && !owner_verified {
                    return Ok((
                        StatusCode::OK,
                        Json(
                            serde_json::json!({ "status": "ignored_installation_owner_mismatch" }),
                        ),
                    ));
                }
            }

            // Filter for default or target branch
            if project.default_branch != push_event.branch_name() {
                return Ok((
                    StatusCode::OK,
                    Json(serde_json::json!({ "status": "ignored_non_default_branch" })),
                ));
            }

            let now = Utc::now();
            let pushed_repo = normalize_repo_full_name(&push_event.repository.full_name);
            let backend_repo = normalize_repo_full_name(&project.repo_url);
            let separate_frontend_repo = project
                .frontend_repo_url
                .as_deref()
                .map(normalize_repo_full_name)
                .filter(|f| f != &backend_repo);

            // Decide which build target(s) this push should enqueue.
            let targets: Vec<BuildTarget> = match project.project_mode {
                ProjectMode::Static => vec![BuildTarget::Frontend],
                ProjectMode::Backend => vec![BuildTarget::Backend],
                ProjectMode::Fullstack => match separate_frontend_repo {
                    Some(ref frontend_repo) if pushed_repo == *frontend_repo => {
                        vec![BuildTarget::Frontend]
                    }
                    Some(_) => vec![BuildTarget::Backend],
                    None => vec![BuildTarget::Frontend, BuildTarget::Backend],
                },
            };

            let mut queued_ids = Vec::with_capacity(targets.len());
            for target in targets {
                // Skip targets already created and enqueued on an earlier attempt of this delivery.
                let existing = if let Some(did) = delivery_id {
                    state
                        .store
                        .find_build_by_delivery_target(project.id, did, target)
                        .await?
                } else {
                    None
                };

                let (repo_url, root_dir, build_output_dir) = match target {
                    BuildTarget::Frontend => (
                        project.effective_frontend_repo_url().to_string(),
                        project.effective_frontend_root_dir().map(str::to_string),
                        project.frontend_build_output.clone(),
                    ),
                    BuildTarget::Backend => (
                        project.repo_url.clone(),
                        project.effective_backend_root_dir().map(str::to_string),
                        None,
                    ),
                };

                if let Some(existing) = existing {
                    queued_ids.push(existing.id);
                    continue;
                }

                let created = state
                    .store
                    .create_build(Build {
                        id: Uuid::new_v4(),
                        project_id: project.id,
                        commit_sha: push_event.after.clone(),
                        branch: push_event.branch_name().to_string(),
                        status: BuildStatus::Queued,
                        build_target: target,
                        image_digest: None,
                        artifact_prefix: None,
                        delivery_id: delivery_id.map(str::to_string),
                        created_at: now,
                        started_at: None,
                        finished_at: None,
                        failure_reason: None,
                    })
                    .await?;

                let job = crate::queue::BuildJob::new(
                    created.id,
                    project.id,
                    created.commit_sha.clone(),
                    created.branch.clone(),
                    repo_url,
                )
                .with_root_dir(root_dir)
                .with_target(target)
                .with_build_output_dir(build_output_dir);
                if let Err(err) = state.queue.enqueue(job).await {
                    // Mark cancelled so a delivery retry re-enqueues only this target without
                    // leaving an orphaned queued row or duplicating earlier succeeded targets.
                    let _ = state
                        .store
                        .update_build_status(
                            created.id,
                            BuildStatus::Cancelled,
                            None,
                            Some(format!("Failed to enqueue build job: {err}")),
                        )
                        .await;
                    return Err(err);
                }
                queued_ids.push(created.id);
            }

            Ok((
                StatusCode::ACCEPTED,
                Json(serde_json::json!({
                    "status": "queued",
                    "build_id": queued_ids[0],
                    "build_ids": queued_ids,
                    "commit_sha": push_event.after
                })),
            ))
        }
        "installation" => {
            let event: GitHubInstallationEvent = serde_json::from_slice(body).map_err(|err| {
                ApiError::BadRequest(format!("Failed to parse installation event: {err}"))
            })?;

            match event.action.as_str() {
                "deleted" | "suspend" => {
                    state
                        .store
                        .clear_github_installation(event.installation.id)
                        .await?;
                }
                "created" | "unsuspend" => {
                    for repo in &event.repositories {
                        if let Some(project) =
                            state.store.find_project_by_repo(&repo.full_name).await?
                            && installation_matches_project_owner(
                                project.owner_github_id,
                                &event.installation,
                            )
                        {
                            state
                                .store
                                .set_project_github_installation(
                                    project.id,
                                    Some(event.installation.id),
                                )
                                .await?;
                        }
                    }
                }
                _ => {}
            }

            Ok((
                StatusCode::OK,
                Json(serde_json::json!({
                    "status": "installation_synced",
                    "action": event.action
                })),
            ))
        }
        "installation_repositories" => {
            let event: GitHubInstallationRepositoriesEvent =
                serde_json::from_slice(body).map_err(|err| {
                    ApiError::BadRequest(format!(
                        "Failed to parse installation_repositories event: {err}"
                    ))
                })?;

            for repo in &event.repositories_added {
                if let Some(project) = state.store.find_project_by_repo(&repo.full_name).await?
                    && installation_matches_project_owner(
                        project.owner_github_id,
                        &event.installation,
                    )
                {
                    state
                        .store
                        .set_project_github_installation(project.id, Some(event.installation.id))
                        .await?;
                }
            }
            for repo in &event.repositories_removed {
                if let Some(project) = state.store.find_project_by_repo(&repo.full_name).await?
                    && project.github_installation_id == Some(event.installation.id)
                {
                    state
                        .store
                        .set_project_github_installation(project.id, None)
                        .await?;
                }
            }

            Ok((
                StatusCode::OK,
                Json(serde_json::json!({
                    "status": "installation_repositories_synced",
                    "action": event.action
                })),
            ))
        }
        _ => Ok((
            StatusCode::OK,
            Json(serde_json::json!({ "status": "ignored_unhandled_event" })),
        )),
    }
}

fn installation_matches_project_owner(
    owner_github_id: Option<i64>,
    installation: &crate::models::GitHubInstallation,
) -> bool {
    match owner_github_id {
        None => true,
        Some(owner_id) => installation
            .account
            .as_ref()
            .is_some_and(|acc| acc.id == owner_id),
    }
}

#[cfg(test)]
mod tests {
    use super::{installation_matches_project_owner, verify_signature};
    use crate::models::GitHubInstallation;
    use crate::models::build::GitHubInstallationAccount;

    #[test]
    fn rejects_empty_webhook_secret() {
        let err = verify_signature(b"", b"{}", Some("sha256=00")).unwrap_err();
        assert!(matches!(err, crate::error::ApiError::Unauthorized(_)));
    }

    #[test]
    fn installation_owner_check_blocks_mismatched_or_missing_account() {
        let inst = GitHubInstallation {
            id: 42,
            account: Some(GitHubInstallationAccount { id: 100 }),
        };
        assert!(installation_matches_project_owner(Some(100), &inst));
        assert!(!installation_matches_project_owner(Some(200), &inst));

        let no_acc = GitHubInstallation {
            id: 42,
            account: None,
        };
        assert!(!installation_matches_project_owner(Some(100), &no_acc));
        assert!(installation_matches_project_owner(None, &no_acc));
    }
}
