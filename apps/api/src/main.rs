use shipyard_api::adapter::AppRunnerRuntimeAdapter;
use shipyard_api::builder::{BuildWorker, CodeBuildContainerRunner};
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

    if let Ok(queue_url) = std::env::var("SQS_QUEUE_URL")
        && !queue_url.trim().is_empty()
    {
        let sqs_queue = SqsJobQueue::from_env(queue_url.trim()).await;
        state = state.with_queue(Arc::new(sqs_queue));
        println!("Configured AWS SQS job queue");
    } else {
        println!("SQS_QUEUE_URL not set; using in-memory job queue");
    }

    if state.api_key.is_none() {
        eprintln!(
            "Warning: SHIPYARD_API_KEY is not set; control-plane endpoints are unauthenticated"
        );
    }

    if let (Ok(ecr_url), Ok(role_arn)) = (
        std::env::var("ECR_REPOSITORY_URL"),
        std::env::var("APPRUNNER_ECR_ACCESS_ROLE_ARN"),
    ) && !ecr_url.trim().is_empty()
        && !role_arn.trim().is_empty()
    {
        let adapter =
            AppRunnerRuntimeAdapter::from_env(state.store.clone(), ecr_url.trim(), role_arn.trim())
                .expect("Failed to configure AppRunnerRuntimeAdapter");
        state = state.with_adapter(Arc::new(adapter));
        println!("Configured AWS App Runner runtime adapter");
    } else {
        println!(
            "APPRUNNER_ECR_ACCESS_ROLE_ARN or ECR_REPOSITORY_URL not set; using MockRuntimeAdapter"
        );
    }

    let worker = if let Ok(ecr_url) = std::env::var("ECR_REPOSITORY_URL")
        && !ecr_url.trim().is_empty()
    {
        let runner = CodeBuildContainerRunner::from_env(ecr_url.trim())
            .expect("Failed to configure CodeBuildContainerRunner");
        println!("Configured AWS CodeBuild -> ECR container runner");
        BuildWorker::with_runner(
            state.store.clone(),
            state.queue.clone(),
            Some(state.adapter.clone()),
            Arc::new(runner),
        )
    } else {
        println!("ECR_REPOSITORY_URL not set; using MockContainerRunner");
        BuildWorker::with_adapter(
            state.store.clone(),
            state.queue.clone(),
            state.adapter.clone(),
        )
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

    let app = create_app(state);

    let listener = TcpListener::bind("127.0.0.1:3000")
        .await
        .expect("Failed to bind TCP listener");

    println!("Shipyard API listening on http://127.0.0.1:3000");

    axum::serve(listener, app).await.expect("Server failed");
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
