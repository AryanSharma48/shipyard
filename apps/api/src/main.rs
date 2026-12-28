use shipyard_api::adapter::{EcsFargateRuntimeAdapter, RuntimeAdapter};
use shipyard_api::auth::OAuthConfig;
use shipyard_api::builder::{BuildWorker, CodeBuildContainerRunner};
use shipyard_api::cloudflare::{CloudflareKvClient, CloudflareKvConfig};
use shipyard_api::github_app::GitHubAppClient;
use shipyard_api::queue::SqsJobQueue;
use shipyard_api::store::PgProjectStore;
use shipyard_api::{AppState, create_app};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() {
    let _ = dotenvy::dotenv();

    let api_key = std::env::var("SHIPYARD_API_KEY").ok();
    let mut state = match std::env::var("DATABASE_URL") {
        Ok(db_url) if !db_url.trim().is_empty() => {
            let pg_store = PgProjectStore::connect(&db_url)
                .await
                .expect("Failed to connect to PostgreSQL");
            pg_store
                .run_migrations()
                .await
                .expect("Failed to run PostgreSQL migrations");
            println!("Connected to PostgreSQL and verified schema migrations");
            AppState::with_store(Arc::new(pg_store)).with_api_key(api_key)
        }
        _ => {
            println!("DATABASE_URL not set; starting with in-memory store");
            AppState::in_memory().with_api_key(api_key)
        }
    };

    let github_api_base = std::env::var("GITHUB_API_BASE")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "https://api.github.com".to_string());
    let github_app = GitHubAppClient::from_env(&github_api_base)
        .expect("Failed to configure GitHubAppClient")
        .map(Arc::new);
    if github_app.is_some() {
        println!("Configured GitHub App installation token authentication");
    }
    let cf_kv = CloudflareKvConfig::from_env().map(CloudflareKvClient::new);
    if cf_kv.is_some() {
        println!("Configured Cloudflare KV edge routing client");
    }
    let edge_internal_secret = std::env::var("EDGE_INTERNAL_SECRET").ok();
    let default_monthly_limit = match std::env::var("DEFAULT_MONTHLY_FARGATE_SECONDS_LIMIT") {
        Ok(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case("none")
                || trimmed.eq_ignore_ascii_case("unlimited")
                || trimmed == "0"
            {
                None
            } else {
                let parsed = trimmed
                    .parse::<i64>()
                    .ok()
                    .filter(|&v| v > 0)
                    .expect(
                        "DEFAULT_MONTHLY_FARGATE_SECONDS_LIMIT must be a positive integer or 'unlimited'",
                    );
                Some(parsed)
            }
        }
        Err(_) => Some(shipyard_api::models::DEFAULT_MONTHLY_FARGATE_SECONDS_LIMIT),
    };
    state = state
        .with_github_config(github_api_base)
        .with_github_app(github_app)
        .with_oauth_config(OAuthConfig::from_env())
        .with_cf_kv(cf_kv.clone())
        .with_edge_internal_secret(edge_internal_secret)
        .with_default_monthly_fargate_seconds_limit(default_monthly_limit)
        .with_edge_telemetry_flush_interval(
            shipyard_api::routes::telemetry::DEFAULT_TELEMETRY_FLUSH_INTERVAL,
        );

    if let Ok(queue_url) = std::env::var("SQS_QUEUE_URL")
        && !queue_url.trim().is_empty()
    {
        let sqs_queue = SqsJobQueue::from_env(queue_url.trim()).await;
        state = state.with_queue(Arc::new(sqs_queue));
        println!("Configured AWS SQS job queue");
    } else {
        println!("SQS_QUEUE_URL not set; using in-memory job queue");
    }

    let allow_unauthenticated = std::env::var("SHIPYARD_ALLOW_UNAUTHENTICATED")
        .is_ok_and(|v| v.trim().eq_ignore_ascii_case("true"));
    let webhook_secret = std::env::var("GITHUB_WEBHOOK_SECRET")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());

    if webhook_secret.is_none() && !allow_unauthenticated {
        panic!(
            "GITHUB_WEBHOOK_SECRET must be set to a non-empty value (or set SHIPYARD_ALLOW_UNAUTHENTICATED=true for local dev)"
        );
    }

    if state.api_key.is_none() && state.oauth.jwt_secret.is_none() {
        if !allow_unauthenticated {
            panic!(
                "At least one of SHIPYARD_API_KEY or JWT_SECRET must be set (or set SHIPYARD_ALLOW_UNAUTHENTICATED=true for local dev)"
            );
        }
        eprintln!(
            "Warning: SHIPYARD_API_KEY and JWT_SECRET are unset; control-plane endpoints are unauthenticated (SHIPYARD_ALLOW_UNAUTHENTICATED=true)"
        );
    }

    if let Some(secret) = webhook_secret {
        state.webhook_secret = secret;
    }

    let ecs_configured = [
        "ECR_REPOSITORY_URL",
        "ECS_CLUSTER_NAME",
        "ECS_TASK_EXECUTION_ROLE_ARN",
        "ECS_SUBNET_IDS",
        "ECS_SECURITY_GROUP_ID",
    ]
    .iter()
    .all(|key| std::env::var(key).is_ok_and(|v| !v.trim().is_empty()));

    match state
        .store
        .fail_stale_active_deployments("Control plane restarted while deployment was in progress")
        .await
    {
        Ok(count) if count > 0 => {
            println!("Recovered {count} stale in-progress deployment(s) on startup");
        }
        Ok(_) => {}
        Err(err) => {
            eprintln!("Warning: failed to recover stale deployments on startup: {err}");
        }
    }

    if ecs_configured {
        let ecs_adapter: Arc<dyn RuntimeAdapter> = Arc::new(
            EcsFargateRuntimeAdapter::from_env(state.store.clone())
                .expect("Failed to configure EcsFargateRuntimeAdapter"),
        );
        state = state.with_adapter(ecs_adapter.clone());
        println!("Configured AWS ECS Fargate Spot runtime adapter with 15-min idle scale-to-zero");

        tokio::spawn(async move {
            match tokio::time::timeout(Duration::from_secs(15), ecs_adapter.sync_running_services())
                .await
            {
                Ok(Ok(count)) if count > 0 => {
                    println!("Synced {count} running ECS service(s) into idle reaper");
                }
                Ok(Ok(_)) => {}
                Ok(Err(err)) => {
                    eprintln!("Startup ECS service sync error: {err}");
                }
                Err(_) => {
                    eprintln!("Startup ECS service sync timed out");
                }
            }

            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                match ecs_adapter.sleep_idle_services().await {
                    Ok(count) if count > 0 => {
                        println!("Scaled {count} idle ECS service(s) to 0");
                    }
                    Ok(_) => {}
                    Err(err) => {
                        eprintln!("Idle ECS reaper error: {err}");
                    }
                }
            }
        });
    } else {
        println!("ECS runtime env vars not fully set; using MockRuntimeAdapter");
    }

    let worker = if let Ok(ecr_url) = std::env::var("ECR_REPOSITORY_URL")
        && !ecr_url.trim().is_empty()
    {
        let runner = CodeBuildContainerRunner::from_env(ecr_url.trim())
            .expect("Failed to configure CodeBuildContainerRunner")
            .with_store(state.store.clone())
            .with_github_app(state.github_app.clone());
        println!("Configured AWS CodeBuild -> ECR container runner");
        BuildWorker::with_runner(
            state.store.clone(),
            state.queue.clone(),
            Some(state.adapter.clone()),
            Arc::new(runner),
        )
        .with_cf_kv(cf_kv.clone())
        .with_github_config(state.github_api_base.clone())
        .with_github_app(state.github_app.clone())
    } else {
        println!("ECR_REPOSITORY_URL not set; using MockContainerRunner");
        BuildWorker::with_adapter(
            state.store.clone(),
            state.queue.clone(),
            state.adapter.clone(),
        )
        .with_cf_kv(cf_kv.clone())
        .with_github_config(state.github_api_base.clone())
        .with_github_app(state.github_app.clone())
    };
    tokio::spawn(async move {
        loop {
            match worker.process_one_job_with_deployment().await {
                Ok(Some((build, _))) => {
                    println!("Processed build '{}' ({:?})", build.id, build.status);
                }
                Ok(None) => {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                Err(err) => {
                    eprintln!("Build worker error: {err}");
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            }
        }
    });

    let shutdown_adapter = state.adapter.clone();
    let shutdown_telemetry_buffer = state.edge_telemetry_buffer.clone();
    let shutdown_store = state.store.clone();
    let app = create_app(state);

    let listener = TcpListener::bind("127.0.0.1:3000")
        .await
        .expect("Failed to bind TCP listener");

    println!("Shipyard API listening on http://127.0.0.1:3000");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("Server failed");

    if let Some(buffer) = shutdown_telemetry_buffer {
        match tokio::time::timeout(
            Duration::from_secs(5),
            buffer.flush(shutdown_store.as_ref()),
        )
        .await
        {
            Ok(Ok(count)) if count > 0 => {
                println!("Graceful shutdown: flushed {count} buffered edge telemetry bucket(s)");
            }
            Ok(Ok(_)) => {}
            Ok(Err(err)) => {
                eprintln!("Graceful shutdown telemetry flush error: {err}");
            }
            Err(_) => {
                eprintln!("Graceful shutdown timed out waiting to flush edge telemetry");
            }
        }
    }

    match tokio::time::timeout(
        Duration::from_secs(20),
        shutdown_adapter.sleep_all_services(),
    )
    .await
    {
        Ok(Ok(count)) => {
            println!("Graceful shutdown: scaled {count} running ECS service(s) to 0");
        }
        Ok(Err(err)) => {
            eprintln!("Graceful shutdown ECS cleanup error: {err}");
        }
        Err(_) => {
            eprintln!("Graceful shutdown timed out waiting to scale ECS services to 0");
        }
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

#[cfg(test)]
mod tests {
    use shipyard_api::routes::health::health;

    #[tokio::test]
    async fn health_returns_ok() {
        let response = health().await;
        let body = response.0;

        assert_eq!(body.status, "ok");
        assert_eq!(body.service, "shipyard-api");
    }
}
