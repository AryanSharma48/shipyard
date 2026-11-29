variable "aws_region" {
  description = "AWS region where Shipyard resources are provisioned"
  type        = string
  default     = "ap-southeast-2"
}

variable "project_prefix" {
  description = "Naming prefix for Shipyard AWS resources"
  type        = string
  default     = "shipyard"
}

variable "ecr_max_image_count" {
  description = "Maximum number of container images retained in ECR"
  type        = number
  default     = 10
}

variable "control_plane_iam_user_name" {
  description = "Optional existing IAM user name to attach the control plane policy to"
  type        = string
  default     = ""
}

variable "control_plane_iam_role_name" {
  description = "Optional existing EC2 IAM role name to attach the control plane policy to"
  type        = string
  default     = ""
}

variable "apprunner_max_instances" {
  description = "Hard maximum number of container instances per App Runner service"
  type        = number
  default     = 2
}

variable "apprunner_max_concurrency" {
  description = "Concurrent requests per container instance before App Runner scales out"
  type        = number
  default     = 100
}
