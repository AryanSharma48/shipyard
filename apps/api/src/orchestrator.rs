use crate::adapter::RuntimeAdapter;
use crate::aws::{default_http_client, non_empty_env};
use crate::builder::parse_github_owner_repo;
use crate::cloudflare::{CloudflareKvClient, EdgeRouteRecord};
use crate::error::ApiError;
use crate::eval_runner::{self, EvalConfig};
use crate::github_app::GitHubAppClient;
use crate::models::{Deployment, DeploymentStatus, EvalStatus, Project, ProjectMode, TargetType};
use crate::store::ProjectStore;
use chrono::Utc;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Default)]
pub struct DeployOptions<'a> {
    pub target_type: Option<TargetType>,
    pub build_id: Option<Uuid>,
    pub environment: Option<&'a str>,
    pub frontend_deploy_prefix: Option<String>,
    pub skip_backend_deploy: bool,
    pub cf_kv: Option<&'a CloudflareKvClient>,
    pub github_api_base: Option<&'a str>,
    pub github_app: Option<&'a GitHubAppClient>,
    pub eval_config_override: Option<&'a EvalConfig>,
}

enum EvalGateDecision {
    Continue,
    Blocked(String),
}

/// Resolves the backend proxy URL stored in Cloudflare KV for a project's live backend.
/// Prefers `{SHIPYARD_PUBLIC_BASE_URL}/apps/{project_id}` so edge traffic proxies through the
/// control plane (preserving wake-on-request and avoiding subdomain proxy loops).
pub fn resolve_edge_backend_url(project: &Project, deployment: &Deployment) -> Option<String> {
    resolve_edge_backend_url_with_env(
        project,
        deployment,
        non_empty_env("SHIPYARD_PUBLIC_BASE_URL").as_deref(),
        non_empty_env("SHIPYARD_APP_DOMAIN").as_deref(),
    )
}

pub fn resolve_edge_backend_url_with_env(
    project: &Project,
    deployment: &Deployment,
    public_base_url: Option<&str>,
    app_domain: Option<&str>,
) -> Option<String> {
    if project.project_mode == ProjectMode::Static {
        return None;
    }
    let has_backend = deployment.build_id.is_some()
        || deployment
            .target_url
            .as_deref()
            .is_some_and(|u| !u.trim().is_empty());
    if !has_backend {
        return None;
    }

    if let Some(public_base) = public_base_url.map(str::trim).filter(|s| !s.is_empty()) {
        let base = public_base.trim_end_matches('/');
        return Some(format!("{base}/apps/{}", project.id));
    }

    let target = deployment
        .target_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())?;

    // Never write an edge-worker subdomain URL back into KV as backend_url (causes proxy loops).
    if let Some(domain) = app_domain.and_then(crate::adapter::ecs::normalize_app_domain)
        && let Ok(parsed) = reqwest::Url::parse(target)
        && let Some(host) = parsed.host_str()
    {
        let host_lower = host.to_ascii_lowercase();
        if host_lower == domain || host_lower.ends_with(&format!(".{domain}")) {
            return None;
        }
    }

    Some(target.to_string())
}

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
    execute_deployment_with_options(
        store,
        adapter,
        project_id,
        commit_sha,
        DeployOptions {
            target_type,
            build_id,
            environment,
            ..Default::default()
        },
    )
    .await
}

pub async fn execute_deployment_with_options(
    store: &Arc<dyn ProjectStore>,
    adapter: &Arc<dyn RuntimeAdapter>,
    project_id: Uuid,
    commit_sha: &str,
    opts: DeployOptions<'_>,
) -> Result<Deployment, ApiError> {
    if let Some(bid) = opts.build_id {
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

    let env_name = opts
        .environment
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .unwrap_or("production")
        .to_string();

    let project = store.get_project(project_id).await?;
    let previous_healthy = store.find_healthy_deployment(project_id, &env_name).await?;

    let skip_backend = opts.skip_backend_deploy
        || project
            .as_ref()
            .is_some_and(|p| p.project_mode == ProjectMode::Static);

    // Read existing live KV route only when needed to preserve the untouched half of a fullstack deploy.
    let needs_existing_kv_route = env_name == "production"
        && project
            .as_ref()
            .is_some_and(|p| p.project_mode == ProjectMode::Fullstack)
        && (skip_backend
            || (opts.frontend_deploy_prefix.is_none()
                && previous_healthy
                    .as_ref()
                    .and_then(|d| d.frontend_deploy_prefix.as_ref())
                    .is_none()));

    let existing_kv_route = if needs_existing_kv_route
        && let (Some(kv), Some(proj)) = (opts.cf_kv, project.as_ref())
        && let Some(sub) = proj.effective_subdomain()
    {
        kv.get_route(&sub).await?
    } else {
        None
    };

    let effective_frontend_prefix = opts.frontend_deploy_prefix.clone().or_else(|| {
        if project
            .as_ref()
            .is_some_and(|p| p.project_mode == ProjectMode::Fullstack)
        {
            previous_healthy
                .as_ref()
                .and_then(|d| d.frontend_deploy_prefix.clone())
                .or_else(|| {
                    existing_kv_route
                        .as_ref()
                        .and_then(|r| r.active_deploy.clone())
                })
        } else {
            None
        }
    });

    // Frontend-only or static deploy: upload is already in R2, flip KV without restarting Fargate.
    if skip_backend {
        let is_fullstack = project
            .as_ref()
            .is_some_and(|p| p.project_mode == ProjectMode::Fullstack);
        let preserved_build_id = if is_fullstack {
            opts.build_id
                .or_else(|| previous_healthy.as_ref().and_then(|d| d.build_id))
        } else {
            opts.build_id
        };
        let preserved_target_url = if is_fullstack {
            previous_healthy
                .as_ref()
                .and_then(|d| d.target_url.clone())
                .or_else(|| {
                    existing_kv_route
                        .as_ref()
                        .and_then(|r| r.backend_url.clone())
                })
        } else {
            None
        };

        let now = Utc::now();
        let saved = store
            .create_deployment(Deployment {
                id: Uuid::new_v4(),
                project_id,
                build_id: preserved_build_id,
                environment: env_name.clone(),
                commit_sha: commit_sha.trim().to_string(),
                target_type: opts.target_type.unwrap_or_default(),
                status: DeploymentStatus::Queued,
                target_url: preserved_target_url,
                frontend_deploy_prefix: effective_frontend_prefix.clone(),
                created_at: now,
                started_at: None,
                finished_at: None,
                failure_reason: None,
                eval_status: None,
                eval_pass_rate: None,
                eval_summary: None,
            })
            .await?;

        let _deploying = match store
            .update_deployment_status(saved.id, DeploymentStatus::Deploying, None)
            .await
        {
            Ok(dep) => dep,
            Err(err) => return Err(fail_on_db_error(store, saved.id, err).await),
        };
        let verifying = match store
            .update_deployment_status(saved.id, DeploymentStatus::Verifying, None)
            .await
        {
            Ok(dep) => dep,
            Err(err) => return Err(fail_on_db_error(store, saved.id, err).await),
        };

        if env_name == "production"
            && let (Some(kv), Some(proj)) = (opts.cf_kv, project.as_ref())
        {
            let backend_url = if proj.project_mode == ProjectMode::Fullstack {
                existing_kv_route
                    .as_ref()
                    .and_then(|r| r.backend_url.clone())
                    .or_else(|| resolve_edge_backend_url(proj, &verifying))
            } else {
                None
            };
            if let Err(err) = flip_kv_route(kv, proj, effective_frontend_prefix, backend_url).await
            {
                let failed = store
                    .update_deployment_status(
                        saved.id,
                        DeploymentStatus::Failed,
                        Some(format!("Cloudflare KV route update failed: {err}")),
                    )
                    .await?;
                return Ok(failed);
            }
        }

        let healthy = match store
            .update_deployment_status(saved.id, DeploymentStatus::Healthy, None)
            .await
        {
            Ok(dep) => dep,
            Err(err) => return Err(fail_on_db_error(store, saved.id, err).await),
        };
        return Ok(healthy);
    }

    // 2. Initialize Queued deployment record
    let now = Utc::now();
    let deployment = Deployment {
        id: Uuid::new_v4(),
        project_id,
        build_id: opts.build_id,
        environment: env_name.clone(),
        commit_sha: commit_sha.trim().to_string(),
        target_type: opts.target_type.unwrap_or_default(),
        status: DeploymentStatus::Queued,
        target_url: None,
        frontend_deploy_prefix: effective_frontend_prefix.clone(),
        created_at: now,
        started_at: None,
        finished_at: None,
        failure_reason: None,
        eval_status: None,
        eval_pass_rate: None,
        eval_summary: None,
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
                project.as_ref(),
                opts.cf_kv,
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
            if let EvalGateDecision::Blocked(reason) = evaluate_eval_gate(
                store,
                project.as_ref(),
                &verifying,
                &env_name,
                adapter,
                &opts,
            )
            .await
            {
                return handle_failure_and_auto_rollback(
                    store,
                    adapter,
                    saved.id,
                    reason,
                    previous_healthy.as_ref(),
                    project.as_ref(),
                    opts.cf_kv,
                )
                .await;
            }

            // Flip the single KV pointer only after backend /health and eval gates pass.
            if env_name == "production"
                && let (Some(kv), Some(proj)) = (opts.cf_kv, project.as_ref())
            {
                let active_deploy = (proj.project_mode == ProjectMode::Fullstack)
                    .then(|| effective_frontend_prefix.clone())
                    .flatten();
                let backend_url = resolve_edge_backend_url(proj, &verifying);
                if let Err(err) = flip_kv_route(kv, proj, active_deploy, backend_url).await {
                    return handle_failure_and_auto_rollback(
                        store,
                        adapter,
                        saved.id,
                        format!("Cloudflare KV route update failed: {err}"),
                        previous_healthy.as_ref(),
                        project.as_ref(),
                        opts.cf_kv,
                    )
                    .await;
                }
            }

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
                project.as_ref(),
                opts.cf_kv,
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
                project.as_ref(),
                opts.cf_kv,
            )
            .await
        }
    }
}

/// Rolls back a deployment:
/// - `Superseded`: redeploys that release's existing build/commit + frontend prefix together.
/// - `Failed`: transitions `RollingBack -> RolledBack`, restoring the prior healthy release.
pub async fn execute_rollback(
    store: &Arc<dyn ProjectStore>,
    adapter: &Arc<dyn RuntimeAdapter>,
    deployment: Deployment,
) -> Result<Deployment, ApiError> {
    execute_rollback_with_kv(store, adapter, deployment, None, None, None).await
}

pub async fn execute_rollback_with_kv(
    store: &Arc<dyn ProjectStore>,
    adapter: &Arc<dyn RuntimeAdapter>,
    deployment: Deployment,
    cf_kv: Option<&CloudflareKvClient>,
    github_api_base: Option<&str>,
    github_app: Option<&GitHubAppClient>,
) -> Result<Deployment, ApiError> {
    let project = store.get_project(deployment.project_id).await?;

    match deployment.status {
        DeploymentStatus::Superseded => {
            let current_healthy = store
                .find_healthy_deployment(deployment.project_id, &deployment.environment)
                .await?;
            let skip_backend_deploy = match project.as_ref().map(|p| p.project_mode) {
                Some(ProjectMode::Static) => true,
                Some(ProjectMode::Fullstack) => {
                    deployment.build_id.is_none()
                        || deployment.build_id == current_healthy.as_ref().and_then(|d| d.build_id)
                }
                _ => false,
            };

            execute_deployment_with_options(
                store,
                adapter,
                deployment.project_id,
                &deployment.commit_sha,
                DeployOptions {
                    target_type: Some(deployment.target_type),
                    build_id: deployment.build_id,
                    environment: Some(&deployment.environment),
                    frontend_deploy_prefix: deployment.frontend_deploy_prefix,
                    skip_backend_deploy,
                    cf_kv,
                    github_api_base,
                    github_app,
                    ..Default::default()
                },
            )
            .await
        }
        DeploymentStatus::Failed => {
            let deployment_id = deployment.id;
            let previous_healthy = store
                .find_healthy_deployment(deployment.project_id, &deployment.environment)
                .await?
                .filter(|d| d.id != deployment_id);

            rollback_deployment_internal(
                store,
                adapter,
                deployment_id,
                previous_healthy.as_ref(),
                project.as_ref(),
                cf_kv,
            )
            .await
        }
        other => Err(ApiError::Conflict(format!(
            "Cannot rollback deployment '{}' from status '{other:?}'",
            deployment.id
        ))),
    }
}

async fn evaluate_eval_gate(
    store: &Arc<dyn ProjectStore>,
    project: Option<&Project>,
    deployment: &Deployment,
    env_name: &str,
    adapter: &Arc<dyn RuntimeAdapter>,
    opts: &DeployOptions<'_>,
) -> EvalGateDecision {
    if let Some(project) = project
        && !project.eval_gate_enabled
    {
        return EvalGateDecision::Continue;
    }

    let http = default_http_client();

    let config = if let Some(override_config) = opts.eval_config_override {
        override_config.clone()
    } else {
        let Some(project) = project else {
            return EvalGateDecision::Continue;
        };
        let Some(api_base) = opts.github_api_base else {
            return EvalGateDecision::Continue;
        };
        let Ok((owner, repo)) = parse_github_owner_repo(&project.repo_url) else {
            return EvalGateDecision::Continue;
        };

        let access_token = if let Some(app) = opts.github_app {
            match app
                .token_for_repo(
                    &owner,
                    &repo,
                    project.github_installation_id,
                    project.owner_github_id,
                )
                .await
            {
                Ok(Some((_, token))) => Some(token),
                Ok(None) => None,
                Err(err) => {
                    let message = format!(
                        "GitHub App token mint failed while fetching {} for {owner}/{repo}: {err}",
                        eval_runner::EVAL_CONFIG_FILENAME
                    );
                    persist_eval_error(store, deployment.id, &message).await;
                    return EvalGateDecision::Blocked(format!("Eval gate error: {message}"));
                }
            }
        } else {
            None
        };

        match eval_runner::fetch_repo_eval_config(
            &http,
            api_base,
            access_token.as_deref(),
            &owner,
            &repo,
            &deployment.commit_sha,
            project.effective_backend_root_dir(),
        )
        .await
        {
            Ok(Some(config)) => config,
            Ok(None) => {
                if access_token.is_none() && opts.github_app.is_some() {
                    match eval_runner::github_repo_readable(&http, api_base, &owner, &repo).await {
                        Ok(true) => {}
                        Ok(false) => {
                            let message = format!(
                                "GitHub repository {owner}/{repo} is not readable while checking for {}",
                                eval_runner::EVAL_CONFIG_FILENAME
                            );
                            persist_eval_error(store, deployment.id, &message).await;
                            return EvalGateDecision::Blocked(format!(
                                "Eval gate error: {message}"
                            ));
                        }
                        Err(err) => {
                            persist_eval_error(store, deployment.id, &err.to_string()).await;
                            return EvalGateDecision::Blocked(format!("Eval gate error: {err}"));
                        }
                    }
                }
                return EvalGateDecision::Continue;
            }
            Err(err) => {
                persist_eval_error(store, deployment.id, &err.to_string()).await;
                return EvalGateDecision::Blocked(format!("Eval gate error: {err}"));
            }
        }
    };

    let base_url = match adapter
        .resolve_upstream(deployment.project_id, env_name)
        .await
    {
        Ok(Some(url)) => url,
        Ok(None) => {
            let message =
                "could not resolve a candidate upstream URL for the eval gate".to_string();
            persist_eval_error(store, deployment.id, &message).await;
            return EvalGateDecision::Blocked(format!("Eval gate error: {message}"));
        }
        Err(err) => {
            let message =
                format!("failed to resolve candidate upstream URL for the eval gate: {err}");
            persist_eval_error(store, deployment.id, &message).await;
            return EvalGateDecision::Blocked(format!("Eval gate error: {message}"));
        }
    };

    let project_env: std::collections::BTreeMap<String, String> = if config.uses_judge() {
        match store.list_env_vars(deployment.project_id, env_name).await {
            Ok(vars) => vars.into_iter().map(|v| (v.key, v.value)).collect(),
            Err(err) => {
                let message = format!("failed to load project env vars for eval judge: {err}");
                persist_eval_error(store, deployment.id, &message).await;
                return EvalGateDecision::Blocked(format!("Eval gate error: {message}"));
            }
        }
    } else {
        std::collections::BTreeMap::new()
    };

    let outcome =
        match eval_runner::run_evals_with_env(&config, &base_url, &http, &project_env).await {
            Ok(outcome) => outcome,
            Err(err) => {
                persist_eval_error(store, deployment.id, &err.to_string()).await;
                return EvalGateDecision::Blocked(format!("Eval gate error: {err}"));
            }
        };
    let summary_json = serde_json::to_value(&outcome.summary).ok();
    if let Err(err) = store
        .set_deployment_eval_result(
            deployment.id,
            outcome.status,
            Some(outcome.pass_rate),
            summary_json,
        )
        .await
    {
        return EvalGateDecision::Blocked(format!(
            "Eval gate error: failed to persist eval result: {err}"
        ));
    }

    if outcome.status == EvalStatus::Passed {
        EvalGateDecision::Continue
    } else {
        EvalGateDecision::Blocked(eval_runner::gate_failure_reason(&outcome.summary))
    }
}

async fn persist_eval_error(store: &Arc<dyn ProjectStore>, deployment_id: Uuid, message: &str) {
    if let Err(err) = store
        .set_deployment_eval_result(
            deployment_id,
            EvalStatus::Error,
            None,
            Some(serde_json::json!({ "error": message })),
        )
        .await
    {
        eprintln!(
            "Warning: failed to persist eval gate error for deployment '{deployment_id}': {err}"
        );
    }
}

async fn flip_kv_route(
    kv: &CloudflareKvClient,
    project: &Project,
    active_deploy: Option<String>,
    backend_url: Option<String>,
) -> Result<(), ApiError> {
    let Some(subdomain) = project.effective_subdomain() else {
        return Ok(());
    };
    let record = EdgeRouteRecord {
        project_id: project.id,
        mode: project.project_mode,
        active_deploy,
        backend_url,
        strip_api_prefix: project.strip_api_prefix,
        cache_enabled: project.edge_cache_enabled,
    };
    kv.put_route(&subdomain, &record).await
}

async fn handle_failure_and_auto_rollback(
    store: &Arc<dyn ProjectStore>,
    adapter: &Arc<dyn RuntimeAdapter>,
    deployment_id: Uuid,
    reason: String,
    previous_healthy: Option<&Deployment>,
    project: Option<&Project>,
    cf_kv: Option<&CloudflareKvClient>,
) -> Result<Deployment, ApiError> {
    let failed = store
        .update_deployment_status(deployment_id, DeploymentStatus::Failed, Some(reason))
        .await?;

    if previous_healthy.is_some() {
        rollback_deployment_internal(store, adapter, failed.id, previous_healthy, project, cf_kv)
            .await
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
    project: Option<&Project>,
    cf_kv: Option<&CloudflareKvClient>,
) -> Result<Deployment, ApiError> {
    let rolling_back = store
        .update_deployment_status(deployment_id, DeploymentStatus::RollingBack, None)
        .await?;

    match adapter.rollback(&rolling_back, previous_healthy).await {
        Ok(()) => {
            if let (Some(prev), Some(proj), Some(kv)) = (previous_healthy, project, cf_kv)
                && prev.environment == "production"
            {
                let mut skip_kv_flip = false;
                let active_deploy = match proj.project_mode {
                    ProjectMode::Static | ProjectMode::Fullstack => {
                        if let Some(prefix) = prev.frontend_deploy_prefix.clone() {
                            Some(prefix)
                        } else if let Some(sub) = proj.effective_subdomain() {
                            match kv.get_route(&sub).await {
                                Ok(route) => route.and_then(|r| r.active_deploy),
                                Err(err) => {
                                    eprintln!(
                                        "Warning: skipping KV rollback sync for '{}'; could not read live KV route: {err}",
                                        prev.id
                                    );
                                    skip_kv_flip = true;
                                    None
                                }
                            }
                        } else {
                            None
                        }
                    }
                    ProjectMode::Backend => None,
                };
                if !skip_kv_flip {
                    let backend_url = resolve_edge_backend_url(proj, prev);
                    if let Err(err) = flip_kv_route(kv, proj, active_deploy, backend_url).await {
                        eprintln!(
                            "Warning: failed to re-sync Cloudflare KV route during rollback to '{}': {err}",
                            prev.id
                        );
                    }
                }
            }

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
