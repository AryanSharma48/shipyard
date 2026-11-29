# Shipyard Cloud

A Rust-powered cloud-native deployment control plane for Node.js, Python, and custom-Dockerfile web services and APIs, providing reproducible releases, per-project runtime environment variables, GitHub push-to-deploy webhooks, PostgreSQL persistence, health-gated rollouts, and verified host deployments on AWS infrastructure.

For the full product and architectural specification, see [PRD.md](PRD.md).

---

## Architecture

Shipyard separates control plane self-deployment (GitHub Actions -> S3 -> AWS SSM -> EC2) from managed application deployments (GitHub Webhook -> Rust Control Plane -> Build Worker -> Runtime Adapter).

```mermaid
flowchart TD
    Tag[Git Tag v*] --> CI[GitHub Actions: Test & Build]
    CI --> S3[(Amazon S3)]
    CI --> SSM[AWS Systems Manager]
    SSM --> Host[EC2: /opt/shipyard/deploy.sh]
    S3 -.->|Pull Binary| Host
    Host --> Check{Health Check}
    Check -->|Pass| Active[Deployment Confirmed]
    Check -->|Fail| Rollback[Automatic Rollback]
```

### Managed Application Pipeline

```mermaid
flowchart TD
    Webhook[POST /webhooks/github] --> API[Shipyard API - Axum/Tokio]
    API --> PG[(PostgreSQL / Neon via sqlx)]
    API --> Queue[JobQueue - Memory / SQS]
    Queue --> Worker[BuildWorker - NodeDetector + DockerfileGenerator]
    Worker --> Orch[Deploy Orchestrator]
    Orch --> Adapter[RuntimeAdapter - Mock / AWS App Runner]
    Adapter --> Gate{Health Verification}
    Gate -->|Pass| Healthy[Healthy Release]
    Gate -->|Fail| AutoRB[Auto-Rollback to Prior Healthy Release]
```

---

## Technology Stack

| Component | Technology | Role |
| :--- | :--- | :--- |
| **Control Plane API** | Rust, Axum, Tokio | Asynchronous HTTP API, state machines, and webhook signature verification |
| **Persistence** | PostgreSQL (Neon), SQLx | Connection-pooled storage (`PgProjectStore`) and embedded schema migrations |
| **Build Engine** | Rust + AWS CodeBuild | Auto-detects Node.js (`npm`, `pnpm`, `yarn`) and Python, supports custom `Dockerfile`s, and builds hardened images |
| **CI/CD** | GitHub Actions | Automated formatting, testing (`cargo test --locked`), and release packaging |
| **Compute** | AWS EC2 (Ubuntu 24.04) | Hosts `shipyard.service` supervised by systemd behind Caddy HTTPS |
| **Artifacts** | Amazon S3 | Private bucket (`shipyard-artifacts-123`) storing release binaries by commit SHA |
| **Deployment** | AWS Systems Manager (SSM) | Outbound HTTPS command execution (`/opt/shipyard/deploy.sh`) with local rollback |

---

## API Reference

| Method | Path | Description |
| :--- | :--- | :--- |
| `GET` | `/health` | Control plane health probe (`{"status":"ok","service":"shipyard-api"}`) |
| `POST` | `/projects` | Register a project (`name`, `repo_url`, optional `default_branch`) |
| `GET` | `/projects` | List registered projects ordered by creation timestamp |
| `GET` | `/projects/{id}` | Retrieve a single project by UUID |
| `PUT` | `/projects/{id}/env` | Upsert project/environment runtime environment variables (returns masked values) |
| `GET` | `/projects/{id}/env` | List masked runtime environment variables for a project/environment |
| `DELETE` | `/projects/{id}/env/{key}` | Delete a runtime environment variable from a project/environment |
| `GET` | `/projects/{id}/builds` | List builds for a project |
| `GET` | `/builds/{id}` | Retrieve a build record and image digest (`sha256:...`) |
| `GET` | `/builds/{id}/logs` | Retrieve bounded build logs stored in PostgreSQL |
| `POST` | `/deployments` | Trigger a deployment (`project_id`, `commit_sha`, optional `build_id`, `environment`, `target_type`) |
| `GET` | `/deployments/{id}` | Retrieve deployment state and diagnostic `failure_reason` |
| `GET` | `/projects/{id}/deployments` | List deployment history for a project |
| `POST` | `/deployments/{id}/rollback` | Trigger rollback for a `failed` deployment (`Failed -> RollingBack -> RolledBack`) |
| `POST` | `/webhooks/github` | Verify `X-Hub-Signature-256`, deduplicate via `X-GitHub-Delivery`, and enqueue builds |

---

## Local Development

### Prerequisites

- Rust toolchain (stable, 2024 edition)
- Cargo
- Optional: PostgreSQL / Neon connection string in `.env` (falls back to `MemoryProjectStore` if `DATABASE_URL` is unset)

### Environment Variables

Copy `.env.example` to `.env`:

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
GITHUB_TOKEN=<optional-github-token-for-private-repos>
```

When `DATABASE_URL` is set, `shipyard-api` automatically runs embedded migrations from `apps/api/migrations/` on startup and persists all projects, builds, deployments, and processed webhook delivery IDs in PostgreSQL.

### Commands

```bash
# Check code formatting
cargo fmt --all -- --check

# Format codebase automatically
cargo fmt --all

# Run Clippy lints
cargo clippy --workspace --all-targets -- -D warnings

# Run all unit, route, build-engine, and PostgreSQL integration tests
cargo test --workspace --locked

# Start control plane locally (http://127.0.0.1:3000)
cargo run

# Build optimized release binary
cargo build --release --locked
```

---

## Release Procedure

To trigger an automated deployment to EC2 via `.github/workflows/release.yml`:

```bash
git tag v0.1.5
git push origin v0.1.5
```

GitHub Actions executes CI, uploads the Linux release binary to S3, and runs `/opt/shipyard/deploy.sh` via AWS SSM with health verification and automatic local rollback.

---

## Roadmap

| Milestone | Scope | Status |
| :--- | :--- | :--- |
| **Milestone 1** | Infrastructure & CI/CD Foundation (Rust API, GitHub Actions CI/Release, S3 artifacts, SSM EC2 deploy) | Completed |
| **Milestone 2** | Control Plane Domain & Build Engine (Projects/Builds/Deployments REST API, GitHub webhooks, `NodeDetector`, `DockerfileGenerator`, `BuildWorker`, auto-rollback) | Completed |
| **Milestone 3** | PostgreSQL Persistence & Database Migrations (`sqlx::migrate!`, `PgProjectStore` on Neon, restart durability, overlapping-deployment guard) | Completed |
| **Milestone 4** | AWS App Runner, CodeBuild & SQS Integration (`SqsJobQueue`, `AppRunnerRuntimeAdapter`, CodeBuild -> ECR, Node/Python + custom `Dockerfile`, per-project env vars, Terraform `infra/`) | In Progress |
| **Milestone 5** | Dashboard, Hybrid Observability & GitHub OAuth (`apps/web/` React + TypeScript + Vite UI, env var editor, CloudWatch runtime logs, GitHub OAuth) | Planned |
