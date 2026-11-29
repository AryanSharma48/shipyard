output "sqs_queue_url" {
  description = "SQS build queue URL (set as SQS_QUEUE_URL)"
  value       = aws_sqs_queue.build_queue.url
}

output "sqs_dlq_url" {
  description = "SQS dead-letter queue URL"
  value       = aws_sqs_queue.build_dlq.url
}

output "ecr_repository_url" {
  description = "Amazon ECR repository URI for managed apps"
  value       = aws_ecr_repository.apps.repository_url
}

output "codebuild_project_name" {
  description = "AWS CodeBuild project name"
  value       = aws_codebuild_project.builder.name
}

output "ecs_cluster_name" {
  description = "Amazon ECS cluster name (set as ECS_CLUSTER_NAME)"
  value       = aws_ecs_cluster.apps.name
}

output "ecs_task_execution_role_arn" {
  description = "IAM role ARN for ECS tasks (set as ECS_TASK_EXECUTION_ROLE_ARN)"
  value       = aws_iam_role.ecs_task_execution.arn
}

output "ecs_security_group_id" {
  description = "Security group ID for ECS tasks (set as ECS_SECURITY_GROUP_ID)"
  value       = aws_security_group.apps.id
}

output "ecs_subnet_ids" {
  description = "Comma-separated subnet IDs for ECS tasks (set as ECS_SUBNET_IDS)"
  value       = join(",", data.aws_subnets.default.ids)
}

output "ecs_log_group_name" {
  description = "CloudWatch log group for ECS tasks (set as ECS_LOG_GROUP_NAME)"
  value       = aws_cloudwatch_log_group.apps.name
}

output "control_plane_policy_arn" {
  description = "IAM policy ARN to attach to the control plane EC2 role"
  value       = aws_iam_policy.control_plane.arn
}
