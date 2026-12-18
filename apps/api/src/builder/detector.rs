use crate::builder::docker_template::DockerfileGenerator;
use crate::error::ApiError;
use crate::models::normalize_root_dir;
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue, USER_AGENT};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageManager {
    Npm,
    Pnpm,
    Yarn,
}

impl PackageManager {
    pub fn as_str(&self) -> &'static str {
        match self {
            PackageManager::Npm => "npm",
            PackageManager::Pnpm => "pnpm",
            PackageManager::Yarn => "yarn",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeProjectConfig {
    pub package_manager: PackageManager,
    pub install_command: String,
    pub build_command: Option<String>,
    pub start_command: String,
}

pub struct NodeDetector;

impl NodeDetector {
    pub fn detect_from_package_json(content: &str) -> Result<NodeProjectConfig, ApiError> {
        let json: Value = serde_json::from_str(content)
            .map_err(|err| ApiError::BadRequest(format!("Failed to parse package.json: {err}")))?;

        // 1. Detect package manager
        let pm = if let Some(pm_str) = json.get("packageManager").and_then(|v| v.as_str()) {
            if pm_str.starts_with("pnpm") {
                PackageManager::Pnpm
            } else if pm_str.starts_with("yarn") {
                PackageManager::Yarn
            } else {
                PackageManager::Npm
            }
        } else {
            PackageManager::Npm
        };

        // 2. Resolve install command
        let install_command = match pm {
            PackageManager::Npm => "npm ci".to_string(),
            PackageManager::Pnpm => "pnpm install --frozen-lockfile".to_string(),
            PackageManager::Yarn => "yarn install --frozen-lockfile".to_string(),
        };

        // 3. Resolve build command
        let scripts = json.get("scripts").and_then(|v| v.as_object());
        let build_command = scripts
            .and_then(|s| s.get("build"))
            .and_then(|b| b.as_str())
            .map(|_| format!("{} run build", pm.as_str()));

        // 4. Resolve start command
        let start_command = if let Some(s) = scripts
            .and_then(|s| s.get("start"))
            .and_then(|v| v.as_str())
        {
            if !s.trim().is_empty() {
                format!("{} start", pm.as_str())
            } else {
                Self::fallback_start(&json)
            }
        } else {
            Self::fallback_start(&json)
        };

        Ok(NodeProjectConfig {
            package_manager: pm,
            install_command,
            build_command,
            start_command,
        })
    }

    fn fallback_start(json: &Value) -> String {
        if let Some(main) = json.get("main").and_then(|v| v.as_str()) {
            format!("node {main}")
        } else {
            "node index.js".to_string()
        }
    }

    pub fn detect_with_lockfiles(
        content: &str,
        has_package_lock: bool,
        has_pnpm_lock: bool,
        has_yarn_lock: bool,
    ) -> Result<NodeProjectConfig, ApiError> {
        let mut cfg = Self::detect_from_package_json(content)?;
        let json: Value = serde_json::from_str(content)
            .map_err(|err| ApiError::BadRequest(format!("Failed to parse package.json: {err}")))?;
        let has_explicit_pm = json
            .get("packageManager")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty());

        if !has_explicit_pm {
            let lock_pm = if has_pnpm_lock {
                Some(PackageManager::Pnpm)
            } else if has_yarn_lock {
                Some(PackageManager::Yarn)
            } else {
                None
            };

            if let Some(pm) = lock_pm {
                cfg.package_manager = pm;
                if cfg.build_command.is_some() {
                    cfg.build_command = Some(format!("{} run build", pm.as_str()));
                }
                let has_start_script = json
                    .get("scripts")
                    .and_then(|v| v.get("start"))
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| !s.trim().is_empty());
                if has_start_script {
                    cfg.start_command = format!("{} start", pm.as_str());
                }
            }
        }

        cfg.install_command = match cfg.package_manager {
            PackageManager::Npm if has_package_lock => "npm ci".to_string(),
            PackageManager::Npm => "npm install".to_string(),
            PackageManager::Pnpm if has_pnpm_lock => "pnpm install --frozen-lockfile".to_string(),
            PackageManager::Pnpm => "pnpm install".to_string(),
            PackageManager::Yarn if has_yarn_lock => "yarn install --frozen-lockfile".to_string(),
            PackageManager::Yarn => "yarn install".to_string(),
        };

        Ok(cfg)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PythonPackageManager {
    Pip,
    Pyproject,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PythonProjectConfig {
    pub package_manager: PythonPackageManager,
    pub install_command: String,
    pub start_command: String,
}

pub struct PythonDetector;

impl PythonDetector {
    pub fn detect(
        requirements_txt: Option<&str>,
        pyproject_toml: Option<&str>,
        files: &[&str],
    ) -> Result<PythonProjectConfig, ApiError> {
        if requirements_txt.is_none() && pyproject_toml.is_none() {
            return Err(ApiError::BadRequest(
                "Python project requires requirements.txt or pyproject.toml".to_string(),
            ));
        }

        let (package_manager, install_command) = if requirements_txt.is_some() {
            (
                PythonPackageManager::Pip,
                "pip install --no-cache-dir -r requirements.txt".to_string(),
            )
        } else {
            (
                PythonPackageManager::Pyproject,
                "pip install --no-cache-dir .".to_string(),
            )
        };

        let deps = format!(
            "{}\n{}",
            requirements_txt.unwrap_or(""),
            pyproject_toml.unwrap_or("")
        )
        .to_lowercase();

        let has_file = |name: &str| files.contains(&name);

        let start_command = if deps.contains("fastapi") || deps.contains("uvicorn") {
            if has_file("app/main.py") {
                "uvicorn app.main:app --host 0.0.0.0 --port 3000".to_string()
            } else if has_file("app.py") {
                "uvicorn app:app --host 0.0.0.0 --port 3000".to_string()
            } else {
                "uvicorn main:app --host 0.0.0.0 --port 3000".to_string()
            }
        } else if deps.contains("django") {
            if let Some(pkg) = files
                .iter()
                .find_map(|f| {
                    f.strip_suffix("/wsgi.py")
                        .and_then(|p| p.rsplit('/').next())
                })
                .filter(|pkg| !pkg.is_empty())
            {
                format!("gunicorn {pkg}.wsgi:application --bind 0.0.0.0:3000")
            } else {
                "python manage.py runserver 0.0.0.0:3000".to_string()
            }
        } else if deps.contains("gunicorn") {
            let target = if has_file("wsgi.py") {
                "wsgi:app"
            } else if has_file("main.py") {
                "main:app"
            } else {
                "app:app"
            };
            format!("gunicorn {target} --bind 0.0.0.0:3000")
        } else if deps.contains("flask") {
            "flask run --host=0.0.0.0 --port=3000".to_string()
        } else if has_file("app.py") {
            "python app.py".to_string()
        } else if has_file("server.py") {
            "python server.py".to_string()
        } else {
            "python main.py".to_string()
        };

        Ok(PythonProjectConfig {
            package_manager,
            install_command,
            start_command,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetectedRuntime {
    CustomDockerfile(String),
    Node(NodeProjectConfig),
    StaticSite {
        node: NodeProjectConfig,
        output_dir: String,
    },
    Python(PythonProjectConfig),
}

fn detect_static_output_dir(pkg_json: &str) -> Option<&'static str> {
    let json: Value = serde_json::from_str(pkg_json).ok()?;
    let scripts = json.get("scripts").and_then(|v| v.as_object())?;
    let has_build = scripts
        .get("build")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty());
    if !has_build {
        return None;
    }

    let raw_start = scripts
        .get("start")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let has_main = json
        .get("main")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty());

    let is_dev_start = |cmd: &str| {
        matches!(
            cmd,
            "vite" | "vite preview" | "react-scripts start" | "astro dev" | "parcel"
        ) || cmd.starts_with("vite ")
            || cmd.starts_with("react-scripts start ")
            || cmd.starts_with("astro dev ")
            || cmd.starts_with("parcel ")
    };

    if let Some(start) = raw_start {
        if !is_dev_start(start) {
            return None;
        }
    } else if has_main {
        return None;
    }

    let has_dep = |name: &str| {
        json.get("dependencies").and_then(|d| d.get(name)).is_some()
            || json
                .get("devDependencies")
                .and_then(|d| d.get(name))
                .is_some()
    };

    // Check Astro before Vite so SSR Astro apps with a Vite devDependency stay Node.
    if has_dep("astro") {
        let has_ssr_adapter = has_dep("@astrojs/node")
            || has_dep("@astrojs/vercel")
            || has_dep("@astrojs/cloudflare")
            || has_dep("@astrojs/netlify");
        (!has_ssr_adapter).then_some("dist")
    } else if has_dep("react-scripts") {
        Some("build")
    } else if has_dep("vite") || has_dep("parcel") {
        Some("dist")
    } else {
        None
    }
}

fn classify_node_runtime(pkg_json: &str, cfg: NodeProjectConfig) -> DetectedRuntime {
    match detect_static_output_dir(pkg_json) {
        Some(output_dir) => DetectedRuntime::StaticSite {
            node: cfg,
            output_dir: output_dir.to_string(),
        },
        None => DetectedRuntime::Node(cfg),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedDirectory {
    pub path: String,
    pub runtime: Option<String>,
    pub has_dockerfile: bool,
    pub lockfiles: Vec<String>,
    pub manifests: Vec<String>,
    pub deployable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoInspection {
    pub repo_url: String,
    pub branch: String,
    pub root_has_dockerfile: bool,
    pub root_lockfiles: Vec<String>,
    pub root_deployable: bool,
    pub needs_root_dir_selection: bool,
    pub suggested_root_dir: Option<String>,
    pub directories: Vec<DetectedDirectory>,
}

const KNOWN_MANIFESTS: &[&str] = &[
    "Dockerfile",
    "package.json",
    "requirements.txt",
    "pyproject.toml",
];

const KNOWN_LOCKFILES: &[&str] = &[
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "poetry.lock",
    "uv.lock",
    "Pipfile.lock",
];

fn is_excluded_dir(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "node_modules" | "venv" | "__pycache__" | "target" | "dist" | "build" | "vendor"
        )
}

fn inspect_dir_files(path: &str, file_names: &BTreeSet<String>) -> DetectedDirectory {
    let manifests: Vec<String> = KNOWN_MANIFESTS
        .iter()
        .filter(|m| file_names.contains(**m))
        .map(|m| (*m).to_string())
        .collect();
    let lockfiles: Vec<String> = KNOWN_LOCKFILES
        .iter()
        .filter(|l| file_names.contains(**l))
        .map(|l| (*l).to_string())
        .collect();

    let has_dockerfile = file_names.contains("Dockerfile");
    let runtime = if has_dockerfile {
        Some("dockerfile".to_string())
    } else if file_names.contains("package.json") {
        Some("node".to_string())
    } else if file_names.contains("requirements.txt") || file_names.contains("pyproject.toml") {
        Some("python".to_string())
    } else {
        None
    };

    let deployable = runtime.is_some();
    DetectedDirectory {
        path: path.to_string(),
        runtime,
        has_dockerfile,
        lockfiles,
        manifests,
        deployable,
    }
}

/// Inspects normalized repository blob paths recursively for root and nested deployable directories.
pub fn inspect_repo_paths(repo_url: &str, branch: &str, blob_paths: &[String]) -> RepoInspection {
    let mut root_files = BTreeSet::new();
    let mut dir_files: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut top_dirs: BTreeSet<String> = BTreeSet::new();

    for raw in blob_paths {
        let trimmed = raw.trim_start_matches("./").trim_start_matches('/');
        if trimmed.is_empty() {
            continue;
        }
        match trimmed.rsplit_once('/') {
            None => {
                root_files.insert(trimmed.to_string());
            }
            Some((dir_path, file_name)) => {
                let mut segments = dir_path.split('/');
                let Some(first) = segments.next() else {
                    continue;
                };
                if first.is_empty() || is_excluded_dir(first) {
                    continue;
                }
                if segments.any(|seg| seg.is_empty() || is_excluded_dir(seg)) {
                    continue;
                }
                top_dirs.insert(first.to_string());
                let entry = dir_files.entry(dir_path.to_string()).or_default();
                if !file_name.is_empty() {
                    entry.insert(file_name.to_string());
                }
            }
        }
    }

    let root = inspect_dir_files(".", &root_files);
    let mut deployable_dirs: Vec<DetectedDirectory> = dir_files
        .iter()
        .map(|(dir, files)| inspect_dir_files(dir, files))
        .filter(|d| d.deployable)
        .collect();

    let mut non_deployable_top_dirs: Vec<DetectedDirectory> = top_dirs
        .iter()
        .filter(|top| {
            let prefix = format!("{top}/");
            !deployable_dirs
                .iter()
                .any(|d| d.path == **top || d.path.starts_with(&prefix))
        })
        .map(|top| {
            let empty = BTreeSet::new();
            let files = dir_files.get(top).unwrap_or(&empty);
            inspect_dir_files(top, files)
        })
        .collect();

    let mut directories = Vec::with_capacity(deployable_dirs.len() + non_deployable_top_dirs.len());
    directories.append(&mut deployable_dirs);
    directories.append(&mut non_deployable_top_dirs);

    let deployable_subdirs: Vec<&DetectedDirectory> =
        directories.iter().filter(|d| d.deployable).collect();

    let (needs_root_dir_selection, suggested_root_dir) =
        if !root.deployable && !deployable_subdirs.is_empty() {
            let suggested = if deployable_subdirs.len() == 1 {
                Some(deployable_subdirs[0].path.clone())
            } else {
                None
            };
            (true, suggested)
        } else if root.deployable && !deployable_subdirs.is_empty() {
            (true, Some(".".to_string()))
        } else if root.deployable && deployable_subdirs.is_empty() {
            (false, Some(".".to_string()))
        } else {
            (!directories.is_empty(), None)
        };

    RepoInspection {
        repo_url: repo_url.to_string(),
        branch: branch.to_string(),
        root_has_dockerfile: root.has_dockerfile,
        root_lockfiles: root.lockfiles,
        root_deployable: root.deployable,
        needs_root_dir_selection,
        suggested_root_dir,
        directories,
    }
}

fn format_unsupported_root_error(inspection: &RepoInspection) -> ApiError {
    let deployable: Vec<String> = inspection
        .directories
        .iter()
        .filter(|d| d.deployable)
        .map(|d| {
            let rt = d.runtime.as_deref().unwrap_or("unknown");
            format!("{} ({rt})", d.path)
        })
        .collect();

    if deployable.is_empty() {
        ApiError::BadRequest(
            "Unsupported repository: no Dockerfile, package.json, requirements.txt, or pyproject.toml found"
                .to_string(),
        )
    } else {
        ApiError::BadRequest(format!(
            "Unsupported repository root: no Dockerfile, package.json, requirements.txt, or pyproject.toml found. Detected deployable directories: {}. Set root_dir to select one.",
            deployable.join(", ")
        ))
    }
}

pub fn detect_from_dir(repo_dir: &Path) -> Result<DetectedRuntime, ApiError> {
    detect_from_dir_with_root(repo_dir, None)
}

pub fn detect_from_dir_with_root(
    repo_dir: &Path,
    root_dir: Option<&str>,
) -> Result<DetectedRuntime, ApiError> {
    let normalized_root = normalize_root_dir(root_dir)?;
    let target_dir = if let Some(sub) = &normalized_root {
        let joined = repo_dir.join(sub);
        if !joined.is_dir() {
            return Err(ApiError::BadRequest(format!(
                "Configured root_dir '{sub}' does not exist in repository"
            )));
        }
        joined
    } else {
        repo_dir.to_path_buf()
    };

    let dockerfile_path = target_dir.join("Dockerfile");
    if dockerfile_path.is_file() {
        let content = fs::read_to_string(&dockerfile_path)
            .map_err(|err| ApiError::Internal(format!("Failed to read Dockerfile: {err}")))?;
        if !content.trim().is_empty() {
            return Ok(DetectedRuntime::CustomDockerfile(content));
        }
    }

    let pkg_path = target_dir.join("package.json");
    if pkg_path.is_file() {
        let pkg_json = fs::read_to_string(&pkg_path)
            .map_err(|err| ApiError::Internal(format!("Failed to read package.json: {err}")))?;
        let cfg = NodeDetector::detect_with_lockfiles(
            &pkg_json,
            target_dir.join("package-lock.json").is_file(),
            target_dir.join("pnpm-lock.yaml").is_file(),
            target_dir.join("yarn.lock").is_file(),
        )?;

        return Ok(classify_node_runtime(&pkg_json, cfg));
    }

    let req_path = target_dir.join("requirements.txt");
    let pyproj_path = target_dir.join("pyproject.toml");
    if req_path.is_file() || pyproj_path.is_file() {
        let req = req_path
            .is_file()
            .then(|| fs::read_to_string(&req_path))
            .transpose()
            .map_err(|err| ApiError::Internal(format!("Failed to read requirements.txt: {err}")))?;
        let pyproj = pyproj_path
            .is_file()
            .then(|| fs::read_to_string(&pyproj_path))
            .transpose()
            .map_err(|err| ApiError::Internal(format!("Failed to read pyproject.toml: {err}")))?;

        let files = collect_python_rel_files(&target_dir)?;
        let file_refs: Vec<&str> = files.iter().map(String::as_str).collect();
        let cfg = PythonDetector::detect(req.as_deref(), pyproj.as_deref(), &file_refs)?;
        return Ok(DetectedRuntime::Python(cfg));
    }

    if let Some(sub) = normalized_root {
        return Err(ApiError::BadRequest(format!(
            "Unsupported directory '{sub}': no Dockerfile, package.json, requirements.txt, or pyproject.toml found"
        )));
    }

    let inspection = inspect_local_dir(repo_dir)?;
    Err(format_unsupported_root_error(&inspection))
}

fn collect_local_blob_paths(
    dir: &Path,
    rel_prefix: &str,
    out: &mut Vec<String>,
) -> Result<(), ApiError> {
    let entries = fs::read_dir(dir)
        .map_err(|err| ApiError::Internal(format!("Failed to read repository directory: {err}")))?;

    let mut had_child = false;
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let rel_path = if rel_prefix.is_empty() {
            name.clone()
        } else {
            format!("{rel_prefix}/{name}")
        };
        if file_type.is_file() {
            had_child = true;
            out.push(rel_path);
        } else if file_type.is_dir() && !is_excluded_dir(&name) {
            had_child = true;
            let _ = collect_local_blob_paths(&entry.path(), &rel_path, out);
        }
    }

    if !had_child && !rel_prefix.is_empty() {
        out.push(format!("{rel_prefix}/"));
    }
    Ok(())
}

pub fn inspect_local_dir(repo_dir: &Path) -> Result<RepoInspection, ApiError> {
    let mut blob_paths = Vec::new();
    collect_local_blob_paths(repo_dir, "", &mut blob_paths)?;

    Ok(inspect_repo_paths(
        &repo_dir.display().to_string(),
        "local",
        &blob_paths,
    ))
}

pub fn filter_python_rel_paths<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut files = Vec::new();
    for raw in paths {
        let trimmed = raw.trim_start_matches("./").trim_start_matches('/');
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split('/');
        let first = parts.next().unwrap_or("");
        if first.starts_with('.') || matches!(first, "venv" | "__pycache__" | "node_modules") {
            continue;
        }
        match (parts.next(), parts.next()) {
            (None, None) => files.push(first.to_string()),
            (Some(second), None) if second.ends_with(".py") => {
                files.push(format!("{first}/{second}"));
            }
            _ => {}
        }
    }
    files
}

fn collect_python_rel_files(repo_dir: &Path) -> Result<Vec<String>, ApiError> {
    let mut raw_paths = Vec::new();
    let entries = fs::read_dir(repo_dir)
        .map_err(|err| ApiError::Internal(format!("Failed to read repository directory: {err}")))?;

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        if path.is_file() {
            raw_paths.push(name);
        } else if path.is_dir()
            && let Ok(sub_entries) = fs::read_dir(&path)
        {
            for sub in sub_entries.flatten() {
                if sub.path().is_file() {
                    let sub_name = sub.file_name().to_string_lossy().to_string();
                    raw_paths.push(format!("{name}/{sub_name}"));
                }
            }
        }
    }

    Ok(filter_python_rel_paths(
        raw_paths.iter().map(String::as_str),
    ))
}

pub fn parse_github_owner_repo(repo_url: &str) -> Result<(String, String), ApiError> {
    let trimmed = repo_url.trim().trim_end_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);

    let path = if let Some(rest) = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
        .or_else(|| trimmed.strip_prefix("git@github.com:"))
    {
        rest
    } else if !trimmed.contains("://") && !trimmed.contains(':') {
        trimmed
    } else {
        return Err(ApiError::BadRequest(format!(
            "Unsupported GitHub repository URL: '{repo_url}'"
        )));
    };

    let mut parts = path.split('/');
    let owner = parts.next().unwrap_or("");
    let repo = parts.next().unwrap_or("");
    let valid_seg = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if parts.next().is_some() || !valid_seg(owner) || !valid_seg(repo) {
        return Err(ApiError::BadRequest(format!(
            "Invalid GitHub repository identifier: '{repo_url}'"
        )));
    }

    Ok((owner.to_string(), repo.to_string()))
}

pub fn validate_commit_sha(sha: &str) -> Result<(), ApiError> {
    let trimmed = sha.trim();
    if trimmed.is_empty()
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(ApiError::BadRequest(format!("Invalid commit SHA '{sha}'")));
    }
    Ok(())
}

pub fn validate_git_ref(git_ref: &str) -> Result<(), ApiError> {
    let trimmed = git_ref.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.ends_with('/')
        || trimmed.contains("//")
        || trimmed.contains("..")
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
    {
        return Err(ApiError::BadRequest(format!(
            "Invalid git reference '{git_ref}'"
        )));
    }
    Ok(())
}

async fn fetch_github_tree_blobs(
    http: &reqwest::Client,
    github_api_base: &str,
    access_token: Option<&str>,
    owner: &str,
    repo: &str,
    git_ref: &str,
) -> Result<Vec<String>, ApiError> {
    let base = github_api_base.trim_end_matches('/');
    let tree_url = format!("{base}/repos/{owner}/{repo}/git/trees/{git_ref}?recursive=1");
    let tree_text =
        github_get(http, &tree_url, "application/vnd.github+json", access_token).await?;
    let tree_json: Value = serde_json::from_str(&tree_text)
        .map_err(|err| ApiError::Internal(format!("Invalid GitHub tree JSON response: {err}")))?;
    let entries = tree_json
        .pointer("/tree")
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            ApiError::Internal("GitHub git tree response missing 'tree' array".to_string())
        })?;

    Ok(entries
        .iter()
        .filter(|i| {
            i.get("type").and_then(|v| v.as_str()) == Some("blob")
                && i.get("mode").and_then(|v| v.as_str()) != Some("120000")
        })
        .filter_map(|i| i.get("path").and_then(|v| v.as_str()).map(str::to_string))
        .collect())
}

/// Inspects a GitHub repository's root manifests/lockfiles and top-level directories.
pub async fn inspect_github_repo(
    http: &reqwest::Client,
    github_api_base: &str,
    access_token: Option<&str>,
    repo_url: &str,
    branch: Option<&str>,
) -> Result<RepoInspection, ApiError> {
    let (owner, repo) = parse_github_owner_repo(repo_url)?;
    let base = github_api_base.trim_end_matches('/');

    let resolved_branch = match branch.map(str::trim).filter(|b| !b.is_empty()) {
        Some(b) => {
            validate_git_ref(b)?;
            b.to_string()
        }
        None => {
            let repo_meta_url = format!("{base}/repos/{owner}/{repo}");
            let meta_text = github_get(
                http,
                &repo_meta_url,
                "application/vnd.github+json",
                access_token,
            )
            .await?;
            let meta_json: Value = serde_json::from_str(&meta_text).map_err(|err| {
                ApiError::Internal(format!("Invalid GitHub repository JSON response: {err}"))
            })?;
            meta_json
                .get("default_branch")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|b| !b.is_empty())
                .unwrap_or("main")
                .to_string()
        }
    };

    let blob_paths =
        fetch_github_tree_blobs(http, base, access_token, &owner, &repo, &resolved_branch).await?;

    Ok(inspect_repo_paths(repo_url, &resolved_branch, &blob_paths))
}

/// Inspects a GitHub commit tree (optionally scoped to `root_dir`) and returns
/// `(DetectedRuntime, Option<generated_dockerfile>)`.
pub async fn detect_runtime_from_github(
    http: &reqwest::Client,
    github_api_base: &str,
    access_token: Option<&str>,
    owner: &str,
    repo: &str,
    commit_sha: &str,
    root_dir: Option<&str>,
) -> Result<(DetectedRuntime, Option<String>), ApiError> {
    let normalized_root = normalize_root_dir(root_dir)?;
    let base = github_api_base.trim_end_matches('/');
    let all_blobs =
        fetch_github_tree_blobs(http, base, access_token, owner, repo, commit_sha).await?;

    let scoped_blobs: Vec<String> = match &normalized_root {
        Some(sub) => {
            let prefix = format!("{sub}/");
            let matched: Vec<String> = all_blobs
                .iter()
                .filter_map(|p| {
                    p.trim_start_matches("./")
                        .trim_start_matches('/')
                        .strip_prefix(&prefix)
                        .map(str::to_string)
                })
                .collect();
            if matched.is_empty() {
                return Err(ApiError::BadRequest(format!(
                    "Configured root_dir '{sub}' does not exist in repository '{owner}/{repo}'"
                )));
            }
            matched
        }
        None => all_blobs.clone(),
    };

    let blob_set: HashSet<&str> = scoped_blobs.iter().map(String::as_str).collect();

    let raw_url = |file: &str| {
        let full_path = match &normalized_root {
            Some(sub) => format!("{sub}/{file}"),
            None => file.to_string(),
        };
        format!("{base}/repos/{owner}/{repo}/contents/{full_path}?ref={commit_sha}")
    };

    if blob_set.contains("Dockerfile") {
        let df = github_get(
            http,
            &raw_url("Dockerfile"),
            "application/vnd.github.raw+json",
            access_token,
        )
        .await?;
        if !df.trim().is_empty() {
            return Ok((DetectedRuntime::CustomDockerfile(df), None));
        }
    }

    if blob_set.contains("package.json") {
        let pkg = github_get(
            http,
            &raw_url("package.json"),
            "application/vnd.github.raw+json",
            access_token,
        )
        .await?;
        let cfg = NodeDetector::detect_with_lockfiles(
            &pkg,
            blob_set.contains("package-lock.json"),
            blob_set.contains("pnpm-lock.yaml"),
            blob_set.contains("yarn.lock"),
        )?;
        let runtime = classify_node_runtime(&pkg, cfg);
        return Ok((
            runtime.clone(),
            Some(DockerfileGenerator::resolve_for_root(
                &runtime,
                normalized_root.as_deref(),
            )),
        ));
    }

    let (has_req, has_pyproj) = (
        blob_set.contains("requirements.txt"),
        blob_set.contains("pyproject.toml"),
    );
    if has_req || has_pyproj {
        let req = if has_req {
            Some(
                github_get(
                    http,
                    &raw_url("requirements.txt"),
                    "application/vnd.github.raw+json",
                    access_token,
                )
                .await?,
            )
        } else {
            None
        };
        let pyproj = if has_pyproj {
            Some(
                github_get(
                    http,
                    &raw_url("pyproject.toml"),
                    "application/vnd.github.raw+json",
                    access_token,
                )
                .await?,
            )
        } else {
            None
        };
        let py_paths = filter_python_rel_paths(scoped_blobs.iter().map(String::as_str));
        let py_refs: Vec<&str> = py_paths.iter().map(String::as_str).collect();
        let runtime = DetectedRuntime::Python(PythonDetector::detect(
            req.as_deref(),
            pyproj.as_deref(),
            &py_refs,
        )?);
        return Ok((
            runtime.clone(),
            Some(DockerfileGenerator::resolve_for_root(
                &runtime,
                normalized_root.as_deref(),
            )),
        ));
    }

    if let Some(sub) = normalized_root {
        return Err(ApiError::BadRequest(format!(
            "Unsupported directory '{sub}': no Dockerfile, package.json, requirements.txt, or pyproject.toml found"
        )));
    }

    let inspection = inspect_repo_paths(&format!("{owner}/{repo}"), commit_sha, &all_blobs);
    Err(format_unsupported_root_error(&inspection))
}

const MAX_GITHUB_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

async fn github_get(
    http: &reqwest::Client,
    url: &str,
    accept: &str,
    access_token: Option<&str>,
) -> Result<String, ApiError> {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static("shipyard-cloud"));
    headers.insert(
        ACCEPT,
        HeaderValue::from_str(accept)
            .map_err(|err| ApiError::Internal(format!("Invalid GitHub Accept header: {err}")))?,
    );
    if let Some(token) = access_token {
        let val = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|err| {
            ApiError::Internal(format!("Invalid GitHub Authorization header: {err}"))
        })?;
        headers.insert(AUTHORIZATION, val);
    }

    let mut resp = http
        .get(url)
        .headers(headers)
        .send()
        .await
        .map_err(|err| ApiError::Internal(format!("GitHub API request failed: {err}")))?;
    let status = resp.status();
    if let Some(len) = resp.content_length()
        && len as usize > MAX_GITHUB_RESPONSE_BYTES
    {
        return Err(ApiError::BadRequest(format!(
            "GitHub API response exceeds {MAX_GITHUB_RESPONSE_BYTES} byte limit"
        )));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|err| ApiError::Internal(format!("Failed reading GitHub API response: {err}")))?
    {
        if buf.len().saturating_add(chunk.len()) > MAX_GITHUB_RESPONSE_BYTES {
            return Err(ApiError::BadRequest(format!(
                "GitHub API response exceeds {MAX_GITHUB_RESPONSE_BYTES} byte limit"
            )));
        }
        buf.extend_from_slice(&chunk);
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    if !status.is_success() {
        return Err(ApiError::Internal(format!(
            "GitHub API '{url}' returned HTTP {status}: {text}"
        )));
    }
    Ok(text)
}
