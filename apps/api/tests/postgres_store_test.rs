mod common;

use common::{make_build, make_deployment, make_project};
use shipyard_api::adapter::MockRuntimeAdapter;
use shipyard_api::error::ApiError;
use shipyard_api::models::{BuildStatus, DeploymentStatus, Project, TargetType};
use shipyard_api::orchestrator::execute_deployment;
use shipyard_api::store::{PgProjectStore, ProjectStore};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

fn load_database_url() -> Option<String> {
    let _ = dotenvy::dotenv();
    let _ = dotenvy::from_filename("../../.env");
    std::env::var("TEST_DATABASE_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

async fn get_pg_store() -> Option<PgProjectStore> {
    let db_url = match load_database_url() {
        Some(url) => url,
        None => {
            println!("Skipping PostgreSQL integration test: TEST_DATABASE_URL is not configured");
            return None;
        }
    };
    let store = PgProjectStore::connect(&db_url)
        .await
        .expect("Failed to connect to PostgreSQL database");
    store
        .run_migrations()
        .await
        .expect("Failed to run SQLx database migrations");
    Some(store)
}

fn pg_project(prefix: &str, repo_suffix: &str) -> Project {
    let id = Uuid::new_v4();
    let mut p = make_project(
        &format!("{prefix}-{}", id.simple()),
        &format!(
            "https://github.com/shipyard-test/{repo_suffix}-{}",
            id.simple()
        ),
    );
    p.id = id;
    p
}

async fn cleanup_project(store: &PgProjectStore, project_id: Uuid) {
    sqlx::query("DELETE FROM projects WHERE id = $1")
        .bind(project_id)
        .execute(store.pool())
        .await
        .expect("Failed to clean up test project");
}

async fn cleanup_delivery(store: &PgProjectStore, delivery_id: &str) {
    sqlx::query("DELETE FROM webhook_deliveries WHERE delivery_id = $1")
        .bind(delivery_id)
        .execute(store.pool())
        .await
        .expect("Failed to clean up test webhook delivery");
}

#[tokio::test]
async fn test_pg_migrations_and_project_crud_and_repo_lookup() {
    let Some(store) = get_pg_store().await else {
        return;
    };

    let project_id = Uuid::new_v4();
    let repo_slug = format!("shipyard-test/repo-{}", project_id.simple());
    let mut project = make_project(
        &format!("pg-test-{}", project_id.simple()),
        &format!("https://github.com/{repo_slug}.git"),
    );
    project.id = project_id;

    let created = store.create_project(project.clone()).await.unwrap();
    assert_eq!(created.id, project_id);

    let fetched = store.get_project(project_id).await.unwrap().unwrap();
    assert_eq!(fetched.name, project.name);
    assert_eq!(fetched.repo_url, project.repo_url);

    let listed = store.list_projects().await.unwrap();
    assert!(listed.iter().any(|p| p.id == project_id));

    let found_by_full_name = store.find_project_by_repo(&repo_slug).await.unwrap();
    assert_eq!(found_by_full_name.unwrap().id, project_id);

    let found_by_url = store
        .find_project_by_repo(&format!("https://github.com/{repo_slug}/"))
        .await
        .unwrap();
    assert_eq!(found_by_url.unwrap().id, project_id);

    cleanup_project(&store, project_id).await;
}

#[tokio::test]
async fn test_pg_build_and_deployment_lifecycle_and_superseding() {
    let Some(store) = get_pg_store().await else {
        return;
    };

    let project = pg_project("pg-lifecycle", "lifecycle");
    let project_id = project.id;
    store.create_project(project).await.unwrap();

    // 1. Build lifecycle: Queued -> Building -> Succeeded
    let build = make_build(project_id, "abc123def456");
    let build_id = build.id;
    store.create_build(build).await.unwrap();

    let building = store
        .update_build_status(build_id, BuildStatus::Building, None, None)
        .await
        .unwrap();
    assert_eq!(building.status, BuildStatus::Building);
    assert!(building.started_at.is_some());

    let succeeded = store
        .update_build_status(
            build_id,
            BuildStatus::Succeeded,
            Some("sha256:deadbeefcafebabe".to_string()),
            None,
        )
        .await
        .unwrap();
    assert_eq!(succeeded.status, BuildStatus::Succeeded);
    assert_eq!(
        succeeded.image_digest.as_deref(),
        Some("sha256:deadbeefcafebabe")
    );
    assert!(succeeded.finished_at.is_some());
    assert_eq!(
        store
            .list_builds_by_project(project_id, 100)
            .await
            .unwrap()
            .len(),
        1
    );

    let saved_logs = store
        .save_build_logs(
            build_id,
            &["installing deps".to_string(), "pushed digest".to_string()],
        )
        .await
        .unwrap();
    assert_eq!(saved_logs.content, "installing deps\npushed digest");
    assert!(!saved_logs.truncated);

    // 2. Healthy -> Superseded across two deployments
    let store_arc: Arc<dyn ProjectStore> = Arc::new(store.clone());
    let adapter: Arc<dyn shipyard_api::adapter::RuntimeAdapter> =
        Arc::new(MockRuntimeAdapter::new());

    let first_dep = execute_deployment(
        &store_arc,
        &adapter,
        project_id,
        "sha-v1",
        None,
        Some(build_id),
        None,
    )
    .await
    .unwrap();
    assert_eq!(first_dep.status, DeploymentStatus::Healthy);
    assert_eq!(first_dep.build_id, Some(build_id));
    assert_eq!(first_dep.environment, "production");
    assert!(first_dep.target_url.is_some());

    let second_dep =
        execute_deployment(&store_arc, &adapter, project_id, "sha-v2", None, None, None)
            .await
            .unwrap();
    assert_eq!(second_dep.status, DeploymentStatus::Healthy);
    assert_eq!(
        store
            .get_deployment(first_dep.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        DeploymentStatus::Superseded
    );

    // 3. Overlapping active deployment guard returns ApiError::Conflict
    let mut active_dep = make_deployment(project_id, "sha-active", DeploymentStatus::Queued);
    active_dep.target_type = TargetType::AwsAppRunner;
    store.create_deployment(active_dep).await.unwrap();

    let mut overlapping = make_deployment(project_id, "sha-overlap", DeploymentStatus::Queued);
    overlapping.target_type = TargetType::AwsAppRunner;
    let conflict_err = store.create_deployment(overlapping).await.unwrap_err();
    assert!(matches!(conflict_err, ApiError::Conflict(_)));

    cleanup_project(&store, project_id).await;
}

#[tokio::test]
async fn test_pg_control_plane_restart_durability() {
    let Some(db_url) = load_database_url() else {
        println!("Skipping PostgreSQL durability test: DATABASE_URL is not configured");
        return;
    };

    let project = pg_project("durability-app", "durability");
    let project_id = project.id;
    let build = make_build(project_id, "durability-sha-001");
    let build_id = build.id;
    let mut dep = make_deployment(project_id, "durability-sha-001", DeploymentStatus::Queued);
    dep.build_id = Some(build_id);
    dep.target_type = TargetType::AwsAppRunner;
    dep.target_url = Some("https://durable.awsapprunner.com".to_string());
    let deployment_id = dep.id;
    let delivery_id = format!("gh-delivery-{}", Uuid::new_v4().simple());

    // Instance 1 writes durable records and drops (simulating server restart)
    {
        let store1 = PgProjectStore::connect(&db_url).await.unwrap();
        store1.run_migrations().await.unwrap();
        store1.create_project(project).await.unwrap();
        assert!(store1.claim_delivery(&delivery_id).await.unwrap());
        store1.create_build(build).await.unwrap();
        store1
            .save_build_logs(build_id, &["durable build log line".to_string()])
            .await
            .unwrap();
        store1.create_deployment(dep).await.unwrap();
    }

    // Instance 2 recovers everything from a fresh connection pool
    let store2 = PgProjectStore::connect(&db_url).await.unwrap();
    assert_eq!(
        store2.get_project(project_id).await.unwrap().unwrap().id,
        project_id
    );
    assert_eq!(
        store2.get_build(build_id).await.unwrap().unwrap().status,
        BuildStatus::Queued
    );
    assert_eq!(
        store2
            .get_build_logs(build_id)
            .await
            .unwrap()
            .unwrap()
            .content,
        "durable build log line"
    );

    let recovered_dep = store2.get_deployment(deployment_id).await.unwrap().unwrap();
    assert_eq!(recovered_dep.status, DeploymentStatus::Queued);
    assert_eq!(recovered_dep.build_id, Some(build_id));
    assert_eq!(recovered_dep.environment, "production");
    assert_eq!(
        recovered_dep.target_url.as_deref(),
        Some("https://durable.awsapprunner.com")
    );
    assert!(!store2.claim_delivery(&delivery_id).await.unwrap());

    cleanup_project(&store2, project_id).await;
    cleanup_delivery(&store2, &delivery_id).await;
}

#[tokio::test]
async fn test_pg_project_env_vars_crud_and_isolation() {
    let Some(store) = get_pg_store().await else {
        return;
    };

    let project = pg_project("pg-env", "env");
    let project_id = project.id;
    store.create_project(project).await.unwrap();

    let prod_vars = BTreeMap::from([
        ("DATABASE_URL".to_string(), "postgres://prod".to_string()),
        ("PORT".to_string(), "3000".to_string()),
    ]);
    let saved = store
        .upsert_env_vars(project_id, "production", &prod_vars)
        .await
        .unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[0].key, "DATABASE_URL");
    assert_eq!(saved[1].key, "PORT");

    store
        .upsert_env_vars(
            project_id,
            "production",
            &BTreeMap::from([("PORT".to_string(), "8080".to_string())]),
        )
        .await
        .unwrap();
    store
        .upsert_env_vars(
            project_id,
            "staging",
            &BTreeMap::from([("PORT".to_string(), "3001".to_string())]),
        )
        .await
        .unwrap();

    let fetched_prod = store.list_env_vars(project_id, "production").await.unwrap();
    assert_eq!(fetched_prod.len(), 2);
    assert_eq!(fetched_prod[1].value, "8080");

    let fetched_staging = store.list_env_vars(project_id, "staging").await.unwrap();
    assert_eq!(fetched_staging.len(), 1);
    assert_eq!(fetched_staging[0].value, "3001");

    assert!(
        store
            .delete_env_var(project_id, "production", "PORT")
            .await
            .unwrap()
    );
    assert!(
        !store
            .delete_env_var(project_id, "production", "PORT")
            .await
            .unwrap()
    );
    assert_eq!(
        store
            .list_env_vars(project_id, "production")
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .list_env_vars(project_id, "staging")
            .await
            .unwrap()
            .len(),
        1
    );

    cleanup_project(&store, project_id).await;
    assert!(
        store
            .list_env_vars(project_id, "staging")
            .await
            .unwrap()
            .is_empty()
    );
}
