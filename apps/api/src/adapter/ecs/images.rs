use super::EcsFargateRuntimeAdapter;
use crate::error::ApiError;
use crate::models::Deployment;
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

const ECR_MAX_NON_ACTIVE_PER_PROJECT: usize = 5;
const ECR_MAX_TOTAL_IMAGES: usize = 25;

impl EcsFargateRuntimeAdapter {
    pub(super) async fn tag_active_ecr_image(
        &self,
        project_id: Uuid,
        image_digest: &str,
    ) -> Result<(), ApiError> {
        let repo_name = self.ecr_repository_name();
        let active_tag = format!("active-{}", project_id.simple());

        let resp = self
            .ecr_rpc(
                "BatchGetImage",
                &json!({
                    "repositoryName": repo_name,
                    "imageIds": [{ "imageDigest": image_digest }],
                }),
            )
            .await?;

        let manifest = resp
            .pointer("/images/0/imageManifest")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                ApiError::Internal(format!(
                    "ECR BatchGetImage returned no manifest for '{repo_name}@{image_digest}'"
                ))
            })?;

        let mut put_payload = json!({
            "repositoryName": repo_name,
            "imageManifest": manifest,
            "imageTag": active_tag,
        });
        if let Some(media_type) = resp
            .pointer("/images/0/imageManifestMediaType")
            .and_then(|v| v.as_str())
        {
            put_payload["imageManifestMediaType"] = Value::String(media_type.to_string());
        }

        match self.ecr_rpc("PutImage", &put_payload).await {
            Ok(_) => Ok(()),
            // PutImage returns ImageAlreadyExistsException if this digest already holds the tag.
            Err(ApiError::Internal(msg)) if msg.contains("ImageAlreadyExistsException") => Ok(()),
            Err(err) => Err(err),
        }
    }

    pub(super) async fn prune_ecr_images(&self) -> Result<usize, ApiError> {
        struct EcrImageEntry {
            digest: String,
            tags: Vec<String>,
            pushed_at: f64,
        }

        let repo_name = self.ecr_repository_name();
        let mut by_digest: HashMap<String, EcrImageEntry> = HashMap::new();
        let mut next_token: Option<String> = None;

        for _ in 0..20 {
            let mut payload = json!({ "repositoryName": repo_name });
            if let Some(token) = &next_token {
                payload["nextToken"] = Value::String(token.clone());
            }
            let resp = self.ecr_rpc("DescribeImages", &payload).await?;

            if let Some(details) = resp.get("imageDetails").and_then(|v| v.as_array()) {
                for item in details {
                    let Some(digest) = item
                        .get("imageDigest")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|d| !d.is_empty())
                    else {
                        continue;
                    };
                    let tags = item
                        .get("imageTags")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|t| t.as_str().map(str::to_string))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    let pushed_at = item
                        .get("imagePushedAt")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);

                    by_digest
                        .entry(digest.to_string())
                        .or_insert(EcrImageEntry {
                            digest: digest.to_string(),
                            tags,
                            pushed_at,
                        });
                }
            }

            next_token = resp
                .get("nextToken")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string);
            if next_token.is_none() {
                break;
            }
        }

        let mut active_count = 0usize;
        let mut per_project: HashMap<String, Vec<EcrImageEntry>> = HashMap::new();

        for entry in by_digest.into_values() {
            if entry.tags.iter().any(|t| t.starts_with("active-")) {
                active_count += 1;
                continue;
            }
            let project_key = entry
                .tags
                .iter()
                .find_map(|t| t.split_once('-').map(|(prefix, _)| prefix.to_string()))
                .unwrap_or_default();
            per_project.entry(project_key).or_default().push(entry);
        }

        let mut to_delete: Vec<String> = Vec::new();
        let mut surviving_non_active: Vec<EcrImageEntry> = Vec::new();

        // Pass 1: Keep at most 5 newest non-active images per project.
        for mut group in per_project.into_values() {
            group.sort_by(|a, b| {
                b.pushed_at
                    .total_cmp(&a.pushed_at)
                    .then_with(|| a.digest.cmp(&b.digest))
            });
            for (idx, entry) in group.into_iter().enumerate() {
                if idx < ECR_MAX_NON_ACTIVE_PER_PROJECT {
                    surviving_non_active.push(entry);
                } else {
                    to_delete.push(entry.digest);
                }
            }
        }

        // Pass 2: Enforce 25 total images by evicting oldest non-active images bottom-up.
        let remaining_slots = ECR_MAX_TOTAL_IMAGES.saturating_sub(active_count);
        surviving_non_active.sort_by(|a, b| {
            b.pushed_at
                .total_cmp(&a.pushed_at)
                .then_with(|| a.digest.cmp(&b.digest))
        });
        for entry in surviving_non_active.into_iter().skip(remaining_slots) {
            to_delete.push(entry.digest);
        }

        let deleted_count = to_delete.len();
        for chunk in to_delete.chunks(100) {
            let image_ids: Vec<Value> = chunk
                .iter()
                .map(|digest| json!({ "imageDigest": digest }))
                .collect();
            self.ecr_rpc(
                "BatchDeleteImage",
                &json!({
                    "repositoryName": repo_name,
                    "imageIds": image_ids,
                }),
            )
            .await?;
        }

        Ok(deleted_count)
    }

    pub(super) async fn promote_and_prune(&self, deployment: &Deployment) -> Result<(), ApiError> {
        let image_identifier = self.resolve_image_identifier(deployment).await?;
        let digest = image_identifier
            .rsplit_once('@')
            .map(|(_, d)| d)
            .ok_or_else(|| {
                ApiError::BadRequest(format!(
                    "Resolved image identifier '{image_identifier}' is missing sha256 digest"
                ))
            })?;

        self.tag_active_ecr_image(deployment.project_id, digest)
            .await?;
        self.prune_ecr_images().await?;
        Ok(())
    }
}
