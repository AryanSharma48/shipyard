ALTER TABLE projects
    ADD COLUMN IF NOT EXISTS github_installation_id BIGINT;

CREATE INDEX IF NOT EXISTS idx_projects_github_installation_id
    ON projects (github_installation_id)
    WHERE github_installation_id IS NOT NULL;
