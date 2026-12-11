ALTER TABLE projects
    ADD COLUMN IF NOT EXISTS owner_username TEXT;

CREATE INDEX IF NOT EXISTS idx_projects_owner_username
    ON projects (LOWER(owner_username));
