# Shipyard Cloud

A Rust-powered cloud-native deployment control plane that builds Node.js, Python, and custom-`Dockerfile` web services from GitHub to AWS (`CodeBuild -> ECR -> ECS Fargate Spot`) with scoped runtime environment variables, health-gated rollouts, and automatic rollback on failure.

> [!NOTE]
> [PRD.md](PRD.md) is the canonical product specification, architecture reference, and milestone roadmap for Shipyard Cloud.

---

## Key Capabilities & Reliability Guarantees

- **Zero-Config & Custom Container Builds:** Auto-detects **Node.js** (`npm`, `pnpm`, `yarn`) and **Python** (`requirements.txt` / `pyproject.toml` for FastAPI, Flask, Django, Gunicorn) to synthesize hardened, non-root multi-stage Dockerfiles with `HEALTHCHECK` probes, or passes through a repository-provided `Dockerfile` directly.
- **Isolated AWS CodeBuild -> ECR Pipeline:** Untrusted repository builds never execute on the control plane host. `CodeBuildContainerRunner` triggers `shipyard-builder`, clones at the exact `commit_sha`, pushes to Amazon ECR (`shipyard-apps`), captures bounded CloudWatch Logs into PostgreSQL, and resolves immutable OCI image digests (`sha256:...`).
- **Scoped & Redacted Runtime Env Vars:** Project/environment runtime variables (`PUT`, `GET`, `DELETE /projects/{id}/env`) are isolated by `(project_id, environment)` and masked (`********`) on every HTTP read so secrets never leak.
- **Failure-Resilient Orchestration:** Supports SQS + Dead-Letter Queue (`shipyard-build-dlq`) recovery, HMAC-SHA256 webhook verification with `X-GitHub-Delivery` deduplication, per-environment overlapping-deployment conflict guards, and automated rollback (`Failed -> RollingBack -> RolledBack`) when health verification fails.
- **Active ECR Image Protection & Pruning:** When a deployment is marked `Healthy`, its image digest is tagged `active-<project_id>` in Amazon ECR so live releases are never garbage-collected. Stale images are pruned automatically, keeping at most five non-active images per project and a hard cap of 25 total images.

---

## Architecture

Shipyard separates **managed application deployments** (`Pipeline B`) from **control plane self-deployment** (`Pipeline A`).

### Managed Application Pipeline (Pipeline B)

```mermaid
flowchart TD
    Webhook["GitHub Push (POST /webhooks/github)"] --> API["Shipyard Control Plane (Axum + Tokio)"]
    API --> PG[("PostgreSQL / Neon (sqlx)")]
    API --> Queue["JobQueue (Memory / AWS SQS + DLQ)"]
    Queue --> Worker["BuildWorker + Runtime Detector"]
    Worker --> CodeBuild["AWS CodeBuild (shipyard-builder)"]
    CodeBuild --> ECR[("Amazon ECR (sha256 digest)")]
    CodeBuild --> CWLogs["CloudWatch Build Logs -> PostgreSQL"]
    Worker --> Orch["Deploy Orchestrator"]
    Orch --> Adapter["RuntimeAdapter (Mock / ECS Fargate Spot)"]
    Adapter --> Gate{"Health Verification"}
    Gate -->|Pass| Healthy["Healthy (Previous -> Superseded)"]
    Gate -->|Fail| Rollback["Auto-Rollback to Prior Healthy Release"]
```

### Control Plane Self-Deployment (Pipeline A)

```mermaid
flowchart LR
    Tag["Git Tag v*"] --> CI["GitHub Actions (fmt, test, release)"]
    CI --> S3[("Amazon S3 (shipyard-artifacts-123)")]
    CI --> SSM["AWS Systems Manager (SSM)"]
    SSM --> Host["EC2 Ubuntu 24.04 (/opt/shipyard/deploy.sh)"]
    S3 -.->|Pull Binary| Host
    Host --> Probe{"GET /health"}
    Probe -->|Pass| Live["shipyard.service Active"]
    Probe -->|Fail| LocalRB["Restore Previous Binary"]
```

---

## Repository Layout & Tech Stack

```text
shipyard-cloud/
├── apps/
│   └── api/                       # Rust / Axum control plane & build worker
│       ├── migrations/            # Embedded SQLx PostgreSQL migrations (0001–0006)
│       ├── src/
│       │   ├── adapter/           # RuntimeAdapter trait, MockRuntimeAdapter & EcsFargateRuntimeAdapter
│       │   ├── builder/           # Node/Python/Dockerfile detector, template generator, CodeBuild runner, worker
│       │   ├── models/            # Project, Build, Deployment, Environment, EnvVar domain models
│       │   ├── queue/             # JobQueue trait, MemoryJobQueue, SqsJobQueue
│       │   ├── routes/            # Axum HTTP handlers (health, projects, env_vars, builds, deployments, webhooks, proxy)
│       │   ├── store/             # ProjectStore trait, MemoryProjectStore, PgProjectStore
│       │   ├── aws.rs             # Shared zero-SDK AWS SigV4 HTTP client & CloudWatch Logs reader
│       │   ├── auth.rs            # Constant-time Bearer API key middleware
│       │   └── orchestrator.rs    # Deployment & auto-rollback state machine
│       └── tests/                 # Route, build engine, webhook, and PostgreSQL integration tests
├── infra/                         # Terraform IaC (SQS + DLQ, ECR lifecycle, CodeBuild, ECS Fargate Spot cluster, security group & IAM)
└── .github/workflows/             # CI, tagged EC2 release, and Terraform workflows
```

| Layer | Technology | Purpose |
| :--- | :--- | :--- |
| **Control Plane API** | Rust 2024, Axum 0.8, Tokio | HTTP routes, state machine validation, webhook verification, background worker |
| **Persistence** | PostgreSQL (Neon), SQLx 0.8 | Connection-pooled storage (`PgProjectStore`) and embedded migrations |
| **AWS Integration** | Custom SigV4 (`reqwest`, `hmac`, `sha2`) | Lightweight JSON-RPC client for SQS, CodeBuild, ECR, CloudWatch Logs, and ECS Fargate Spot |
| **Infrastructure** | Terraform (`infra/`) | Provisions SQS + DLQ, ECR repo & lifecycle policy, CodeBuild project, ECS Fargate Spot cluster, security group, and IAM roles |
| **Self-Deploy CI/CD** | GitHub Actions, S3, AWS SSM, systemd | Automated testing, release artifact upload, and health-checked EC2 updates |

---

## Getting Started

### Prerequisites

- Rust toolchain (`1.93+`, 2024 edition) and Cargo
- Optional: PostgreSQL / Neon connection string (`DATABASE_URL`)
- Optional: AWS infrastructure provisioned via `infra/` (`SQS_QUEUE_URL`, `ECR_REPOSITORY_URL`, IAM credentials)

> [!TIP]
> For local development and testing, `shipyard-api` requires zero external services. When `DATABASE_URL`, `SQS_QUEUE_URL`, and `ECR_REPOSITORY_URL` are unset, it automatically falls back to `MemoryProjectStore`, `MemoryJobQueue`, and `MockContainerRunner`.

### Configuration

Copy `.env.example` to `.env` and fill in the services you want enabled:

```env
DATABASE_URL=postgresql://<user>:<password>@<host>/<db>?sslmode=require
GITHUB_WEBHOOK_SECRET=<your-webhook-secret>
SHIPYARD_API_KEY=<operator-bearer-token>
SQS_QUEUE_URL=https://sqs.<region>.amazonaws.com/<account-id>/shipyard-build-queue
AWS_REGION=ap-southeast-2
AWS_ACCESS_KEY_ID=<aws-access-key-id>
AWS_SECRET_ACCESS_KEY=<aws-secret-access-key>
CODEBUILD_PROJECT_NAME=shipyard-builder
ECR_REPOSITORY_URL=<account-id>.dkr.ecr.<region>.amazonaws.com/shipyard-apps
ECS_CLUSTER_NAME=shipyard-cluster
ECS_TASK_EXECUTION_ROLE_ARN=<ecs-task-execution-role-arn>
ECS_SUBNET_IDS=<subnet-id-1>,<subnet-id-2>
ECS_SECURITY_GROUP_ID=<ecs-security-group-id>
ECS_LOG_GROUP_NAME=/ecs/shipyard-apps
ECS_PORT=3000
ECS_HEALTH_CHECK_PATH=/health
ECS_IDLE_TIMEOUT_SECS=900
SHIPYARD_PUBLIC_BASE_URL=http://127.0.0.1:3000
GITHUB_APP_ID=<optional-github-app-id>
GITHUB_APP_PRIVATE_KEY=<optional-pem-or-path-to-github-app-private-key>
```

### Local Commands

```bash
# Start the control plane API and background worker (http://127.0.0.1:3000)
cargo run

# Verify formatting and strict Clippy lints
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings

# Run all unit, route, build-engine, doctest, and PostgreSQL integration tests
cargo test --workspace --locked

# Build optimized release binary
cargo build --release --locked
```

### Provision AWS Infrastructure (Optional)

```bash
terraform -chdir=infra init
terraform -chdir=infra apply
```

---

## API Reference

> [!IMPORTANT]
> When `SHIPYARD_API_KEY` is configured, all control-plane endpoints below require `Authorization: Bearer <SHIPYARD_API_KEY>`. Only `GET /health`, HMAC-SHA256 verified `POST /webhooks/github`, and the `/apps/*` reverse proxy remain public.

| Method | Path | Description |
| :--- | :--- | :--- |
| `GET` | `/health` | Control plane health probe (`{"status":"ok","service":"shipyard-api"}`) |
| `POST` | `/projects` | Register a project (`name`, `repo_url`, optional `default_branch`, `root_dir`) |
| `GET` | `/projects` | List registered projects ordered by creation timestamp |
| `POST` | `/projects/inspect` | Inspect a GitHub repository (`repo_url`, optional `branch`) to detect runtime and root directory |
| `GET` | `/projects/{id}` | Retrieve a single project by UUID |
| `PATCH` | `/projects/{id}` | Update a project's `default_branch` and/or `root_dir` |
| `PUT` | `/projects/{id}/env` | Upsert project/environment runtime env vars (returns masked values) |
| `GET` | `/projects/{id}/env` | List masked runtime env vars (`?environment=production` default) |
| `DELETE` | `/projects/{id}/env/{key}` | Delete a runtime env var scoped to `?environment=` |
| `GET` | `/projects/{id}/builds` | List builds for a project |
| `GET` | `/builds/{id}` | Retrieve a build record and OCI image digest (`sha256:...`) |
| `GET` | `/builds/{id}/logs` | Retrieve bounded build logs stored in PostgreSQL |
| `POST` | `/deployments` | Trigger a deployment (`project_id`, `commit_sha`, optional `build_id`, `environment`, `target_type`) |
| `GET` | `/deployments/{id}` | Retrieve deployment state, live `target_url`, and diagnostic `failure_reason` |
| `GET` | `/projects/{id}/deployments` | List deployment history for a project |
| `POST` | `/deployments/{id}/rollback` | Trigger rollback for a `failed` deployment (`Failed -> RollingBack -> RolledBack`) |
| `POST` | `/webhooks/github` | Verify `X-Hub-Signature-256`, deduplicate via `X-GitHub-Delivery`, and enqueue builds |
| `ANY` | `/apps/{project_ref}` | Public reverse proxy to a project's live `production` runtime (by UUID or name/slug) |
| `ANY` | `/apps/{project_ref}/{*rest}` | Public reverse proxy forwarding sub-paths to a project's live runtime |

### Quick Example

```bash
# 1. Register a project
curl -s -X POST http://127.0.0.1:3000/projects \
  -H "Authorization: Bearer $SHIPYARD_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"name":"orders-api","repo_url":"https://github.com/org/orders-api"}'

# 2. Configure masked runtime environment variables for production
curl -s -X PUT "http://127.0.0.1:3000/projects/<PROJECT_ID>/env" \
  -H "Authorization: Bearer $SHIPYARD_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"environment":"production","variables":{"PORT":"3000","API_SECRET":"s3cr3t"}}'

# 3. Trigger a deployment
curl -s -X POST http://127.0.0.1:3000/deployments \
  -H "Authorization: Bearer $SHIPYARD_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"project_id":"<PROJECT_ID>","commit_sha":"a1b2c3d4","environment":"production"}'
```

---

## Roadmap

| Milestone | Scope | Status |
| :--- | :--- | :--- |
| **Milestone 1** | Infrastructure & CI/CD Foundation (Axum health API, GitHub Actions CI/Release, S3 artifacts, SSM EC2 deploy) | Completed |
| **Milestone 2** | Control Plane Domain & Build Engine (Projects/Builds/Deployments REST API, GitHub webhooks, `NodeDetector`, `DockerfileGenerator`, `BuildWorker`, auto-rollback) | Completed |
| **Milestone 3** | PostgreSQL Persistence & Database Migrations (`sqlx::migrate!`, `PgProjectStore` on Neon, restart durability, overlapping-deployment guard) | Completed |
| **Milestone 4** | AWS ECS Fargate Spot, CodeBuild & SQS Integration (Terraform `infra/`, `SqsJobQueue`, `SHIPYARD_API_KEY` guard, Python & custom `Dockerfile` detection, scoped env vars API, shared SigV4 client, `CodeBuildContainerRunner` -> ECR; `EcsFargateRuntimeAdapter` with health gating, 15-min idle scale-to-zero, and active ECR image protection) | Completed |
| **Milestone 5** | Dashboard, Hybrid Observability & GitHub OAuth (`apps/web/` React + TypeScript + Vite UI, env var editor, CloudWatch runtime logs, GitHub OAuth) | Planned |
