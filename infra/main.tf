terraform {
  required_version = ">= 1.5.0"

  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 5.0"
    }
  }
}

provider "aws" {
  region = var.aws_region
}

# --- SQS Build Queue & Dead-Letter Queue (PRD.md § 1.3, § 6 Milestone 4) ---

resource "aws_sqs_queue" "build_dlq" {
  name                      = "${var.project_prefix}-build-dlq"
  message_retention_seconds = 1209600
}

resource "aws_sqs_queue" "build_queue" {
  name                       = "${var.project_prefix}-build-queue"
  visibility_timeout_seconds = 600
  receive_wait_time_seconds  = 10

  redrive_policy = jsonencode({
    deadLetterTargetArn = aws_sqs_queue.build_dlq.arn
    maxReceiveCount     = 3
  })
}

# --- Amazon ECR Repository & Lifecycle Retention ---

resource "aws_ecr_repository" "apps" {
  name                 = "${var.project_prefix}-apps"
  image_tag_mutability = "MUTABLE"

  image_scanning_configuration {
    scan_on_push = true
  }
}

resource "aws_ecr_lifecycle_policy" "apps" {
  repository = aws_ecr_repository.apps.name

  policy = jsonencode({
    rules = [
      {
        rulePriority = 1
        description  = "Protect active project deployment tags up to safety limit"
        selection = {
          tagStatus     = "tagged"
          tagPrefixList = ["active-"]
          countType     = "imageCountMoreThan"
          countNumber   = var.ecr_max_image_count
        }
        action = {
          type = "expire"
        }
      },
      {
        rulePriority = 2
        description  = "Safety-net cap on remaining historical container images"
        selection = {
          tagStatus   = "any"
          countType   = "imageCountMoreThan"
          countNumber = var.ecr_max_image_count
        }
        action = {
          type = "expire"
        }
      }
    ]
  })
}

# --- AWS CodeBuild Isolated Container Builder (PRD.md § 5, § 6 Milestone 4) ---

resource "aws_iam_role" "codebuild" {
  name = "${var.project_prefix}-codebuild-role"

  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect = "Allow"
        Principal = {
          Service = "codebuild.amazonaws.com"
        }
        Action = "sts:AssumeRole"
      }
    ]
  })
}

resource "aws_iam_role_policy" "codebuild" {
  name = "${var.project_prefix}-codebuild-policy"
  role = aws_iam_role.codebuild.id

  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect   = "Allow"
        Action   = ["ecr:GetAuthorizationToken"]
        Resource = "*"
      },
      {
        Effect = "Allow"
        Action = [
          "ecr:BatchCheckLayerAvailability",
          "ecr:CompleteLayerUpload",
          "ecr:GetDownloadUrlForLayer",
          "ecr:InitiateLayerUpload",
          "ecr:PutImage",
          "ecr:UploadLayerPart"
        ]
        Resource = aws_ecr_repository.apps.arn
      },
      {
        Effect = "Allow"
        Action = [
          "logs:CreateLogGroup",
          "logs:CreateLogStream",
          "logs:PutLogEvents"
        ]
        Resource = "*"
      }
    ]
  })
}

resource "aws_codebuild_project" "builder" {
  name          = "${var.project_prefix}-builder"
  service_role  = aws_iam_role.codebuild.arn
  build_timeout = 15

  artifacts {
    type = "NO_ARTIFACTS"
  }

  environment {
    compute_type    = "BUILD_GENERAL1_SMALL"
    image           = "aws/codebuild/standard:7.0"
    type            = "LINUX_CONTAINER"
    privileged_mode = true
  }

  source {
    type      = "NO_SOURCE"
    buildspec = <<-EOT
      version: 0.2
      phases:
        build:
          commands:
            - echo "Buildspec overridden per build job"
    EOT
  }
}

# --- Default VPC & Subnets (for Fargate Spot public tasks, no ALB cost) ---

data "aws_vpc" "default" {
  default = true
}

data "aws_subnets" "default" {
  filter {
    name   = "vpc-id"
    values = [data.aws_vpc.default.id]
  }
}

# --- Amazon ECS Fargate Spot Runtime (PRD.md § 2.2, § 6 Milestone 4) ---

resource "aws_ecs_cluster" "apps" {
  name = "${var.project_prefix}-cluster"
}

resource "aws_ecs_cluster_capacity_providers" "apps" {
  cluster_name       = aws_ecs_cluster.apps.name
  capacity_providers = ["FARGATE_SPOT", "FARGATE"]

  default_capacity_provider_strategy {
    capacity_provider = "FARGATE_SPOT"
    weight            = 1
  }
}

resource "aws_iam_role" "ecs_task_execution" {
  name = "${var.project_prefix}-ecs-task-execution-role"

  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect = "Allow"
        Principal = {
          Service = "ecs-tasks.amazonaws.com"
        }
        Action = "sts:AssumeRole"
      }
    ]
  })
}

resource "aws_iam_role_policy_attachment" "ecs_task_execution" {
  role       = aws_iam_role.ecs_task_execution.name
  policy_arn = "arn:aws:iam::aws:policy/service-role/AmazonECSTaskExecutionRolePolicy"
}

resource "aws_cloudwatch_log_group" "apps" {
  name              = "/ecs/${var.project_prefix}-apps"
  retention_in_days = 7
}

resource "aws_security_group" "apps" {
  name        = "${var.project_prefix}-ecs-apps-sg"
  description = "Allow inbound app traffic on ECS container port"
  vpc_id      = data.aws_vpc.default.id

  ingress {
    from_port   = var.ecs_container_port
    to_port     = var.ecs_container_port
    protocol    = "tcp"
    cidr_blocks = ["0.0.0.0/0"]
  }

  egress {
    from_port   = 0
    to_port     = 0
    protocol    = "-1"
    cidr_blocks = ["0.0.0.0/0"]
  }
}

# --- Control Plane IAM Policy (attach to EC2 instance profile) ---

resource "aws_iam_policy" "control_plane" {
  name        = "${var.project_prefix}-control-plane-policy"
  description = "Least-privilege AWS permissions for the Shipyard control plane"

  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect = "Allow"
        Action = [
          "sqs:SendMessage",
          "sqs:ReceiveMessage",
          "sqs:DeleteMessage",
          "sqs:GetQueueAttributes"
        ]
        Resource = [
          aws_sqs_queue.build_queue.arn,
          aws_sqs_queue.build_dlq.arn
        ]
      },
      {
        Effect = "Allow"
        Action = [
          "codebuild:StartBuild",
          "codebuild:BatchGetBuilds"
        ]
        Resource = aws_codebuild_project.builder.arn
      },
      {
        Effect = "Allow"
        Action = [
          "ecr:DescribeImages",
          "ecr:DescribeRepositories",
          "ecr:BatchGetImage",
          "ecr:PutImage",
          "ecr:BatchDeleteImage"
        ]
        Resource = aws_ecr_repository.apps.arn
      },
      {
        Effect = "Allow"
        Action = [
          "ecs:*",
          "ec2:DescribeNetworkInterfaces"
        ]
        Resource = "*"
      },
      {
        Effect   = "Allow"
        Action   = ["iam:PassRole"]
        Resource = aws_iam_role.ecs_task_execution.arn
      },
      {
        Effect = "Allow"
        Action = [
          "logs:FilterLogEvents",
          "logs:GetLogEvents",
          "logs:DescribeLogStreams"
        ]
        Resource = "*"
      }
    ]
  })
}

resource "aws_iam_user_policy_attachment" "control_plane_user" {
  count      = var.control_plane_iam_user_name != "" ? 1 : 0
  user       = var.control_plane_iam_user_name
  policy_arn = aws_iam_policy.control_plane.arn
}

resource "aws_iam_role_policy_attachment" "control_plane_role" {
  count      = var.control_plane_iam_role_name != "" ? 1 : 0
  role       = var.control_plane_iam_role_name
  policy_arn = aws_iam_policy.control_plane.arn
}
