-- Shipyard Cloud: Add aws_ecs_fargate as default deployment target_type
-- Preserves prior migration checksums for existing databases.

ALTER TABLE deployments
    DROP CONSTRAINT IF EXISTS check_deployment_target;

ALTER TABLE deployments
    ALTER COLUMN target_type SET DEFAULT 'aws_ecs_fargate';

ALTER TABLE deployments
    ADD CONSTRAINT check_deployment_target CHECK (
        target_type IN ('aws_ecs_fargate', 'aws_app_runner')
    );
