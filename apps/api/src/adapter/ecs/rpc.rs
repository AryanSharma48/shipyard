use super::EcsFargateRuntimeAdapter;
use crate::error::ApiError;
use serde_json::Value;

impl EcsFargateRuntimeAdapter {
    pub(super) async fn ecs_rpc(&self, action: &str, body: &Value) -> Result<Value, ApiError> {
        let target = format!("AmazonEC2ContainerServiceV20141113.{action}");
        self.aws
            .post_json_rpc(
                &self.config.ecs_endpoint,
                "ecs",
                "application/x-amz-json-1.1",
                &target,
                body,
            )
            .await
    }

    pub(super) fn ecr_repository_name(&self) -> &str {
        self.config
            .ecr_repository_url
            .rsplit('/')
            .next()
            .unwrap_or(&self.config.ecr_repository_url)
    }

    pub(super) async fn ecr_rpc(&self, action: &str, body: &Value) -> Result<Value, ApiError> {
        let target = format!("AmazonEC2ContainerRegistry_V20150921.{action}");
        self.aws
            .post_json_rpc(
                &self.config.ecr_endpoint,
                "ecr",
                "application/x-amz-json-1.1",
                &target,
                body,
            )
            .await
    }
}
