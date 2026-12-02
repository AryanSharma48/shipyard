use super::EcsFargateRuntimeAdapter;
use crate::aws::SigV4Request;
use crate::error::ApiError;
use crate::models::{BuildStatus, Deployment};
use chrono::Utc;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Instant;

impl EcsFargateRuntimeAdapter {
    pub(super) async fn resolve_eni_public_ip(
        &self,
        eni_id: &str,
    ) -> Result<Option<String>, ApiError> {
        let form = format!(
            "Action=DescribeNetworkInterfaces&NetworkInterfaceId.1={eni_id}&Version=2016-11-15"
        );
        let sigv4_req = SigV4Request {
            method: "POST",
            url: &self.config.ec2_endpoint,
            service: "ec2",
            content_type: "application/x-www-form-urlencoded; charset=utf-8",
            target: None,
            body: form.as_bytes(),
        };
        let headers = self.aws.sign_headers(&sigv4_req, Utc::now())?;
        let resp = self
            .http
            .post(&self.config.ec2_endpoint)
            .headers(headers)
            .body(form)
            .send()
            .await
            .map_err(|err| ApiError::Internal(format!("AWS ec2 HTTP request failed: {err}")))?;

        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(ApiError::Internal(format!(
                "AWS ec2 DescribeNetworkInterfaces returned HTTP {status}: {text}"
            )));
        }

        Ok(extract_xml_tag(&text, "publicIp"))
    }

    pub(super) async fn resolve_image_identifier(
        &self,
        deployment: &Deployment,
    ) -> Result<String, ApiError> {
        let build = if let Some(build_id) = deployment.build_id {
            self.store
                .get_build(build_id)
                .await?
                .ok_or_else(|| ApiError::NotFound(format!("Build '{build_id}' not found")))?
        } else {
            self.store
                .list_builds_by_project(deployment.project_id)
                .await?
                .into_iter()
                .find(|b| {
                    b.status == BuildStatus::Succeeded
                        && b.commit_sha == deployment.commit_sha
                        && b.image_digest.is_some()
                })
                .ok_or_else(|| {
                    ApiError::BadRequest(format!(
                        "No succeeded build with ECR image digest found for commit '{}'",
                        deployment.commit_sha
                    ))
                })?
        };

        if build.project_id != deployment.project_id {
            return Err(ApiError::BadRequest(format!(
                "Build '{}' does not belong to project '{}'",
                build.id, deployment.project_id
            )));
        }

        let digest = build
            .image_digest
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .ok_or_else(|| {
                ApiError::BadRequest(format!(
                    "Build '{}' does not have a published ECR image digest",
                    build.id
                ))
            })?;

        if digest.starts_with("sha256:") {
            Ok(format!("{}@{digest}", self.config.ecr_repository_url))
        } else if digest.contains("@sha256:") {
            Ok(digest.to_string())
        } else {
            Err(ApiError::BadRequest(format!(
                "Build '{}' image digest '{}' is not an immutable sha256 digest",
                build.id, digest
            )))
        }
    }

    pub(super) async fn register_task_definition(
        &self,
        service_name: &str,
        image_identifier: &str,
        env_vars: &BTreeMap<String, String>,
    ) -> Result<String, ApiError> {
        let env_list: Vec<Value> = env_vars
            .iter()
            .map(|(k, v)| json!({ "name": k, "value": v }))
            .collect();

        let resp = self
            .ecs_rpc(
                "RegisterTaskDefinition",
                &json!({
                    "family": service_name,
                    "networkMode": "awsvpc",
                    "requiresCompatibilities": ["FARGATE"],
                    "cpu": "256",
                    "memory": "512",
                    "executionRoleArn": self.config.task_execution_role_arn,
                    "containerDefinitions": [{
                        "name": "app",
                        "image": image_identifier,
                        "essential": true,
                        "portMappings": [{
                            "containerPort": self.config.port,
                            "hostPort": self.config.port,
                            "protocol": "tcp",
                        }],
                        "environment": env_list,
                        "logConfiguration": {
                            "logDriver": "awslogs",
                            "options": {
                                "awslogs-group": self.config.log_group_name,
                                "awslogs-region": self.aws.region(),
                                "awslogs-stream-prefix": service_name,
                            }
                        }
                    }]
                }),
            )
            .await?;

        resp.get("taskDefinition")
            .and_then(|td| td.get("taskDefinitionArn"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .ok_or_else(|| {
                ApiError::Internal(
                    "ECS RegisterTaskDefinition response missing taskDefinition.taskDefinitionArn"
                        .to_string(),
                )
            })
    }

    pub(super) async fn describe_active_service(
        &self,
        service_name: &str,
    ) -> Result<Option<Value>, ApiError> {
        let resp = self
            .ecs_rpc(
                "DescribeServices",
                &json!({
                    "cluster": self.config.cluster_name,
                    "services": [service_name],
                }),
            )
            .await?;

        let service = resp
            .get("services")
            .and_then(|v| v.as_array())
            .and_then(|arr| {
                arr.iter().find(|svc| {
                    svc.get("serviceName").and_then(|n| n.as_str()) == Some(service_name)
                        && svc.get("status").and_then(|s| s.as_str()) == Some("ACTIVE")
                })
            })
            .cloned();

        Ok(service)
    }

    pub(super) async fn wait_for_service_public_ip(
        &self,
        service_name: &str,
        expected_task_def_arn: Option<&str>,
    ) -> Result<String, ApiError> {
        let deadline = Instant::now() + self.config.deploy_timeout;

        loop {
            let list_resp = self
                .ecs_rpc(
                    "ListTasks",
                    &json!({
                        "cluster": self.config.cluster_name,
                        "serviceName": service_name,
                        "desiredStatus": "RUNNING",
                    }),
                )
                .await?;

            let task_arns: Vec<Value> = list_resp
                .get("taskArns")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();

            if !task_arns.is_empty() {
                let desc_resp = self
                    .ecs_rpc(
                        "DescribeTasks",
                        &json!({
                            "cluster": self.config.cluster_name,
                            "tasks": task_arns,
                        }),
                    )
                    .await?;

                if let Some(tasks) = desc_resp.get("tasks").and_then(|v| v.as_array()) {
                    for task in tasks {
                        let status = task
                            .get("lastStatus")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let task_def = task.get("taskDefinitionArn").and_then(|v| v.as_str());
                        if status == "RUNNING"
                            && expected_task_def_arn.is_none_or(|exp| task_def == Some(exp))
                            && let Some(eni_id) = extract_task_eni_id(task)
                            && let Some(public_ip) = self.resolve_eni_public_ip(&eni_id).await?
                        {
                            return Ok(public_ip);
                        }
                    }
                }
            }

            if Instant::now() >= deadline {
                return Err(ApiError::Internal(format!(
                    "Timed out waiting for running Fargate task IP for ECS service '{service_name}'"
                )));
            }

            tokio::time::sleep(self.config.poll_interval).await;
        }
    }

    pub(super) async fn list_running_service_names(&self) -> Result<Vec<String>, ApiError> {
        let mut service_arns = Vec::new();
        let mut next_token: Option<String> = None;

        for _ in 0..20 {
            let mut payload = json!({ "cluster": self.config.cluster_name });
            if let Some(token) = &next_token {
                payload["nextToken"] = Value::String(token.clone());
            }
            let list_resp = self.ecs_rpc("ListServices", &payload).await?;

            if let Some(arns) = list_resp.get("serviceArns").and_then(|v| v.as_array()) {
                for arn in arns.iter().filter_map(|v| v.as_str()) {
                    service_arns.push(arn.to_string());
                }
            }

            next_token = list_resp
                .get("nextToken")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string);
            if next_token.is_none() {
                break;
            }
        }

        let mut running = Vec::new();
        for chunk in service_arns.chunks(10) {
            let desc_resp = self
                .ecs_rpc(
                    "DescribeServices",
                    &json!({
                        "cluster": self.config.cluster_name,
                        "services": chunk,
                    }),
                )
                .await?;

            let Some(services) = desc_resp.get("services").and_then(|v| v.as_array()) else {
                continue;
            };

            for svc in services {
                let status = svc.get("status").and_then(|v| v.as_str()).unwrap_or("");
                let desired = svc
                    .get("desiredCount")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let service_name = svc.get("serviceName").and_then(|v| v.as_str()).or_else(|| {
                    svc.get("serviceArn")
                        .and_then(|v| v.as_str())
                        .and_then(|arn| arn.rsplit('/').next())
                });

                if status == "ACTIVE"
                    && desired > 0
                    && let Some(name) = service_name
                {
                    running.push(name.to_string());
                }
            }
        }

        Ok(running)
    }
}

fn extract_task_eni_id(task: &Value) -> Option<String> {
    let attachments = task.get("attachments")?.as_array()?;
    for att in attachments {
        if let Some(details) = att.get("details").and_then(|v| v.as_array()) {
            for detail in details {
                if detail.get("name").and_then(|v| v.as_str()) == Some("networkInterfaceId")
                    && let Some(val) = detail.get("value").and_then(|v| v.as_str())
                {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    let val = xml[start..end].trim();
    (!val.is_empty()).then(|| val.to_string())
}
