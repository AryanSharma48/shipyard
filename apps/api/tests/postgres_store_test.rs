use chrono::Utc;
use shipyard_api::adapter::MockRuntimeAdapter;
use shipyard_api::error::ApiError;
use shipyard_api::models::{Build, BuildStatus, Deployment, DeploymentStatus, Project, TargetType};
use shipyard_api::orchestrator::execute_deployment;
use shipyard_api::store::{PgProjectStore, ProjectStore};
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
    let now = Utc::now();
    let project = Project {
        id: project_id,
        name: format!("pg-test-{}", project_id.simple()),
        repo_url: format!("https://github.com/{repo_slug}.git"),
        default_branch: "main".to_string(),
        root_dir: None,
        project_mode: shipyard_api::models::ProjectMode::Backend,
        frontend_repo_url: None,
        frontend_root_dir: None,
        frontend_build_output: None,
        backend_root_dir: None,
        strip_api_prefix: false,
        edge_cache_enabled: true,
        eval_gate_enabled: true,
        subdomain: None,
        owner_github_id: None,
        owner_username: None,
        github_installation_id: None,
        created_at: now,
        updated_at: now,
    };

    let created = store.create_project(project.clone()).await.unwrap();
    assert_eq!(created.id, project_id);

    let fetched = store.get_project(project_id).await.unwrap().unwrap();
    assert_eq!(fetched.name, project.name);
    assert_eq!(fetched.repo_url, project.repo_url);

    let listed = store.list_projects().await.unwrap();
    assert!(listed.iter().any(|p| p.id == project_id));

    let found_by_full_name = store.find_project_by_repo(&repo_slug).await.unwrap();
    assert!(found_by_full_name.is_some());
    assert_eq!(found_by_full_name.unwrap().id, project_id);

    let found_by_url = store
        .find_project_by_repo(&format!("https://github.com/{repo_slug}/"))
        .await
        .unwrap();
    assert!(found_by_url.is_some());
    assert_eq!(found_by_url.unwrap().id, project_id);

    cleanup_project(&store, project_id).await;
}

#[tokio::test]
async fn test_pg_build_and_deployment_lifecycle_and_superseding() {
    let Some(store) = get_pg_store().await else {
        return;
    };

    let project_id = Uuid::new_v4();
    let now = Utc::now();
    let project = Project {
        id: project_id,
        name: format!("pg-lifecycle-{}", project_id.simple()),
        repo_url: format!(
            "https://github.com/shipyard-test/lifecycle-{}",
            project_id.simple()
        ),
        default_branch: "main".to_string(),
        root_dir: None,
        project_mode: shipyard_api::models::ProjectMode::Backend,
        frontend_repo_url: None,
        frontend_root_dir: None,
        frontend_build_output: None,
        backend_root_dir: None,
        strip_api_prefix: false,
        edge_cache_enabled: true,
        eval_gate_enabled: true,
        subdomain: None,
        owner_github_id: None,
        owner_username: None,
        github_installation_id: None,
        created_at: now,
        updated_at: now,
    };
    store.create_project(project).await.unwrap();

    // 1. Build lifecycle: Queued -> Building -> Succeeded
    let build_id = Uuid::new_v4();
    let build = Build {
        id: build_id,
        project_id,
        commit_sha: "abc123def456".to_string(),
        branch: "main".to_string(),
        status: BuildStatus::Queued,
        build_target: shipyard_api::models::BuildTarget::Backend,
        image_digest: None,
        artifact_prefix: None,
        delivery_id: None,
        created_at: Utc::now(),
        started_at: None,
        finished_at: None,
        failure_reason: None,
    };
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

    let project_builds = store.list_builds_by_project(project_id, 100).await.unwrap();
    assert_eq!(project_builds.len(), 1);

    let saved_logs = store
        .save_build_logs(
            build_id,
            &["installing deps".to_string(), "pushed digest".to_string()],
        )
        .await
        .unwrap();
    assert_eq!(saved_logs.content, "installing deps\npushed digest");
    assert!(!saved_logs.truncated);

    // 2. Run two deployments via shared orchestrator and verify Healthy -> Superseded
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

    let refreshed_first = store.get_deployment(first_dep.id).await.unwrap().unwrap();
    assert_eq!(refreshed_first.status, DeploymentStatus::Superseded);

    // 3. Overlapping active deployment guard returns ApiError::Conflict
    let active_dep = Deployment {
        id: Uuid::new_v4(),
        project_id,
        build_id: None,
        environment: "production".to_string(),
        commit_sha: "sha-active".to_string(),
        target_type: TargetType::AwsAppRunner,
        status: DeploymentStatus::Queued,
        target_url: None,
        frontend_deploy_prefix: None,
        created_at: Utc::now(),
        started_at: None,
        finished_at: None,
        failure_reason: None,
        eval_status: None,
        eval_pass_rate: None,
        eval_summary: None,
    };
    store.create_deployment(active_dep).await.unwrap();

    let overlapping = Deployment {
        id: Uuid::new_v4(),
        project_id,
        build_id: None,
        environment: "production".to_string(),
        commit_sha: "sha-overlap".to_string(),
        target_type: TargetType::AwsAppRunner,
        status: DeploymentStatus::Queued,
        target_url: None,
        frontend_deploy_prefix: None,
        created_at: Utc::now(),
        started_at: None,
        finished_at: None,
        failure_reason: None,
        eval_status: None,
        eval_pass_rate: None,
        eval_summary: None,
    };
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

    let project_id = Uuid::new_v4();
    let build_id = Uuid::new_v4();
    let deployment_id = Uuid::new_v4();
    let delivery_id = format!("gh-delivery-{}", Uuid::new_v4().simple());

    // Control plane instance 1 creates durable records and is dropped (simulating server restart)
    {
        let store_instance_1 = PgProjectStore::connect(&db_url).await.unwrap();
        store_instance_1.run_migrations().await.unwrap();

        let now = Utc::now();
        store_instance_1
            .create_project(Project {
                id: project_id,
                name: format!("durability-app-{}", project_id.simple()),
                repo_url: format!(
                    "https://github.com/shipyard-test/durability-{}",
                    project_id.simple()
                ),
                default_branch: "main".to_string(),
                root_dir: None,
                project_mode: shipyard_api::models::ProjectMode::Backend,
                frontend_repo_url: None,
                frontend_root_dir: None,
                frontend_build_output: None,
                backend_root_dir: None,
                strip_api_prefix: false,
                edge_cache_enabled: true,
                eval_gate_enabled: true,
                subdomain: None,
                owner_github_id: None,
                owner_username: None,
                github_installation_id: None,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();

        assert!(store_instance_1.claim_delivery(&delivery_id).await.unwrap());

        store_instance_1
            .create_build(Build {
                id: build_id,
                project_id,
                commit_sha: "durability-sha-001".to_string(),
                branch: "main".to_string(),
                status: BuildStatus::Queued,
                build_target: shipyard_api::models::BuildTarget::Backend,
                image_digest: None,
                artifact_prefix: None,
                delivery_id: None,
                created_at: now,
                started_at: None,
                finished_at: None,
                failure_reason: None,
            })
            .await
            .unwrap();

        store_instance_1
            .save_build_logs(build_id, &["durable build log line".to_string()])
            .await
            .unwrap();

        store_instance_1
            .create_deployment(Deployment {
                id: deployment_id,
                project_id,
                build_id: Some(build_id),
                environment: "production".to_string(),
                commit_sha: "durability-sha-001".to_string(),
                target_type: TargetType::AwsAppRunner,
                status: DeploymentStatus::Queued,
                target_url: Some("https://durable.awsapprunner.com".to_string()),
                frontend_deploy_prefix: None,
                created_at: now,
                started_at: None,
                finished_at: None,
                failure_reason: None,
                eval_status: None,
                eval_pass_rate: None,
                eval_summary: None,
            })
            .await
            .unwrap();
    }

    // Control plane instance 2 boots with a fresh connection pool
    let store_instance_2 = PgProjectStore::connect(&db_url).await.unwrap();

    let recovered_project = store_instance_2.get_project(project_id).await.unwrap();
    assert!(recovered_project.is_some());
    assert_eq!(recovered_project.unwrap().id, project_id);

    let recovered_build = store_instance_2.get_build(build_id).await.unwrap();
    assert!(recovered_build.is_some());
    assert_eq!(recovered_build.unwrap().status, BuildStatus::Queued);

    let recovered_logs = store_instance_2
        .get_build_logs(build_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered_logs.content, "durable build log line");

    let recovered_deployment = store_instance_2
        .get_deployment(deployment_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered_deployment.status, DeploymentStatus::Queued);
    assert_eq!(recovered_deployment.build_id, Some(build_id));
    assert_eq!(recovered_deployment.environment, "production");
    assert_eq!(
        recovered_deployment.target_url.as_deref(),
        Some("https://durable.awsapprunner.com")
    );

    let claimed_again = store_instance_2.claim_delivery(&delivery_id).await.unwrap();
    assert!(!claimed_again);

    cleanup_project(&store_instance_2, project_id).await;
    cleanup_delivery(&store_instance_2, &delivery_id).await;
}

#[tokio::test]
async fn test_pg_project_env_vars_crud_and_isolation() {
    let Some(store) = get_pg_store().await else {
        return;
    };

    let project_id = Uuid::new_v4();
    let now = Utc::now();
    store
        .create_project(Project {
            id: project_id,
            name: format!("pg-env-{}", project_id.simple()),
            repo_url: format!(
                "https://github.com/shipyard-test/env-{}",
                project_id.simple()
            ),
            default_branch: "main".to_string(),
            root_dir: None,
            project_mode: shipyard_api::models::ProjectMode::Backend,
            frontend_repo_url: None,
            frontend_root_dir: None,
            frontend_build_output: None,
            backend_root_dir: None,
            strip_api_prefix: false,
            edge_cache_enabled: true,
            eval_gate_enabled: true,
            subdomain: None,
            owner_github_id: None,
            owner_username: None,
            github_installation_id: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let mut prod_vars = std::collections::BTreeMap::new();
    prod_vars.insert("DATABASE_URL".to_string(), "postgres://prod".to_string());
    prod_vars.insert("PORT".to_string(), "3000".to_string());

    let saved_prod = store
        .upsert_env_vars(project_id, "production", &prod_vars)
        .await
        .unwrap();
    assert_eq!(saved_prod.len(), 2);
    assert_eq!(saved_prod[0].key, "DATABASE_URL");
    assert_eq!(saved_prod[1].key, "PORT");

    // Overwrite existing key and verify update
    let mut updated_prod = std::collections::BTreeMap::new();
    updated_prod.insert("PORT".to_string(), "8080".to_string());
    store
        .upsert_env_vars(project_id, "production", &updated_prod)
        .await
        .unwrap();

    // Staging environment isolation
    let mut staging_vars = std::collections::BTreeMap::new();
    staging_vars.insert("PORT".to_string(), "3001".to_string());
    store
        .upsert_env_vars(project_id, "staging", &staging_vars)
        .await
        .unwrap();

    let fetched_prod = store.list_env_vars(project_id, "production").await.unwrap();
    assert_eq!(fetched_prod.len(), 2);
    assert_eq!(fetched_prod[1].value, "8080");

    let fetched_staging = store.list_env_vars(project_id, "staging").await.unwrap();
    assert_eq!(fetched_staging.len(), 1);
    assert_eq!(fetched_staging[0].value, "3001");

    // Delete in production does not affect staging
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

    // Cascade delete when project is deleted
    cleanup_project(&store, project_id).await;
    assert!(
        store
            .list_env_vars(project_id, "staging")
            .await
            .unwrap()
            .is_empty()
    );
}
