-- Scope environment variables by build target ('frontend' vs 'backend') so full-stack
-- projects isolate static frontend build variables from backend container secrets.

ALTER TABLE project_env_vars
    ADD COLUMN IF NOT EXISTS target VARCHAR(16) NOT NULL DEFAULT 'backend';

UPDATE project_env_vars e
SET target = 'frontend'
FROM projects p
WHERE p.id = e.project_id
  AND p.project_mode = 'static';

ALTER TABLE project_env_vars
    DROP CONSTRAINT IF EXISTS project_env_vars_pkey;

ALTER TABLE project_env_vars
    ADD PRIMARY KEY (project_id, environment, target, key);

ALTER TABLE project_env_vars
    DROP CONSTRAINT IF EXISTS project_env_vars_target_check;

ALTER TABLE project_env_vars
    ADD CONSTRAINT project_env_vars_target_check
    CHECK (target IN ('frontend', 'backend'));
