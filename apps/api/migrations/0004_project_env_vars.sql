-- Shipyard Cloud: Per-project/environment runtime environment variables (PRD.md § 2.2, § 6 Milestone 4)

CREATE TABLE IF NOT EXISTS project_env_vars (
    project_id UUID NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    environment VARCHAR(100) NOT NULL DEFAULT 'production',
    key VARCHAR(255) NOT NULL,
    value TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (project_id, environment, key)
);
