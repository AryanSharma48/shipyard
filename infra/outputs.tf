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

output "apprunner_ecr_access_role_arn" {
  description = "IAM role ARN passed to App Runner for ECR image pulls"
  value       = aws_iam_role.apprunner_ecr_access.arn
}

output "apprunner_auto_scaling_configuration_arn" {
  description = "App Runner capped auto-scaling configuration ARN"
  value       = aws_apprunner_auto_scaling_configuration_version.default.arn
}

output "control_plane_policy_arn" {
  description = "IAM policy ARN to attach to the control plane EC2 role"
  value       = aws_iam_policy.control_plane.arn
}
