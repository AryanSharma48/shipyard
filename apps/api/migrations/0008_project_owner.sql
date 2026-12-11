-- Per-user ownership. Authorization uses the immutable GitHub id; the username
-- is display-only so a GitHub rename cannot orphan or hand over a project.
-- No owner backfill: there is no pre-existing user data.
ALTER TABLE projects
    ADD COLUMN IF NOT EXISTS owner_github_id BIGINT,
    ADD COLUMN IF NOT EXISTS owner_username TEXT,
    ADD COLUMN IF NOT EXISTS slug TEXT;

-- Backfill slugs for any rows created before this column existed.
UPDATE projects
SET slug = COALESCE(
    NULLIF(trim(both '-' from lower(regexp_replace(trim(name), '[^a-zA-Z0-9]+', '-', 'g'))), ''),
    left(replace(id::text, '-', ''), 8)
)
WHERE slug IS NULL;

-- Slugs are global because /apps/{slug} is a public route; de-dupe before the unique index.
WITH ranked AS (
    SELECT id, slug, row_number() OVER (PARTITION BY LOWER(slug) ORDER BY created_at) AS rn
    FROM projects
    WHERE slug IS NOT NULL
)
UPDATE projects p
SET slug = r.slug || '-' || left(replace(p.id::text, '-', ''), 4)
FROM ranked r
WHERE p.id = r.id AND r.rn > 1;

CREATE INDEX IF NOT EXISTS idx_projects_owner_github_id ON projects (owner_github_id);
CREATE UNIQUE INDEX IF NOT EXISTS idx_projects_slug ON projects (LOWER(slug));
CREATE UNIQUE INDEX IF NOT EXISTS idx_projects_repo_url ON projects (LOWER(repo_url));
