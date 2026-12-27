-- Phase 4: Fargate compute usage tracking, hourly edge telemetry rollups, and per-user compute caps.

CREATE TABLE IF NOT EXISTS compute_usage_events (
    id UUID PRIMARY KEY,
    user_github_id BIGINT,
    project_id UUID NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    environment TEXT NOT NULL DEFAULT 'production',
    deployment_id UUID REFERENCES deployments(id) ON DELETE SET NULL,
    started_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    stopped_at TIMESTAMPTZ,
    duration_seconds BIGINT,
    start_reason TEXT NOT NULL DEFAULT 'deploy',
    stop_reason TEXT
);

CREATE INDEX IF NOT EXISTS idx_compute_usage_user_started
    ON compute_usage_events (user_github_id, started_at DESC);

CREATE INDEX IF NOT EXISTS idx_compute_usage_open_scope
    ON compute_usage_events (project_id, environment)
    WHERE stopped_at IS NULL;

CREATE TABLE IF NOT EXISTS edge_telemetry_rollups (
    project_id UUID NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    bucket_hour TIMESTAMPTZ NOT NULL,
    request_count BIGINT NOT NULL DEFAULT 0,
    cache_hit_count BIGINT NOT NULL DEFAULT 0,
    status_2xx BIGINT NOT NULL DEFAULT 0,
    status_4xx BIGINT NOT NULL DEFAULT 0,
    status_5xx BIGINT NOT NULL DEFAULT 0,
    latency_sum_ms BIGINT NOT NULL DEFAULT 0,
    latency_max_ms BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (project_id, bucket_hour)
);

CREATE INDEX IF NOT EXISTS idx_edge_telemetry_project_hour
    ON edge_telemetry_rollups (project_id, bucket_hour DESC);

CREATE TABLE IF NOT EXISTS user_limits (
    user_github_id BIGINT PRIMARY KEY,
    monthly_fargate_seconds_limit BIGINT,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
