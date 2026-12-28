ALTER TABLE deployments
    ADD COLUMN IF NOT EXISTS eval_status TEXT CHECK (eval_status IN ('passed', 'failed', 'error')),
    ADD COLUMN IF NOT EXISTS eval_pass_rate DOUBLE PRECISION,
    ADD COLUMN IF NOT EXISTS eval_summary JSONB;
