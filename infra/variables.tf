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
  description = "Safety-net maximum image count in ECR lifecycle policy (control plane prunes to 25)"
  type        = number
  default     = 30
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

variable "ecs_container_port" {
  description = "Default TCP port exposed by managed ECS Fargate containers"
  type        = number
  default     = 3000
}
