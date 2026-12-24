-- Project modes (static / backend / fullstack), separate frontend repo support,
-- R2 static artifact prefixes, and edge routing/caching flags.

ALTER TABLE projects
    ADD COLUMN IF NOT EXISTS project_mode TEXT NOT NULL DEFAULT 'backend'
        CHECK (project_mode IN ('static', 'backend', 'fullstack')),
    ADD COLUMN IF NOT EXISTS frontend_repo_url TEXT,
    ADD COLUMN IF NOT EXISTS frontend_repo_full_name TEXT,
    ADD COLUMN IF NOT EXISTS frontend_root_dir TEXT,
    ADD COLUMN IF NOT EXISTS frontend_build_output TEXT,
    ADD COLUMN IF NOT EXISTS backend_root_dir TEXT,
    ADD COLUMN IF NOT EXISTS strip_api_prefix BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN IF NOT EXISTS edge_cache_enabled BOOLEAN NOT NULL DEFAULT TRUE,
    ADD COLUMN IF NOT EXISTS subdomain TEXT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_projects_frontend_repo_full_name_unique
    ON projects (frontend_repo_full_name)
    WHERE frontend_repo_full_name IS NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS idx_projects_subdomain_unique
    ON projects (LOWER(subdomain))
    WHERE subdomain IS NOT NULL;

ALTER TABLE builds
    ADD COLUMN IF NOT EXISTS build_target TEXT NOT NULL DEFAULT 'backend'
        CHECK (build_target IN ('backend', 'frontend')),
    ADD COLUMN IF NOT EXISTS artifact_prefix TEXT,
    ADD COLUMN IF NOT EXISTS delivery_id TEXT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_builds_project_delivery_target_unique
    ON builds (project_id, delivery_id, build_target)
    WHERE delivery_id IS NOT NULL AND status <> 'cancelled';
