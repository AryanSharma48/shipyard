-- Shipyard Cloud: Deployment metadata (build_id, environment, target_url) and PostgreSQL build logs

ALTER TABLE deployments
    ADD COLUMN IF NOT EXISTS build_id UUID REFERENCES builds(id) ON DELETE SET NULL,
    ADD COLUMN IF NOT EXISTS environment VARCHAR(100) NOT NULL DEFAULT 'production',
    ADD COLUMN IF NOT EXISTS target_url TEXT;

CREATE INDEX IF NOT EXISTS idx_deployments_project_env
    ON deployments (project_id, environment, created_at DESC);

CREATE TABLE IF NOT EXISTS build_logs (
    build_id UUID PRIMARY KEY REFERENCES builds(id) ON DELETE CASCADE,
    content TEXT NOT NULL,
    truncated BOOLEAN NOT NULL DEFAULT FALSE,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
