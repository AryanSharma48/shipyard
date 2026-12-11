-- Indexed webhook lookup key: lowercased "owner/repo" with scheme/host/git@/.git stripped.
-- Generated so inserts do not need to change.
ALTER TABLE projects
    ADD COLUMN IF NOT EXISTS repo_full_name TEXT GENERATED ALWAYS AS (
        lower(
            regexp_replace(
                regexp_replace(
                    regexp_replace(trim(both '/' from repo_url), '^[A-Za-z][A-Za-z0-9+.-]*://[^/]+/', ''),
                    '^git@[^:]+:', ''
                ),
                '\.git$', ''
            )
        )
    ) STORED;

CREATE INDEX IF NOT EXISTS idx_projects_repo_full_name ON projects (repo_full_name);
