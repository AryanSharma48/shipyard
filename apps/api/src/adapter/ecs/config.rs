use std::time::Duration;

#[derive(Debug, Clone)]
pub struct EcsConfig {
    pub cluster_name: String,
    pub ecr_repository_url: String,
    pub task_execution_role_arn: String,
    pub subnets: Vec<String>,
    pub security_group_id: String,
    pub log_group_name: String,
    pub public_base_url: String,
    pub app_domain: Option<String>,
    pub ecs_endpoint: String,
    pub ec2_endpoint: String,
    pub ecr_endpoint: String,
    pub port: u16,
    pub health_check_path: String,
    pub poll_interval: Duration,
    pub deploy_timeout: Duration,
    pub health_check_retries: u32,
    pub health_check_retry_delay: Duration,
    pub idle_timeout: Duration,
}

impl EcsConfig {
    pub fn for_region(
        region: &str,
        cluster_name: impl Into<String>,
        ecr_repository_url: impl Into<String>,
        task_execution_role_arn: impl Into<String>,
        subnets: Vec<String>,
        security_group_id: impl Into<String>,
    ) -> Self {
        Self {
            cluster_name: cluster_name.into(),
            ecr_repository_url: ecr_repository_url.into(),
            task_execution_role_arn: task_execution_role_arn.into(),
            subnets,
            security_group_id: security_group_id.into(),
            log_group_name: "/ecs/shipyard-apps".to_string(),
            public_base_url: "http://127.0.0.1:3000".to_string(),
            app_domain: None,
            ecs_endpoint: format!("https://ecs.{region}.amazonaws.com/"),
            ec2_endpoint: format!("https://ec2.{region}.amazonaws.com/"),
            ecr_endpoint: format!("https://api.ecr.{region}.amazonaws.com/"),
            port: 3000,
            health_check_path: "/health".to_string(),
            poll_interval: Duration::from_secs(5),
            deploy_timeout: Duration::from_secs(300),
            health_check_retries: 5,
            health_check_retry_delay: Duration::from_secs(2),
            idle_timeout: Duration::from_secs(900),
        }
    }
}
