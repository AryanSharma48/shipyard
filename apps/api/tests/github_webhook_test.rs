mod common;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use common::{create_project_api, get, post_webhook, response_json, send};
use serde_json::{Value, json};
use shipyard_api::queue::{JobQueue, MemoryJobQueue};
use shipyard_api::{AppState, create_app};
use std::sync::Arc;
use uuid::Uuid;

const TEST_SECRET: &str = "super-secret-webhook-key";

async fn create_repo_project(app: &axum::Router, repo_url: &str, branch: &str) -> String {
    create_project_api(
        app,
        json!({
            "name": "octocat-repo",
            "repo_url": repo_url,
            "default_branch": branch
        }),
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn test_webhook_ping_and_signature_rejection() {
    let app = create_app(AppState::in_memory_with_secret(TEST_SECRET.to_string()));
    let body = json!({ "zen": "Design for failure." }).to_string();

    // Valid ping succeeds
    let res = post_webhook(&app, TEST_SECRET, "ping", None, &body).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(response_json(res).await["status"], "pong");

    // Invalid and missing signatures both return 401
    for sig in [
        Some("sha256=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"),
        None,
    ] {
        let mut req = Request::builder()
            .uri("/webhooks/github")
            .method("POST")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-github-event", "ping");
        if let Some(s) = sig {
            req = req.header("x-hub-signature-256", s);
        }
        let res = send(&app, req.body(Body::from(body.clone())).unwrap()).await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        if sig.is_some() {
            assert!(
                response_json(res).await["error"]
                    .as_str()
                    .unwrap()
                    .contains("Invalid webhook signature")
            );
        }
    }
}

#[tokio::test]
async fn test_webhook_push_event_creates_build_and_404_for_missing_build() {
    let app = create_app(AppState::in_memory_with_secret(TEST_SECRET.to_string()));
    let project_id =
        create_repo_project(&app, "https://github.com/octocat/hello-world", "main").await;

    let push_body = json!({
        "ref": "refs/heads/main",
        "after": "c0ffee1234567890abcdef",
        "repository": {
            "full_name": "octocat/hello-world",
            "clone_url": "https://github.com/octocat/hello-world.git",
            "html_url": "https://github.com/octocat/hello-world"
        }
    })
    .to_string();

    let res = post_webhook(&app, TEST_SECRET, "push", Some("delivery-001"), &push_body).await;
    assert_eq!(res.status(), StatusCode::ACCEPTED);
    let body = response_json(res).await;
    assert_eq!(body["status"], "queued");
    assert_eq!(body["commit_sha"], "c0ffee1234567890abcdef");
    let build_id = body["build_id"].as_str().unwrap();

    // Fetch created build by ID
    let get_res = get(&app, &format!("/builds/{build_id}")).await;
    assert_eq!(get_res.status(), StatusCode::OK);
    let build_json = response_json(get_res).await;
    assert_eq!(build_json["id"], build_id);
    assert_eq!(build_json["project_id"], project_id);
    assert_eq!(build_json["commit_sha"], "c0ffee1234567890abcdef");
    assert_eq!(build_json["branch"], "main");
    assert_eq!(build_json["status"], "queued");

    // List builds for project
    let list_res = get(&app, &format!("/projects/{project_id}/builds")).await;
    assert_eq!(list_res.status(), StatusCode::OK);
    let list = response_json(list_res).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["id"], build_id);

    // Nonexistent build returns 404
    assert_eq!(
        get(&app, &format!("/builds/{}", Uuid::new_v4()))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn test_webhook_idempotent_duplicate_delivery_and_failed_retry() {
    let app = create_app(AppState::in_memory_with_secret(TEST_SECRET.to_string()));
    create_repo_project(&app, "https://github.com/octocat/hello-world", "main").await;

    let push_body = json!({
        "ref": "refs/heads/main",
        "after": "112233445566",
        "repository": { "full_name": "octocat/hello-world" }
    })
    .to_string();

    // Duplicate delivery ID is ignored on retry
    assert_eq!(
        post_webhook(
            &app,
            TEST_SECRET,
            "push",
            Some("unique-delivery-id-999"),
            &push_body
        )
        .await
        .status(),
        StatusCode::ACCEPTED
    );
    let dup = post_webhook(
        &app,
        TEST_SECRET,
        "push",
        Some("unique-delivery-id-999"),
        &push_body,
    )
    .await;
    assert_eq!(dup.status(), StatusCode::OK);
    assert_eq!(response_json(dup).await["status"], "already_processed");

    // Failed malformed delivery releases its claim so a valid retry succeeds
    let bad = post_webhook(
        &app,
        TEST_SECRET,
        "push",
        Some("retry-delivery-001"),
        "not-json",
    )
    .await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    let retry = post_webhook(
        &app,
        TEST_SECRET,
        "push",
        Some("retry-delivery-001"),
        &push_body,
    )
    .await;
    assert_eq!(retry.status(), StatusCode::ACCEPTED);
    assert_eq!(response_json(retry).await["status"], "queued");
}

#[tokio::test]
async fn test_webhook_push_ignored_conditions() {
    let app = create_app(AppState::in_memory_with_secret(TEST_SECRET.to_string()));
    create_repo_project(&app, "https://github.com/octocat/tracked-repo", "main").await;

    let cases = [
        (
            "refs/heads/main",
            "aabbcc",
            "unknown/different-repo",
            "ignored_untracked_repo",
        ),
        (
            "refs/heads/feature-branch",
            "ddeeff",
            "octocat/tracked-repo",
            "ignored_non_default_branch",
        ),
        (
            "refs/heads/main",
            "0000000000000000000000000000000000000000",
            "octocat/tracked-repo",
            "ignored_branch_deletion",
        ),
    ];

    for (git_ref, after, repo, expected_status) in cases {
        let body = json!({
            "ref": git_ref,
            "after": after,
            "repository": { "full_name": repo }
        })
        .to_string();
        let res = post_webhook(&app, TEST_SECRET, "push", None, &body).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(response_json(res).await["status"], expected_status);
    }
}

#[tokio::test]
async fn test_webhook_push_propagates_root_dir_and_links_github_app_installation() {
    let queue = Arc::new(MemoryJobQueue::new());
    let state = AppState::in_memory_with_secret(TEST_SECRET.to_string()).with_queue(queue.clone());
    let app = create_app(state);

    let created = create_project_api(
        &app,
        json!({
            "name": "online-buzzer-backend",
            "repo_url": "https://github.com/AryanSharma48/Online-Buzzer",
            "default_branch": "main",
            "root_dir": "./backend/"
        }),
    )
    .await;
    assert_eq!(created["root_dir"], "backend");
    let project_id = created["id"].as_str().unwrap();

    let push_body = json!({
        "ref": "refs/heads/main",
        "after": "deadbeef1234567890",
        "repository": { "full_name": "AryanSharma48/Online-Buzzer" },
        "installation": { "id": 98765 }
    })
    .to_string();
    let res = post_webhook(
        &app,
        TEST_SECRET,
        "push",
        Some("delivery-monorepo-1"),
        &push_body,
    )
    .await;
    assert_eq!(res.status(), StatusCode::ACCEPTED);

    let dequeued = queue.dequeue().await.unwrap().unwrap();
    assert_eq!(dequeued.commit_sha, "deadbeef1234567890");
    assert_eq!(dequeued.root_dir.as_deref(), Some("backend"));

    let proj = response_json(get(&app, &format!("/projects/{project_id}")).await).await;
    assert_eq!(proj["github_installation_id"], 98765);
}

#[tokio::test]
async fn test_github_app_installation_events_sync_and_clear_installation_id() {
    let app = create_app(AppState::in_memory_with_secret(TEST_SECRET.to_string()));
    let project_id =
        create_repo_project(&app, "https://github.com/octocat/install-sync", "main").await;

    let steps: Vec<(&str, &str, Value, Option<i64>)> = vec![
        (
            "installation_repositories",
            "del-inst-1",
            json!({
                "action": "added",
                "installation": { "id": 4242 },
                "repositories_added": [{ "full_name": "octocat/install-sync" }],
                "repositories_removed": []
            }),
            Some(4242),
        ),
        (
            "installation_repositories",
            "del-inst-2",
            json!({
                "action": "removed",
                "installation": { "id": 4242 },
                "repositories_added": [],
                "repositories_removed": [{ "full_name": "octocat/install-sync" }]
            }),
            None,
        ),
        (
            "installation",
            "del-inst-3",
            json!({
                "action": "created",
                "installation": { "id": 5555 },
                "repositories": [{ "full_name": "octocat/install-sync" }]
            }),
            Some(5555),
        ),
        (
            "installation",
            "del-inst-3b",
            json!({
                "action": "suspend",
                "installation": { "id": 5555 },
                "repositories": []
            }),
            None,
        ),
        (
            "installation",
            "del-inst-3c",
            json!({
                "action": "unsuspend",
                "installation": { "id": 5555 },
                "repositories": [{ "full_name": "octocat/install-sync" }]
            }),
            Some(5555),
        ),
        (
            "installation",
            "del-inst-4",
            json!({
                "action": "deleted",
                "installation": { "id": 5555 },
                "repositories": []
            }),
            None,
        ),
        (
            "push",
            "del-inst-5",
            json!({
                "ref": "refs/heads/feature-branch",
                "after": "1234567890abcdef",
                "repository": { "full_name": "octocat/install-sync" },
                "installation": { "id": 7777 }
            }),
            Some(7777),
        ),
    ];

    for (event, delivery, payload, expected_id) in steps {
        let res = post_webhook(
            &app,
            TEST_SECRET,
            event,
            Some(delivery),
            &payload.to_string(),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let proj = response_json(get(&app, &format!("/projects/{project_id}")).await).await;
        assert_eq!(proj["github_installation_id"].as_i64(), expected_id);
    }
}
