use crate::adapter::ecs::{format_app_url, slugify_project_name};
use crate::aws::{AwsCredentials, AwsSigV4Client, non_empty_env};
use crate::builder::detector::{DetectedRuntime, detect_runtime_from_github};
use crate::builder::docker::{BuildFailure, BuildResult, ContainerRunner};
use crate::builder::docker_template::DockerfileGenerator;
use crate::error::ApiError;
use crate::github_app::GitHubAppClient;
use crate::models::{BuildTarget, Project, normalize_root_dir};
use crate::queue::BuildJob;
use crate::r2::{R2Client, R2Config};
use crate::store::{BoxFuture, ProjectStore};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub use crate::builder::detector::{parse_github_owner_repo, validate_commit_sha};

#[derive(Debug, Clone)]
pub struct CodeBuildConfig {
    pub project_name: String,
    pub ecr_repository_url: String,
    pub codebuild_endpoint: String,
    pub ecr_endpoint: String,
    pub logs_endpoint: String,
    pub github_api_base: String,
    pub poll_interval: Duration,
    pub build_timeout: Duration,
}

impl CodeBuildConfig {
    pub fn for_region(
        region: &str,
        project_name: impl Into<String>,
        ecr_repository_url: impl Into<String>,
    ) -> Self {
        Self {
            project_name: project_name.into(),
            ecr_repository_url: ecr_repository_url.into(),
            codebuild_endpoint: format!("https://codebuild.{region}.amazonaws.com/"),
            ecr_endpoint: format!("https://api.ecr.{region}.amazonaws.com/"),
            logs_endpoint: format!("https://logs.{region}.amazonaws.com/"),
            github_api_base: "https://api.github.com".to_string(),
            poll_interval: Duration::from_secs(5),
            build_timeout: Duration::from_secs(960),
        }
    }
}

/// Isolated AWS CodeBuild -> Amazon ECR container runner.
#[derive(Clone)]
pub struct CodeBuildContainerRunner {
    aws: AwsSigV4Client,
    http: reqwest::Client,
    config: CodeBuildConfig,
    ecr_registry: String,
    ecr_repository_name: String,
    store: Option<Arc<dyn ProjectStore>>,
    github_app: Option<Arc<GitHubAppClient>>,
    r2: Option<R2Config>,
}

impl CodeBuildContainerRunner {
    pub fn new(aws: AwsSigV4Client, mut config: CodeBuildConfig) -> Result<Self, ApiError> {
        config.project_name = config.project_name.trim().to_string();
        if config.project_name.is_empty() {
            return Err(ApiError::Internal(
                "CodeBuild project name cannot be empty".to_string(),
            ));
        }
        config.ecr_repository_url = config
            .ecr_repository_url
            .trim()
            .trim_end_matches('/')
            .to_string();
        let (ecr_registry, ecr_repository_name) =
            parse_ecr_repository_url(&config.ecr_repository_url)?;
        config.github_api_base = config.github_api_base.trim_end_matches('/').to_string();

        Ok(Self {
            aws,
            http: crate::aws::default_http_client(),
            config,
            ecr_registry,
            ecr_repository_name,
            store: None,
            github_app: None,
            r2: None,
        })
    }

    pub fn with_store(mut self, store: Arc<dyn ProjectStore>) -> Self {
        self.store = Some(store);
        self
    }

    pub fn with_github_app(mut self, github_app: Option<Arc<GitHubAppClient>>) -> Self {
        self.github_app = github_app;
        self
    }

    pub fn with_r2(mut self, r2: Option<R2Config>) -> Self {
        self.r2 = r2;
        self
    }

    pub fn from_env(ecr_repository_url: impl Into<String>) -> Result<Self, ApiError> {
        let ecr_url = ecr_repository_url.into();
        let credentials = AwsCredentials::from_env(parse_region_from_ecr_url(&ecr_url).as_deref());
        let project_name = non_empty_env("CODEBUILD_PROJECT_NAME")
            .unwrap_or_else(|| "shipyard-builder".to_string());
        let config = CodeBuildConfig::for_region(&credentials.region, project_name, ecr_url);
        Ok(Self::new(AwsSigV4Client::new(credentials), config)?.with_r2(R2Config::from_env()))
    }

    async fn execute_job(
        &self,
        job: &BuildJob,
        logs: &mut Vec<String>,
    ) -> Result<BuildResult, ApiError> {
        validate_commit_sha(&job.commit_sha)?;
        let (owner, repo) = parse_github_owner_repo(&job.repo_url)?;
        let clone_url = format!("https://github.com/{owner}/{repo}.git");
        let root_dir = normalize_root_dir(job.root_dir.as_deref())?;

        // Mint a short-lived GitHub App installation token when configured so private repos can be inspected & cloned.
        let installation_token = if let Some(app) = &self.github_app {
            let project = match &self.store {
                Some(store) => store.get_project(job.project_id).await?,
                None => None,
            };
            if self.store.is_some() && project.is_none() {
                return Err(ApiError::NotFound(format!(
                    "Project with ID '{}' not found",
                    job.project_id
                )));
            }
            let cached_id = project.as_ref().and_then(|p| p.github_installation_id);
            let required_account_id = project.as_ref().and_then(|p| p.owner_github_id);
            match app
                .token_for_repo(&owner, &repo, cached_id, required_account_id)
                .await
            {
                Ok(Some((resolved_id, token))) => {
                    if cached_id != Some(resolved_id)
                        && let Some(store) = &self.store
                    {
                        let _ = store
                            .set_project_github_installation(job.project_id, Some(resolved_id))
                            .await;
                    }
                    Some(token)
                }
                Ok(None) => {
                    logs.push(format!(
                        "[shipyard] GitHub App is not installed on {owner}/{repo}; proceeding unauthenticated (install the GitHub App for private repos)"
                    ));
                    None
                }
                Err(err) => {
                    eprintln!(
                        "Warning: GitHub App token mint failed for {owner}/{repo}; falling back to unauthenticated build: {err}"
                    );
                    logs.push(format!(
                        "[shipyard] Warning: GitHub App token unavailable ({err}); proceeding unauthenticated"
                    ));
                    None
                }
            }
        } else {
            None
        };

        let (runtime, mut generated_dockerfile) = detect_runtime_from_github(
            &self.http,
            &self.config.github_api_base,
            installation_token.as_deref(),
            &owner,
            &repo,
            &job.commit_sha,
            root_dir.as_deref(),
        )
        .await?;
        let label = match &runtime {
            DetectedRuntime::CustomDockerfile(_) => "custom Dockerfile passthrough",
            DetectedRuntime::Node(_) => "auto-detected Node.js",
            DetectedRuntime::StaticSite { .. } => "auto-detected static site",
            DetectedRuntime::Python(_) => "auto-detected Python",
        };
        if let Some(dir) = &root_dir {
            logs.push(format!(
                "[shipyard] Detected {label} for {owner}/{repo}@{} (root_dir: {dir})",
                job.commit_sha
            ));
        } else {
            logs.push(format!(
                "[shipyard] Detected {label} for {owner}/{repo}@{}",
                job.commit_sha
            ));
        }

        // Static frontend target -> build static assets in CodeBuild and sync directly to Cloudflare R2.
        if job.target == BuildTarget::Frontend {
            let r2 = self.r2.as_ref().ok_or_else(|| {
                ApiError::Internal(
                    "R2 storage is not configured (set R2_ACCOUNT_ID/R2_ENDPOINT, R2_BUCKET, R2_ACCESS_KEY_ID, and R2_SECRET_ACCESS_KEY)"
                        .to_string(),
                )
            })?;

            let (install_cmd, build_cmd, detected_output_dir) = match &runtime {
                DetectedRuntime::StaticSite { node, output_dir } => (
                    node.install_command.clone(),
                    node.build_command
                        .clone()
                        .unwrap_or_else(|| format!("{} run build", node.package_manager.as_str())),
                    output_dir.clone(),
                ),
                DetectedRuntime::Node(node) => (
                    node.install_command.clone(),
                    node.build_command
                        .clone()
                        .unwrap_or_else(|| format!("{} run build", node.package_manager.as_str())),
                    "dist".to_string(),
                ),
                _ => {
                    return Err(ApiError::BadRequest(
                        "Static frontend target requires a Node.js/static web project with package.json"
                            .to_string(),
                    ));
                }
            };
            let output_dir = job
                .build_output_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&detected_output_dir)
                .to_string();

            let mut public_env_vars: Vec<(String, String)> = Vec::new();
            if let Some(store) = &self.store {
                let project = store.get_project(job.project_id).await?;
                let vars = store
                    .list_env_vars_for_target(job.project_id, "production", BuildTarget::Frontend)
                    .await?;
                let (app_url, api_url) =
                    resolve_frontend_platform_urls(project.as_ref(), job.project_id);
                public_env_vars = vars
                    .into_iter()
                    .filter(|v| is_safe_static_build_env_key(&v.key))
                    .map(|v| {
                        let expanded =
                            expand_frontend_env_placeholders(&v.value, &app_url, &api_url);
                        (v.key, expanded)
                    })
                    .collect();
                public_env_vars.sort_by(|a, b| a.0.cmp(&b.0));
            }

            let artifact_prefix = R2Config::artifact_prefix(job.project_id, job.build_id);
            let staging_key = R2Config::staging_tar_key(job.project_id, job.build_id);
            let r2_client = R2Client::new(r2.clone());
            let staging_put_url = r2_client.presign_staging_put_url(&staging_key)?;
            let codebuild_id = self
                .start_static_build(
                    job,
                    &clone_url,
                    root_dir.as_deref(),
                    &install_cmd,
                    &build_cmd,
                    &output_dir,
                    &staging_put_url,
                    installation_token.as_deref(),
                    &public_env_vars,
                )
                .await?;
            logs.push(format!(
                "[shipyard] Started AWS CodeBuild static build '{codebuild_id}' (isolated presigned staging upload)"
            ));

            let (status, log_group, log_stream) =
                self.wait_for_build(job.build_id, &codebuild_id).await?;
            match self
                .aws
                .fetch_cloudwatch_logs(
                    &self.config.logs_endpoint,
                    log_group.as_deref(),
                    log_stream.as_deref(),
                )
                .await
            {
                Ok(cw_lines) if cw_lines.is_empty() && status != "SUCCEEDED" => {
                    logs.push(
                        "[shipyard] Warning: CodeBuild returned no CloudWatch log lines for this build"
                            .to_string(),
                    );
                }
                Ok(cw_lines) => logs.extend(cw_lines),
                Err(err) => logs.push(format!(
                    "[shipyard] Warning: failed to fetch CloudWatch build logs: {err}"
                )),
            }

            if status != "SUCCEEDED" {
                return Err(ApiError::Internal(format!(
                    "CodeBuild static build '{codebuild_id}' ended with status '{status}'"
                )));
            }

            let file_count = r2_client
                .publish_staging_tar(&staging_key, &artifact_prefix)
                .await?;
            logs.push(format!(
                "[shipyard] Control plane published {file_count} static files to R2 s3://{}/{}",
                r2.bucket, artifact_prefix
            ));

            return Ok(BuildResult {
                image_tag: String::new(),
                image_digest: String::new(),
                artifact_prefix: Some(artifact_prefix),
                logs: logs.clone(),
            });
        }

        let mut build_args: Vec<(String, String)> = Vec::new();
        if let DetectedRuntime::StaticSite { node, output_dir } = &runtime
            && let Some(store) = &self.store
        {
            // shortcut: BuildJob has no environment field yet, so static images bake production's
            // public env vars; add BuildJob.environment before reusing static images across envs.
            let vars = store.list_env_vars(job.project_id, "production").await?;
            build_args = vars
                .into_iter()
                .filter(|v| is_public_frontend_env_key(&v.key))
                .map(|v| (v.key, v.value))
                .collect();
            build_args.sort_by(|a, b| a.0.cmp(&b.0));
            let arg_keys: Vec<String> = build_args.iter().map(|(k, _)| k.clone()).collect();
            generated_dockerfile = Some(DockerfileGenerator::generate_static_for_root(
                node,
                output_dir,
                root_dir.as_deref(),
                &arg_keys,
            ));
        }

        let build_short: String = job.build_id.simple().to_string().chars().take(8).collect();
        let image_tag_name = format!("{}-{build_short}", job.project_id.simple());
        let full_image_tag = format!("{}:{image_tag_name}", self.config.ecr_repository_url);

        let codebuild_id = self
            .start_build(
                job,
                &clone_url,
                &image_tag_name,
                root_dir.as_deref(),
                generated_dockerfile.as_deref(),
                installation_token.as_deref(),
                &build_args,
            )
            .await?;
        logs.push(format!(
            "[shipyard] Started AWS CodeBuild execution '{codebuild_id}'"
        ));

        let (status, log_group, log_stream) =
            self.wait_for_build(job.build_id, &codebuild_id).await?;
        match self
            .aws
            .fetch_cloudwatch_logs(
                &self.config.logs_endpoint,
                log_group.as_deref(),
                log_stream.as_deref(),
            )
            .await
        {
            Ok(cw_lines) if cw_lines.is_empty() && status != "SUCCEEDED" => {
                logs.push(
                    "[shipyard] Warning: CodeBuild returned no CloudWatch log lines for this build"
                        .to_string(),
                );
            }
            Ok(cw_lines) => logs.extend(cw_lines),
            Err(err) => logs.push(format!(
                "[shipyard] Warning: failed to fetch CloudWatch build logs: {err}"
            )),
        }

        if status != "SUCCEEDED" {
            return Err(ApiError::Internal(format!(
                "CodeBuild build '{codebuild_id}' ended with status '{status}'"
            )));
        }

        let image_digest = self.fetch_ecr_image_digest(&image_tag_name).await?;
        logs.push(format!(
            "[shipyard] Published ECR image {full_image_tag} ({image_digest})"
        ));

        Ok(BuildResult {
            image_tag: full_image_tag,
            image_digest,
            artifact_prefix: None,
            logs: logs.clone(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_static_build(
        &self,
        job: &BuildJob,
        clone_url: &str,
        root_dir: Option<&str>,
        install_cmd: &str,
        build_cmd: &str,
        output_dir: &str,
        staging_put_url: &str,
        installation_token: Option<&str>,
        public_env_vars: &[(String, String)],
    ) -> Result<String, ApiError> {
        // Never inject shared R2 access keys/secrets into CodeBuild; only pass a single-object
        // short-lived presigned PUT URL for this build's temporary staging tarball.
        let mut env_vars = vec![
            env_var_json("REPO_URL", clone_url),
            env_var_json("COMMIT_SHA", &job.commit_sha),
            env_var_json("BRANCH", &job.branch),
            env_var_json("SHIPYARD_INSTALL_CMD", install_cmd),
            env_var_json("SHIPYARD_BUILD_CMD", build_cmd),
            env_var_json("SHIPYARD_OUTPUT_DIR", output_dir),
            env_var_json("R2_STAGING_PUT_URL", staging_put_url),
        ];
        if let Some(dir) = root_dir {
            env_vars.push(env_var_json("ROOT_DIR", dir));
        }
        if let Some(token) = installation_token {
            env_vars.push(env_var_json("GITHUB_INSTALLATION_TOKEN", token));
        }
        for (key, value) in public_env_vars {
            env_vars.push(env_var_json(key, value));
        }

        let payload = serde_json::json!({
            "projectName": self.config.project_name,
            "buildspecOverride": render_static_buildspec(),
            "environmentVariablesOverride": env_vars,
        });
        let resp = self
            .aws
            .post_json_rpc(
                &self.config.codebuild_endpoint,
                "codebuild",
                "application/x-amz-json-1.1",
                "CodeBuild_20161006.StartBuild",
                &payload,
            )
            .await?;

        resp.pointer("/build/id")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .ok_or_else(|| {
                ApiError::Internal("CodeBuild StartBuild response missing build.id".to_string())
            })
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_build(
        &self,
        job: &BuildJob,
        clone_url: &str,
        image_tag_name: &str,
        root_dir: Option<&str>,
        generated_dockerfile: Option<&str>,
        installation_token: Option<&str>,
        build_args: &[(String, String)],
    ) -> Result<String, ApiError> {
        let mut env_vars = vec![
            env_var_json("REPO_URL", clone_url),
            env_var_json("COMMIT_SHA", &job.commit_sha),
            env_var_json("BRANCH", &job.branch),
            env_var_json("ECR_REGISTRY", &self.ecr_registry),
            env_var_json("ECR_REPOSITORY_URL", &self.config.ecr_repository_url),
            env_var_json("IMAGE_TAG", image_tag_name),
            env_var_json("AWS_DEFAULT_REGION", self.aws.region()),
        ];
        if let Some(dir) = root_dir {
            env_vars.push(env_var_json("ROOT_DIR", dir));
        }
        if let Some(df) = generated_dockerfile {
            env_vars.push(env_var_json(
                "SHIPYARD_DOCKERFILE_HEX",
                &hex::encode(df.as_bytes()),
            ));
        }
        if let Some(token) = installation_token {
            env_vars.push(env_var_json("GITHUB_INSTALLATION_TOKEN", token));
        }
        if !build_args.is_empty() {
            let keys: Vec<&str> = build_args.iter().map(|(k, _)| k.as_str()).collect();
            env_vars.push(env_var_json("SHIPYARD_BUILD_ARG_KEYS", &keys.join(" ")));
            for (key, value) in build_args {
                env_vars.push(env_var_json(key, value));
            }
        }

        let payload = serde_json::json!({
            "projectName": self.config.project_name,
            "buildspecOverride": render_buildspec(),
            "environmentVariablesOverride": env_vars,
        });
        let resp = self
            .aws
            .post_json_rpc(
                &self.config.codebuild_endpoint,
                "codebuild",
                "application/x-amz-json-1.1",
                "CodeBuild_20161006.StartBuild",
                &payload,
            )
            .await?;

        resp.pointer("/build/id")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .ok_or_else(|| {
                ApiError::Internal("CodeBuild StartBuild response missing build.id".to_string())
            })
    }

    async fn wait_for_build(
        &self,
        build_id: Uuid,
        codebuild_id: &str,
    ) -> Result<(String, Option<String>, Option<String>), ApiError> {
        let deadline = Instant::now() + self.config.build_timeout;
        let mut log_stream_recorded = false;
        loop {
            let resp = self
                .aws
                .post_json_rpc(
                    &self.config.codebuild_endpoint,
                    "codebuild",
                    "application/x-amz-json-1.1",
                    "CodeBuild_20161006.BatchGetBuilds",
                    &serde_json::json!({ "ids": [codebuild_id] }),
                )
                .await?;
            let build = resp.pointer("/builds/0").ok_or_else(|| {
                ApiError::Internal(format!(
                    "CodeBuild BatchGetBuilds did not return build '{codebuild_id}'"
                ))
            })?;

            let group = build
                .pointer("/logs/groupName")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string);
            let stream = build
                .pointer("/logs/streamName")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string);

            // Persist the CloudWatch stream coordinates once so active build logs can stream live.
            if !log_stream_recorded
                && let (Some(store), Some(g), Some(s)) = (&self.store, &group, &stream)
                && store
                    .set_build_log_stream(build_id, g.clone(), s.clone())
                    .await
                    .is_ok()
            {
                log_stream_recorded = true;
            }

            let status = build
                .pointer("/buildStatus")
                .and_then(|v| v.as_str())
                .unwrap_or("IN_PROGRESS")
                .to_string();
            if matches!(
                status.as_str(),
                "SUCCEEDED" | "FAILED" | "FAULT" | "TIMED_OUT" | "STOPPED"
            ) {
                return Ok((status, group, stream));
            }
            if Instant::now() >= deadline {
                return Err(ApiError::Internal(format!(
                    "Timed out waiting for CodeBuild build '{codebuild_id}'"
                )));
            }
            tokio::time::sleep(self.config.poll_interval).await;
        }
    }

    async fn fetch_ecr_image_digest(&self, image_tag: &str) -> Result<String, ApiError> {
        let payload = serde_json::json!({
            "repositoryName": self.ecr_repository_name,
            "imageIds": [{ "imageTag": image_tag }],
        });
        let resp = self
            .aws
            .post_json_rpc(
                &self.config.ecr_endpoint,
                "ecr",
                "application/x-amz-json-1.1",
                "AmazonEC2ContainerRegistry_V20150921.DescribeImages",
                &payload,
            )
            .await?;

        let digest = resp
            .pointer("/imageDetails/0/imageDigest")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                ApiError::Internal(format!(
                    "ECR DescribeImages returned no imageDigest for '{}:{image_tag}'",
                    self.ecr_repository_name
                ))
            })?;
        if !digest.starts_with("sha256:") {
            return Err(ApiError::Internal(format!(
                "Unexpected ECR image digest format: '{digest}'"
            )));
        }
        Ok(digest.to_string())
    }
}

impl ContainerRunner for CodeBuildContainerRunner {
    fn build_image(
        &self,
        _project_id: Uuid,
        _commit_sha: &str,
        _dockerfile: &str,
    ) -> BoxFuture<'_, Result<BuildResult, ApiError>> {
        Box::pin(async {
            Err(ApiError::Internal(
                "CodeBuildContainerRunner requires full BuildJob metadata; call build_job instead"
                    .to_string(),
            ))
        })
    }

    fn build_job(&self, job: &BuildJob) -> BoxFuture<'_, Result<BuildResult, BuildFailure>> {
        let runner = self.clone();
        let job = job.clone();
        Box::pin(async move {
            let mut logs = Vec::new();
            runner.execute_job(&job, &mut logs).await.map_err(|reason| {
                logs.push(format!("[shipyard] {reason}"));
                BuildFailure { reason, logs }
            })
        })
    }
}

fn is_public_frontend_env_key(key: &str) -> bool {
    const PREFIXES: &[&str] = &["VITE_", "REACT_APP_", "PUBLIC_", "ASTRO_"];
    PREFIXES.iter().any(|p| key.starts_with(p))
        && key
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// Allows any user-defined POSIX env key in `frontend`-scoped static builds except internal
/// CodeBuild/Shipyard orchestration and shell-injection variables.
pub fn is_safe_static_build_env_key(key: &str) -> bool {
    const BLOCKED_EXACT: &[&str] = &[
        "REPO_URL",
        "COMMIT_SHA",
        "BRANCH",
        "ROOT_DIR",
        "R2_STAGING_PUT_URL",
        "GITHUB_INSTALLATION_TOKEN",
        "PATH",
        "HOME",
        "PWD",
        "SHLVL",
        "IFS",
        "ENV",
        "BASH_ENV",
        "LD_PRELOAD",
        "LD_LIBRARY_PATH",
    ];
    const BLOCKED_PREFIXES: &[&str] = &["SHIPYARD_", "CODEBUILD_", "AWS_"];

    if key.is_empty() || BLOCKED_EXACT.contains(&key) {
        return false;
    }
    if BLOCKED_PREFIXES.iter().any(|p| key.starts_with(p)) {
        return false;
    }
    let bytes = key.as_bytes();
    (bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

pub fn resolve_frontend_platform_urls(
    project: Option<&Project>,
    project_id: Uuid,
) -> (String, String) {
    let public_base = non_empty_env("SHIPYARD_PUBLIC_BASE_URL")
        .unwrap_or_else(|| "http://127.0.0.1:3000".to_string());
    let app_domain = non_empty_env("SHIPYARD_APP_DOMAIN");
    let slug = project
        .and_then(|p| {
            p.effective_subdomain().or_else(|| {
                let s = slugify_project_name(&p.name);
                (!s.is_empty()).then_some(s)
            })
        })
        .unwrap_or_else(|| project_id.to_string());

    let app_url = format_app_url(&public_base, app_domain.as_deref(), &slug)
        .trim_end_matches('/')
        .to_string();
    let api_url = format!("{app_url}/api");
    (app_url, api_url)
}

pub fn expand_frontend_env_placeholders(value: &str, app_url: &str, api_url: &str) -> String {
    value
        .replace("${SHIPYARD_API_URL}", api_url)
        .replace("${SHIPYARD_BACKEND_URL}", api_url)
        .replace("${SHIPYARD_APP_URL}", app_url)
}

fn env_var_json(name: &str, value: &str) -> serde_json::Value {
    serde_json::json!({ "name": name, "value": value, "type": "PLAINTEXT" })
}

pub fn render_buildspec() -> &'static str {
    r#"version: 0.2
phases:
  pre_build:
    commands:
      - SRC_ROOT="${CODEBUILD_SRC_DIR:-$(pwd)}/src"
      - mkdir -p "$SRC_ROOT" && cd "$SRC_ROOT"
      - git init
      - git remote add origin "$REPO_URL"
      - |
        if [ -n "${GITHUB_INSTALLATION_TOKEN:-}" ]; then
          GIT_ASKPASS_SCRIPT=$(mktemp)
          cat > "$GIT_ASKPASS_SCRIPT" <<'ASKPASS_EOF'
        #!/bin/sh
        case "$1" in
          *Username*) echo "x-access-token" ;;
          *) echo "$GITHUB_INSTALLATION_TOKEN" ;;
        esac
        ASKPASS_EOF
          chmod +x "$GIT_ASKPASS_SCRIPT"
          export GIT_TERMINAL_PROMPT=0
          GIT_ASKPASS="$GIT_ASKPASS_SCRIPT" git -c credential.helper= fetch --depth 1 origin -- "$COMMIT_SHA" || GIT_ASKPASS="$GIT_ASKPASS_SCRIPT" git -c credential.helper= fetch --depth 50 origin -- "$BRANCH"
          rm -f "$GIT_ASKPASS_SCRIPT"
          unset GITHUB_INSTALLATION_TOKEN
        else
          git fetch --depth 1 origin -- "$COMMIT_SHA" || git fetch --depth 50 origin -- "$BRANCH"
        fi
      - git checkout --detach "$COMMIT_SHA"
  build:
    commands:
      - |
        set -eu
        unset GITHUB_INSTALLATION_TOKEN || true
        if [ -n "${CODEBUILD_SRC_DIR:-}" ] && [ -d "$CODEBUILD_SRC_DIR/src" ]; then
          cd "$CODEBUILD_SRC_DIR/src"
        elif [ -d src ]; then
          cd src
        fi
        if [ -n "${ROOT_DIR:-}" ] && [ ! -d "$ROOT_DIR" ]; then
          echo "[shipyard] Configured ROOT_DIR '$ROOT_DIR' not found in checked out commit" >&2
          exit 1
        fi
        if [ -n "${SHIPYARD_DOCKERFILE_HEX:-}" ]; then
          rm -f .shipyard.Dockerfile
          python3 -c 'import os; fd = os.open(".shipyard.Dockerfile", os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0), 0o600); os.write(fd, bytes.fromhex(os.environ["SHIPYARD_DOCKERFILE_HEX"])); os.close(fd)'
          set --
          for k in ${SHIPYARD_BUILD_ARG_KEYS:-}; do
            set -- "$@" --build-arg "$k"
          done
          docker build -f .shipyard.Dockerfile "$@" -t "$ECR_REPOSITORY_URL:$IMAGE_TAG" .
        else
          if [ -n "${ROOT_DIR:-}" ]; then
            cd -- "$ROOT_DIR"
          fi
          if [ -f Dockerfile ] && [ ! -L Dockerfile ]; then
            docker build -f Dockerfile -t "$ECR_REPOSITORY_URL:$IMAGE_TAG" .
          else
            echo "[shipyard] No Dockerfile found in build root" >&2
            exit 1
          fi
        fi
  post_build:
    commands:
      - |
        if [ "${CODEBUILD_BUILD_SUCCEEDING:-1}" != "1" ]; then
          echo "[shipyard] Skipping ECR push because build phase failed" >&2
          exit 1
        fi
        aws ecr get-login-password --region "$AWS_DEFAULT_REGION" | docker login --username AWS --password-stdin "$ECR_REGISTRY"
        docker push "$ECR_REPOSITORY_URL:$IMAGE_TAG"
        docker logout "$ECR_REGISTRY" || true
"#
}

pub fn render_static_buildspec() -> &'static str {
    r#"version: 0.2
phases:
  pre_build:
    commands:
      - SRC_ROOT="${CODEBUILD_SRC_DIR:-$(pwd)}/src"
      - mkdir -p "$SRC_ROOT" && cd "$SRC_ROOT"
      - git init
      - git remote add origin "$REPO_URL"
      - |
        if [ -n "${GITHUB_INSTALLATION_TOKEN:-}" ]; then
          GIT_ASKPASS_SCRIPT=$(mktemp)
          cat > "$GIT_ASKPASS_SCRIPT" <<'ASKPASS_EOF'
        #!/bin/sh
        case "$1" in
          *Username*) echo "x-access-token" ;;
          *) echo "$GITHUB_INSTALLATION_TOKEN" ;;
        esac
        ASKPASS_EOF
          chmod +x "$GIT_ASKPASS_SCRIPT"
          export GIT_TERMINAL_PROMPT=0
          GIT_ASKPASS="$GIT_ASKPASS_SCRIPT" git -c credential.helper= fetch --depth 1 origin -- "$COMMIT_SHA" || GIT_ASKPASS="$GIT_ASKPASS_SCRIPT" git -c credential.helper= fetch --depth 50 origin -- "$BRANCH"
          rm -f "$GIT_ASKPASS_SCRIPT"
          unset GITHUB_INSTALLATION_TOKEN
        else
          git fetch --depth 1 origin -- "$COMMIT_SHA" || git fetch --depth 50 origin -- "$BRANCH"
        fi
      - git checkout --detach "$COMMIT_SHA"
  build:
    commands:
      - |
        set -eu
        if [ -n "${CODEBUILD_SRC_DIR:-}" ] && [ -d "$CODEBUILD_SRC_DIR/src" ]; then
          cd "$CODEBUILD_SRC_DIR/src"
        elif [ -d src ]; then
          cd src
        fi
        if [ -n "${ROOT_DIR:-}" ]; then
          if [ ! -d "$ROOT_DIR" ]; then
            echo "[shipyard] Configured ROOT_DIR '$ROOT_DIR' not found in checked out commit" >&2
            exit 1
          fi
          cd -- "$ROOT_DIR"
        fi
        # Run user install/build in a subshell with GitHub token stripped.
        # Shared R2 credentials are never present in this builder environment.
        (
          unset GITHUB_INSTALLATION_TOKEN R2_STAGING_PUT_URL || true
          eval "$SHIPYARD_INSTALL_CMD"
          eval "$SHIPYARD_BUILD_CMD"
        )
        if [ ! -d "$SHIPYARD_OUTPUT_DIR" ]; then
          echo "[shipyard] Static output directory '$SHIPYARD_OUTPUT_DIR' not found after build" >&2
          exit 1
        fi
  post_build:
    commands:
      - |
        set -eu
        if [ "${CODEBUILD_BUILD_SUCCEEDING:-1}" != "1" ]; then
          echo "[shipyard] Skipping staging upload because build phase failed" >&2
          exit 1
        fi
        if [ -n "${CODEBUILD_SRC_DIR:-}" ] && [ -d "$CODEBUILD_SRC_DIR/src" ]; then
          cd "$CODEBUILD_SRC_DIR/src"
        elif [ -d src ]; then
          cd src
        fi
        if [ -n "${ROOT_DIR:-}" ]; then
          cd -- "$ROOT_DIR"
        fi
        STAGING_TAR=$(mktemp /tmp/shipyard-static-XXXXXX.tar)
        tar --format=ustar -C "./$SHIPYARD_OUTPUT_DIR" -cf "$STAGING_TAR" .
        curl -fsSL -X PUT -T "$STAGING_TAR" "$R2_STAGING_PUT_URL"
        rm -f "$STAGING_TAR"
"#
}

fn parse_ecr_repository_url(url: &str) -> Result<(String, String), ApiError> {
    let (registry, repo_name) = url.split_once('/').ok_or_else(|| {
        ApiError::Internal(format!(
            "ECR_REPOSITORY_URL '{url}' must be formatted as '<registry>/<repository-name>'"
        ))
    })?;
    if registry.trim().is_empty() || repo_name.trim().is_empty() {
        return Err(ApiError::Internal(format!(
            "ECR_REPOSITORY_URL '{url}' has empty registry or repository name"
        )));
    }
    Ok((registry.trim().to_string(), repo_name.trim().to_string()))
}

fn parse_region_from_ecr_url(url: &str) -> Option<String> {
    let parts: Vec<&str> = url.trim().split('/').next()?.split('.').collect();
    // <account>.dkr.ecr.<region>.amazonaws.com
    (parts.len() >= 5 && parts[1] == "dkr" && parts[2] == "ecr").then(|| parts[3].to_string())
}
