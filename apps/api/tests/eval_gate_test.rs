mod common;

use axum::{
    Json, Router,
    http::{StatusCode, Uri},
    response::IntoResponse,
    routing::{get, post},
};
use common::{
    make_deployment, make_project, post_json, response_json, spawn_mock_kv, spawn_router,
};
use serde_json::json;
use shipyard_api::adapter::RuntimeAdapter;
use shipyard_api::cloudflare::{CloudflareKvClient, EdgeRouteRecord};
use shipyard_api::error::ApiError;
use shipyard_api::models::{
    Deployment, DeploymentStatus, EvalStatus, Project, ProjectMode, ProjectUpdate,
};
use shipyard_api::orchestrator::{DeployOptions, execute_deployment_with_options};
use shipyard_api::store::{BoxFuture, MemoryProjectStore, ProjectStore};
use shipyard_api::{AppState, create_app};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::task::JoinHandle;
use uuid::Uuid;

struct EvalTestAdapter {
    candidate_url: String,
    rollback_calls: AtomicUsize,
    resolve_upstream: bool,
}

impl EvalTestAdapter {
    fn new(candidate_url: String) -> Self {
        Self {
            candidate_url,
            rollback_calls: AtomicUsize::new(0),
            resolve_upstream: true,
        }
    }

    fn without_upstream(candidate_url: String) -> Self {
        Self {
            resolve_upstream: false,
            ..Self::new(candidate_url)
        }
    }

    fn rollback_calls(&self) -> usize {
        self.rollback_calls.load(Ordering::SeqCst)
    }
}

impl RuntimeAdapter for EvalTestAdapter {
    fn deploy(&self, _: &Deployment) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
        let url = self.candidate_url.clone();
        Box::pin(async move { Ok(Some(url)) })
    }
    fn check_health(&self, _: &Deployment) -> BoxFuture<'_, Result<bool, ApiError>> {
        Box::pin(async { Ok(true) })
    }
    fn resolve_upstream(
        &self,
        _: Uuid,
        _: &str,
    ) -> BoxFuture<'_, Result<Option<String>, ApiError>> {
        let url = self.resolve_upstream.then(|| self.candidate_url.clone());
        Box::pin(async move { Ok(url) })
    }
    fn rollback(
        &self,
        _: &Deployment,
        _: Option<&Deployment>,
    ) -> BoxFuture<'_, Result<(), ApiError>> {
        self.rollback_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
}

struct EvalHarness {
    candidate_url: String,
    github_url: String,
    seen: Arc<Mutex<Vec<String>>>,
    kv: CloudflareKvClient,
    store: Arc<dyn ProjectStore>,
    adapter: Arc<EvalTestAdapter>,
    handles: Vec<JoinHandle<()>>,
}

impl EvalHarness {
    async fn new(files: Vec<(&str, StatusCode, String)>, resolve_upstream: bool) -> Self {
        let candidate_app = Router::new()
            .route("/health", get(|| async { "ok" }))
            .route(
                "/api/status",
                get(|| async { Json(json!({ "status": "ok", "services": [{"healthy": true}] })) }),
            )
            .route(
                "/api/broken",
                get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "boom") }),
            );
        let (candidate_url, h_cand) = spawn_router(candidate_app).await;

        let map: HashMap<String, (StatusCode, String)> = files
            .into_iter()
            .map(|(k, s, b)| (k.to_string(), (s, b)))
            .collect();
        let files_arc = Arc::new(map);
        let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = seen.clone();
        let gh_app = Router::new().fallback(move |uri: Uri| {
            let files = files_arc.clone();
            let seen = seen_clone.clone();
            async move {
                let pq = uri
                    .path_and_query()
                    .map(|pq| pq.as_str().to_string())
                    .unwrap_or_else(|| uri.path().to_string());
                seen.lock().unwrap().push(pq);
                let file = uri
                    .path()
                    .find("/contents/")
                    .map(|idx| &uri.path()[idx + "/contents/".len()..])
                    .unwrap_or("");
                match files.get(file) {
                    Some((status, body)) => (*status, body.clone()).into_response(),
                    None => (StatusCode::NOT_FOUND, "not found".to_string()).into_response(),
                }
            }
        });
        let (github_url, h_gh) = spawn_router(gh_app).await;

        let (kv, _kv_map, _faults, h_kv) = spawn_mock_kv().await;
        let adapter = Arc::new(if resolve_upstream {
            EvalTestAdapter::new(candidate_url.clone())
        } else {
            EvalTestAdapter::without_upstream(candidate_url.clone())
        });

        Self {
            candidate_url,
            github_url,
            seen,
            kv,
            store: Arc::new(MemoryProjectStore::new()),
            adapter,
            handles: vec![h_cand, h_gh, h_kv],
        }
    }

    async fn create_project(&self, subdomain: &str) -> Project {
        let mut p = make_project(
            &format!("proj-{subdomain}"),
            &format!("https://github.com/acme/{subdomain}"),
        );
        p.frontend_build_output = Some("dist".to_string());
        p.subdomain = Some(subdomain.to_string());
        self.store.create_project(p).await.unwrap()
    }

    async fn seed_previous(&self, project: &Project, url: &str) -> Deployment {
        let mut dep = make_deployment(project.id, "sha-v1", DeploymentStatus::Healthy);
        dep.target_url = Some(url.to_string());
        let dep = self.store.create_deployment(dep).await.unwrap();
        self.kv
            .put_route(
                project.subdomain.as_deref().unwrap(),
                &EdgeRouteRecord {
                    project_id: project.id,
                    mode: ProjectMode::Backend,
                    active_deploy: None,
                    backend_url: Some(url.to_string()),
                    strip_api_prefix: false,
                    cache_enabled: true,
                },
            )
            .await
            .unwrap();
        dep
    }

    async fn deploy(&self, project_id: Uuid, sha: &str) -> Deployment {
        let adapter: Arc<dyn RuntimeAdapter> = self.adapter.clone();
        execute_deployment_with_options(
            &self.store,
            &adapter,
            project_id,
            sha,
            DeployOptions {
                cf_kv: Some(&self.kv),
                github_api_base: Some(&self.github_url),
                ..Default::default()
            },
        )
        .await
        .unwrap()
    }
}

impl Drop for EvalHarness {
    fn drop(&mut self) {
        for h in &self.handles {
            h.abort();
        }
    }
}

fn valid_config() -> String {
    json!({
        "min_pass_rate": 1.0,
        "timeout_ms": 5000,
        "cases": [
            {
                "name": "Status JSON",
                "method": "GET",
                "path": "/api/status",
                "expect_status": 200,
                "expect_json_path": {"status": "ok", "services.0.healthy": true}
            },
            {
                "name": "Contains healthy",
                "method": "GET",
                "path": "/api/status",
                "expect_contains": "healthy",
                "expect_not_contains": "error"
            }
        ]
    })
    .to_string()
}

fn failing_config() -> String {
    json!({
        "min_pass_rate": 0.8,
        "cases": [
            {"name": "Status ok", "path": "/api/status", "expect_status": 200},
            {"name": "Broken fails", "path": "/api/broken", "expect_status": 200}
        ]
    })
    .to_string()
}

#[tokio::test]
async fn repo_without_eval_config_flips_kv_and_marks_healthy() {
    let h = EvalHarness::new(vec![], true).await;
    let project = h.create_project("eval-none").await;

    let dep = h.deploy(project.id, "sha-no-eval").await;
    assert_eq!(dep.status, DeploymentStatus::Healthy);
    assert_eq!(dep.eval_status, None);
    assert_eq!(dep.eval_pass_rate, None);
    assert_eq!(dep.eval_summary, None);
    assert_eq!(
        h.kv.get_route("eval-none")
            .await
            .unwrap()
            .unwrap()
            .backend_url
            .as_deref(),
        Some(h.candidate_url.as_str())
    );
}

#[tokio::test]
async fn project_with_eval_gate_disabled_skips_evals_and_promotes() {
    let h = EvalHarness::new(
        vec![("shipyard.eval.json", StatusCode::OK, failing_config())],
        true,
    )
    .await;
    let project = h.create_project("eval-disabled").await;
    let disabled = h
        .store
        .update_project(
            project.id,
            ProjectUpdate {
                eval_gate_enabled: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!disabled.eval_gate_enabled);

    let dep = h.deploy(project.id, "sha-disabled").await;
    assert_eq!(dep.status, DeploymentStatus::Healthy);
    assert_eq!(dep.eval_status, None);
    assert!(h.seen.lock().unwrap().is_empty());
    assert_eq!(
        h.kv.get_route("eval-disabled")
            .await
            .unwrap()
            .unwrap()
            .backend_url
            .as_deref(),
        Some(h.candidate_url.as_str())
    );
}

#[tokio::test]
async fn unresolved_candidate_upstream_blocks_gate_instead_of_grading_live_url() {
    let h = EvalHarness::new(
        vec![("shipyard.eval.json", StatusCode::OK, valid_config())],
        false,
    )
    .await;
    let project = h.create_project("eval-no-upstream").await;

    let dep = h.deploy(project.id, "sha-no-upstream").await;
    assert_eq!(dep.status, DeploymentStatus::Failed);
    assert_eq!(dep.eval_status, Some(EvalStatus::Error));
    assert!(
        dep.failure_reason
            .as_deref()
            .is_some_and(|r| r.contains("could not resolve a candidate upstream URL"))
    );
    assert!(h.kv.get_route("eval-no-upstream").await.unwrap().is_none());
}

#[tokio::test]
async fn passing_eval_config_persists_results_and_flips_kv() {
    let h = EvalHarness::new(
        vec![("shipyard.eval.json", StatusCode::OK, valid_config())],
        true,
    )
    .await;
    let project = h.create_project("eval-pass").await;

    let dep = h.deploy(project.id, "sha-good").await;
    assert_eq!(dep.status, DeploymentStatus::Healthy);
    assert_eq!(dep.eval_status, Some(EvalStatus::Passed));
    assert_eq!(dep.eval_pass_rate, Some(1.0));
    let summary = dep.eval_summary.unwrap();
    assert_eq!(summary["total"], 2);
    assert_eq!(summary["passed"], 2);
    assert_eq!(summary["failed"], 0);
    assert_eq!(summary["min_pass_rate"], 1.0);
    let cases = summary["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 2);
    assert_eq!(cases[0]["name"], "Status JSON");
    assert_eq!(cases[0]["passed"], true);
    assert_eq!(cases[0]["status_code"], 200);
    assert!(cases[0]["latency_ms"].is_u64());
    assert_eq!(cases[0]["reasons"].as_array().unwrap().len(), 0);

    assert_eq!(
        h.kv.get_route("eval-pass")
            .await
            .unwrap()
            .unwrap()
            .backend_url
            .as_deref(),
        Some(h.candidate_url.as_str())
    );
    assert!(
        h.seen
            .lock()
            .unwrap()
            .iter()
            .any(|p| p == "/repos/acme/eval-pass/contents/shipyard.eval.json?ref=sha-good")
    );
}

#[tokio::test]
async fn failing_eval_config_skips_kv_flip_and_auto_rolls_back() {
    let h = EvalHarness::new(
        vec![("shipyard.eval.json", StatusCode::OK, failing_config())],
        true,
    )
    .await;
    let project = h.create_project("eval-fail").await;
    let prev_url = "http://127.0.0.1:65530";
    let previous = h.seed_previous(&project, prev_url).await;

    let rolled = h.deploy(project.id, "sha-v2").await;
    assert_eq!(rolled.status, DeploymentStatus::RolledBack);
    assert_eq!(rolled.eval_status, Some(EvalStatus::Failed));
    assert_eq!(rolled.eval_pass_rate, Some(0.5));
    let summary = rolled.eval_summary.unwrap();
    assert_eq!(summary["total"], 2);
    assert_eq!(summary["passed"], 1);
    assert_eq!(summary["failed"], 1);
    assert_eq!(summary["min_pass_rate"], 0.8);
    assert_eq!(summary["cases"][1]["passed"], false);
    assert_eq!(summary["cases"][1]["status_code"], 500);
    assert!(
        summary["cases"][1]["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r
                .as_str()
                .is_some_and(|t| t.contains("expected status 200, got 500")))
    );
    assert_eq!(
        rolled.failure_reason.as_deref(),
        Some("Eval gate failed: 1/2 cases passed (50.0% < 80.0%)")
    );
    assert_eq!(h.adapter.rollback_calls(), 1);
    assert_eq!(
        h.kv.get_route("eval-fail")
            .await
            .unwrap()
            .unwrap()
            .backend_url
            .as_deref(),
        Some(prev_url)
    );
    assert_eq!(
        h.store
            .get_deployment(previous.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        DeploymentStatus::Healthy
    );
    let stored = h.store.get_deployment(rolled.id).await.unwrap().unwrap();
    assert_eq!(stored.eval_status, Some(EvalStatus::Failed));
    assert_eq!(stored.eval_pass_rate, Some(0.5));
}

#[tokio::test]
async fn malformed_eval_config_records_error_and_auto_rolls_back() {
    let h = EvalHarness::new(
        vec![(
            "shipyard.eval.json",
            StatusCode::OK,
            "{ definitely not json".to_string(),
        )],
        true,
    )
    .await;
    let project = h.create_project("eval-malformed").await;
    let prev_url = "http://127.0.0.1:65531";
    h.seed_previous(&project, prev_url).await;

    let rolled = h.deploy(project.id, "sha-v2").await;
    assert_eq!(rolled.status, DeploymentStatus::RolledBack);
    assert_eq!(rolled.eval_status, Some(EvalStatus::Error));
    assert_eq!(rolled.eval_pass_rate, None);
    assert!(rolled.eval_summary.as_ref().unwrap()["error"].is_string());
    assert!(
        rolled
            .failure_reason
            .as_deref()
            .is_some_and(|r| r.starts_with("Eval gate error:"))
    );
    assert_eq!(h.adapter.rollback_calls(), 1);
    assert_eq!(
        h.kv.get_route("eval-malformed")
            .await
            .unwrap()
            .unwrap()
            .backend_url
            .as_deref(),
        Some(prev_url)
    );
}

#[tokio::test]
async fn manual_deploy_route_wires_eval_gate_from_configured_github_base() {
    let h = EvalHarness::new(
        vec![("shipyard.eval.json", StatusCode::OK, failing_config())],
        true,
    )
    .await;
    let state = AppState::in_memory_with_adapter(h.adapter.clone())
        .with_cf_kv(Some(h.kv.clone()))
        .with_github_config(h.github_url.clone());
    let mut proj = make_project("proj-eval-route", "https://github.com/acme/eval-route");
    proj.subdomain = Some("eval-route".to_string());
    let project = state.store.create_project(proj).await.unwrap();
    let app = create_app(state);

    let res = post_json(
        &app,
        "/deployments",
        json!({ "project_id": project.id, "commit_sha": "sha-route", "environment": "production" }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::CREATED);
    let body = response_json(res).await;
    assert_eq!(body["status"], "failed");
    assert_eq!(body["eval_status"], "failed");
    assert_eq!(body["eval_pass_rate"], 0.5);
    assert!(h.kv.get_route("eval-route").await.unwrap().is_none());
}

#[tokio::test]
async fn llm_judge_and_rag_eval_uses_project_byok_env_var_and_records_scores() {
    let (judge_base, judge_server) = spawn_router(Router::new().route(
        "/chat/completions",
        post(|| async {
            Json(json!({
                "choices": [{
                    "message": {
                        "content": r#"{"score": 0.95, "reason": "Answer is grounded in the context."}"#
                    }
                }]
            }))
        }),
    ))
    .await;

    let eval_json = json!({
        "min_pass_rate": 1.0,
        "judge": {
            "api_key_env": "CUSTOM_JUDGE_KEY",
            "base_url": judge_base,
            "model": "gpt-4o-mini",
            "min_score": 0.8
        },
        "cases": [{
            "name": "Status groundedness",
            "method": "GET",
            "path": "/api/status",
            "response_path": "status",
            "expect_criteria": "Reports ok status",
            "context": "Service status is ok."
        }]
    })
    .to_string();

    let h = EvalHarness::new(
        vec![("shipyard.eval.json", StatusCode::OK, eval_json)],
        true,
    )
    .await;
    let project = h.create_project("eval-ai").await;

    // 1. Without CUSTOM_JUDGE_KEY -> fails cleanly with EvalStatus::Error
    let missing_key = h.deploy(project.id, "sha-missing-key").await;
    assert_eq!(missing_key.status, DeploymentStatus::Failed);
    assert_eq!(missing_key.eval_status, Some(EvalStatus::Error));
    assert!(
        missing_key
            .failure_reason
            .as_deref()
            .is_some_and(|r| r.contains("CUSTOM_JUDGE_KEY"))
    );
    assert!(h.kv.get_route("eval-ai").await.unwrap().is_none());

    // 2. With CUSTOM_JUDGE_KEY set -> judge runs and promotes release
    h.store
        .upsert_env_vars(
            project.id,
            "production",
            &BTreeMap::from([("CUSTOM_JUDGE_KEY".to_string(), "sk-test-byok".to_string())]),
        )
        .await
        .unwrap();

    let passed = h.deploy(project.id, "sha-ai-pass").await;
    assert_eq!(passed.status, DeploymentStatus::Healthy);
    assert_eq!(passed.eval_status, Some(EvalStatus::Passed));
    assert_eq!(passed.eval_pass_rate, Some(1.0));
    let summary = passed.eval_summary.as_ref().unwrap();
    assert_eq!(summary["avg_score"], 0.95);
    assert_eq!(summary["judge_model"], "gpt-4o-mini");
    assert_eq!(summary["cases"][0]["score"], 0.95);
    assert!(h.kv.get_route("eval-ai").await.unwrap().is_some());

    judge_server.abort();
}
