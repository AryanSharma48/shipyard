# Shipyard Cloud — Full-Stack, Edge Caching, Telemetry & Eval Gate Plan

> Temporary working plan. Review and confirm phase by phase before implementation.

## Locked-In Decisions

- **Project modes:** `static` (R2 only), `backend` (Fargate only), `fullstack` (R2 frontend + Fargate backend on one domain).
- **Full-stack repos:** Support both monorepo (different root dirs) and two separate repos. Pushing to just the frontend repo in a separate-repo setup redeploys only the frontend and reuses the live backend version.
- **Domain:** Hosted on Cloudflare, using wildcard routing (`*.yourdomain.dev`).
- **Route prefix:** `/api/*` forwarded verbatim (do **not** strip `/api` by default) to avoid `/api/api/*` bugs. Optional `strip_api_prefix` toggle per project (default `false`).
- **Edge caching:** **Opt-out** (`edge_cache_enabled = true` by default) with a per-project toggle and an explicit warning banner on the deploy/new-project page when deploying a backend.
  - Safety guardrail: still bypass cache when `Authorization`/`Cookie` headers or `Cache-Control: private`/`no-store` are present unless explicitly overridden, so one user's response cannot leak to another.
- **Compute caps:** **Per-user only** (configurable env/DB limit; exact numbers decided later). Static-only projects have no cap and stay online 24/7. Only `backend` and `fullstack` projects that run on Fargate count toward the cap.
- **Eval gate:** Opt-in via `shipyard.eval.json` in the repo. Normal apps without the file are unaffected.

---

## Phased Build Order (Dependency-Ordered)

### Phase 1 — Project Modes + R2 Static Uploads
- Extend project model/schema for `project_mode` (`static` | `backend` | `fullstack`), `frontend_repo_url`, `frontend_root_dir`, `frontend_build_output`, `backend_root_dir`, `strip_api_prefix`, `edge_cache_enabled`, and `subdomain`.
- Reuse existing SQS + CodeBuild pipeline for static builds.
- Upload built frontend assets directly from CodeBuild to **Cloudflare R2** using the S3-compatible CLI (`aws s3 sync`) into immutable versioned folders (`<project>/<deploy-id>/`).
- Prune stale R2 deploy folders (keep active + last `5` deploys per project).

### Phase 2 — Multi-Tenant Cloudflare Worker + Single Domain (Zero CORS)
- Create one multi-tenant Cloudflare Worker serving `*.yourdomain.dev`.
- Route `/*` to R2 using the active deploy prefix, with **SPA fallback**:
  - Unknown page route (no file extension, e.g. `/settings`) -> serve `index.html` with status `200`.
  - Missing static asset (has extension, e.g. `/assets/missing.js`) -> return real `404`.
- Route `/api/*` to the live Fargate backend verbatim (or strip `/api` when `strip_api_prefix = true`).
- Same origin eliminates CORS errors and keeps auth cookies working automatically.

### Phase 3 — Coordinated Atomic Deploys & Synchronized Rollbacks (KV Pointer Flip)
- Build/upload frontend (R2) and backend (ECR -> Fargate) in parallel without touching live traffic.
- Store **one single KV pointer** per project in Cloudflare KV:
  - `active_deploy` (R2 folder prefix)
  - `backend_url` (active Fargate URL)
  - `cache_enabled`
  - `strip_api_prefix`
- Flip the single KV pointer only after backend `/health` (and evals, if present) pass.
- Synchronized rollback flips the KV pointer back to the previous deploy so frontend and backend stay matched.
- Separate-repo frontend-only push reuses the existing `backend_url` without restarting Fargate.

### Phase 4 — Telemetry Pipeline (Compute + Edge Metrics)
- Record every Fargate task start/stop in Postgres (`compute_usage_events`) for `backend` and `fullstack` projects only -> feeds per-user monthly runtime/cost/wake tracking.
- Receive batched, non-blocking edge metrics from the Worker via `waitUntil` (`request_count`, `cache_hit_count`, `status_2xx/4xx/5xx`, `latency_sum_ms`, `latency_p95_ms`).
- Expose read endpoints for project telemetry and per-user compute usage vs cap.

### Phase 5 — Opt-Out Edge Caching + Predictive Pre-Warming + Bot Guard + Per-User Compute Caps
- **Opt-out `GET /api/*` caching** at the Worker with automatic invalidation on `POST`, `PUT`, `DELETE`, and `PATCH` to matching paths.
- **Predictive pre-warming:** When a real browser opens a sleeping app's frontend, serve R2 immediately and send a background wake call (`waitUntil`) so Fargate boots while the user reads the page.
- **Bot guard:** Never wake Fargate on `HEAD`, `/health`, fresh cache hits, or non-browser pings. Trigger wakes using real-browser signals (`Sec-Fetch-*` headers / JS load beacon).
- **Per-user compute caps:** Before waking any `backend` or `fullstack` Fargate task, check the owner's monthly usage against their configurable limit. Static-only projects remain uncapped and live 24/7.

### Phase 6 — Opt-In Eval-Gated Rollouts (`shipyard.eval.json`)
- Extend the deploy gate:
  `Build -> Boot -> /health -> Run shipyard.eval.json -> Flip KV Pointer or Auto-Rollback`
- Black-box HTTP checks against the candidate Fargate container before promoting live traffic:
  - HTTP status `200`
  - `max_latency_ms`
  - `expect_contains` / `expect_not_contains`
  - `expect_json_path`
  - `min_pass_rate`
- Store `eval_status`, `eval_pass_rate`, and `eval_summary` (failed cases) on the deployment record; trigger existing auto-rollback on failure.
- Optional future extension: LLM-as-judge checks after deterministic checks are solid.

---

## Schema & API Changes

### Migration: `apps/api/migrations/0013_fullstack_r2_telemetry.sql`
- Extend `projects`:
  - `project_mode` (`static` | `backend` | `fullstack`, default `backend`)
  - `frontend_repo_url`, `frontend_root_dir`, `frontend_build_output` (nullable)
  - `backend_root_dir` (nullable)
  - `strip_api_prefix` (bool, default `false`)
  - `edge_cache_enabled` (bool, default `true`)
  - `subdomain` (unique slug)
- Extend `deployments`:
  - `frontend_deploy_prefix` (nullable)
  - `eval_status`, `eval_pass_rate`, `eval_summary` (nullable JSON)
- New tables:
  - `compute_usage_events` (`id`, `user_id`, `project_id`, `deployment_id`, `started_at`, `stopped_at`, `duration_seconds`, `reason`)
  - `edge_telemetry_rollups` (`project_id`, `bucket_hour`, `request_count`, `cache_hit_count`, `status_2xx`, `status_4xx`, `status_5xx`, `latency_sum_ms`, `latency_p95_ms`)
  - `user_limits` (`user_id`, `monthly_fargate_seconds_limit` nullable/configurable, `updated_at`)

### API Endpoints
- `POST /projects`, `PATCH /projects/{id}` — mode, frontend repo/dir, `strip_api_prefix`, `edge_cache_enabled`, `subdomain`.
- `POST /webhooks/github` — detect frontend repo, backend repo, or both, and enqueue matching builds.
- `POST /internal/edge/telemetry` — batched metrics ingestion from Worker (shared internal secret).
- `POST /internal/edge/wake/{project_id}` — pre-warm wake endpoint (bot guard + per-user compute cap check).
- `GET /projects/{id}/telemetry` & `GET /usage` — edge metrics and per-user Fargate usage vs cap.

---

## Exact Files to Create or Modify

### Create
- `apps/api/migrations/0013_fullstack_r2_telemetry.sql`
- `apps/api/src/cloudflare.rs` — KV pointer PUT/DELETE + R2 folder pruning helper
- `apps/api/src/eval_runner.rs` — `shipyard.eval.json` parser and black-box HTTP evaluator
- `apps/api/src/routes/telemetry.rs` — internal Worker telemetry/wake routes + read APIs
- `apps/edge-worker/wrangler.toml`
- `apps/edge-worker/src/index.ts`
- `apps/api/tests/eval_runner_test.rs`
- `apps/api/tests/edge_telemetry_test.rs`

### Modify
- `apps/api/src/models/project.rs`, `apps/api/src/models/deployment.rs`, `apps/api/src/models/mod.rs`
- `apps/api/src/store/` (memory + Postgres implementations)
- `apps/api/src/builder/codebuild.rs`, `apps/api/src/builder/worker.rs`
- `apps/api/src/adapter/ecs/tasks.rs`
- `apps/api/src/orchestrator.rs`
- `apps/api/src/routes/deployments.rs`, `apps/api/src/routes/webhooks.rs` (plus project/router wiring)
- `infra/main.tf`, `infra/variables.tf`, `infra/outputs.tf`
- `apps/web/src/services/api.ts`
- `apps/web/src/pages/new-project-page.tsx` (mode picker, repo/dir inputs, `strip_api_prefix`, opt-out edge cache toggle + warning banner)
- `apps/web/src/pages/project-settings-page.tsx` (cache toggle, prefix toggle, frontend/backend dirs, per-user compute usage vs cap)
- `apps/web/src/pages/project-deployments-page.tsx` (coordinated frontend/backend sync status + eval gate results)

---

## Edge Cases to Preserve
- Existing backend-only projects default to `project_mode = "backend"` and keep working unchanged.
- Never delete an old R2 deploy folder while KV still points to it.
- Separate-repo frontend-only push reuses the active `backend_url` in KV without restarting Fargate.
- Compute cap reached -> refuse new Fargate wakes cleanly; static R2 frontends remain live 24/7.
- Worker telemetry failures inside `waitUntil` must never fail or slow down user requests.
- Web UI follows `design/DESIGN.md` tokens/components (use semantic `warning-surface` / `Alert` for the opt-out edge cache warning banner; no raw `red-*`/`amber-*` colors).

---

## Verification Commands (Per Phase)
- Backend:
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace --locked`
- Frontend:
  - `npm --prefix apps/web run build`
  - `npm --prefix apps/web run test`
  - `node .agents/skills/auteur/scripts/slopscan.mjs apps/web/src`
- Edge Worker:
  - `wrangler deploy --dry-run`
  - Local `wrangler dev` smoke check (SPA fallback, `/api/*` passthrough, cache hit/invalidation, wake trigger)

---

## Explicitly Out of Scope (For Now)
- LLM Gateway / token loop circuit breaker
- MCP server wrapper
- LLM-as-judge eval checks
- Final numeric value for `monthly_fargate_seconds_limit` (keep configurable via env/DB until decided)
