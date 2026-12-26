-- Track the R2 frontend deploy folder on each deployment so atomic KV flips
-- and synchronized rollbacks keep frontend and backend releases matched.

ALTER TABLE deployments
    ADD COLUMN IF NOT EXISTS frontend_deploy_prefix TEXT;
