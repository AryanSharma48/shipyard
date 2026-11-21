-- Shipyard Cloud: Align deployment target_type with AWS App Runner
-- Preserves 0001_initial_schema.sql checksum integrity for existing databases.

ALTER TABLE deployments
    DROP CONSTRAINT IF EXISTS check_deployment_target;

UPDATE deployments
SET target_type = 'aws_app_runner'
WHERE target_type IN ('hosted_ecs', 'customer_aws_ecs');

ALTER TABLE deployments
    ALTER COLUMN target_type SET DEFAULT 'aws_app_runner';

ALTER TABLE deployments
    ADD CONSTRAINT check_deployment_target CHECK (
        target_type IN ('aws_app_runner')
    );
