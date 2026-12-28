-- Preserve per-user monthly Fargate compute usage history when a project is deleted.
-- Dropping the cascading FK turns compute_usage_events into an append-only usage ledger
-- while retaining project_id as an audit reference.

ALTER TABLE compute_usage_events
    DROP CONSTRAINT IF EXISTS compute_usage_events_project_id_fkey;
