use crate::AppState;
use crate::error::ApiError;
use crate::models::{
    Build, BuildStatus, GitHubInstallationEvent, GitHubInstallationRepositoriesEvent,
    GitHubPushEvent,
};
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
    let result = process_event(&state, event_type, &body).await;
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
            let build = Build {
                id: Uuid::new_v4(),
                project_id: project.id,
                commit_sha: push_event.after.clone(),
                branch: push_event.branch_name().to_string(),
                status: BuildStatus::Queued,
                image_digest: None,
                created_at: now,
                started_at: None,
                finished_at: None,
                failure_reason: None,
            };

            let created = state.store.create_build(build).await?;

            // Enqueue build job for background worker processing
            let job = crate::queue::BuildJob::new(
                created.id,
                project.id,
                created.commit_sha.clone(),
                created.branch.clone(),
                project.repo_url.clone(),
            )
            .with_root_dir(project.root_dir.clone());
            state.queue.enqueue(job).await?;

            Ok((
                StatusCode::ACCEPTED,
                Json(serde_json::json!({
                    "status": "queued",
                    "build_id": created.id,
                    "commit_sha": created.commit_sha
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
