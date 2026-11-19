use crate::error::ApiError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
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
            if has_file("wsgi.py") {
                "gunicorn wsgi:app --bind 0.0.0.0:3000".to_string()
            } else if has_file("main.py") {
                "gunicorn main:app --bind 0.0.0.0:3000".to_string()
            } else {
                "gunicorn app:app --bind 0.0.0.0:3000".to_string()
            }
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
    Python(PythonProjectConfig),
}

pub fn detect_from_dir(repo_dir: &Path) -> Result<DetectedRuntime, ApiError> {
    let dockerfile_path = repo_dir.join("Dockerfile");
    if dockerfile_path.is_file() {
        let content = fs::read_to_string(&dockerfile_path)
            .map_err(|err| ApiError::Internal(format!("Failed to read Dockerfile: {err}")))?;
        if !content.trim().is_empty() {
            return Ok(DetectedRuntime::CustomDockerfile(content));
        }
    }

    let pkg_path = repo_dir.join("package.json");
    if pkg_path.is_file() {
        let pkg_json = fs::read_to_string(&pkg_path)
            .map_err(|err| ApiError::Internal(format!("Failed to read package.json: {err}")))?;
        let mut cfg = NodeDetector::detect_from_package_json(&pkg_json)?;

        let json: Value = serde_json::from_str(&pkg_json)
            .map_err(|err| ApiError::BadRequest(format!("Failed to parse package.json: {err}")))?;
        let has_explicit_pm = json
            .get("packageManager")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty());

        if !has_explicit_pm {
            let lock_pm = if repo_dir.join("pnpm-lock.yaml").is_file() {
                Some(PackageManager::Pnpm)
            } else if repo_dir.join("yarn.lock").is_file() {
                Some(PackageManager::Yarn)
            } else {
                None
            };

            if let Some(pm) = lock_pm {
                cfg.package_manager = pm;
                cfg.install_command = match pm {
                    PackageManager::Npm => "npm ci".to_string(),
                    PackageManager::Pnpm => "pnpm install --frozen-lockfile".to_string(),
                    PackageManager::Yarn => "yarn install --frozen-lockfile".to_string(),
                };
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

        return Ok(DetectedRuntime::Node(cfg));
    }

    let req_path = repo_dir.join("requirements.txt");
    let pyproj_path = repo_dir.join("pyproject.toml");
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

        let files = collect_python_rel_files(repo_dir)?;
        let file_refs: Vec<&str> = files.iter().map(String::as_str).collect();
        let cfg = PythonDetector::detect(req.as_deref(), pyproj.as_deref(), &file_refs)?;
        return Ok(DetectedRuntime::Python(cfg));
    }

    Err(ApiError::BadRequest(
        "Unsupported repository: no Dockerfile, package.json, requirements.txt, or pyproject.toml found"
            .to_string(),
    ))
}

fn collect_python_rel_files(repo_dir: &Path) -> Result<Vec<String>, ApiError> {
    let mut files = Vec::new();
    let entries = fs::read_dir(repo_dir)
        .map_err(|err| ApiError::Internal(format!("Failed to read repository directory: {err}")))?;

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || matches!(name.as_str(), "venv" | "__pycache__" | "node_modules")
        {
            continue;
        }
        let path = entry.path();
        if path.is_file() {
            files.push(name);
        } else if path.is_dir()
            && let Ok(sub_entries) = fs::read_dir(&path)
        {
            for sub in sub_entries.flatten() {
                if sub.path().is_file() {
                    let sub_name = sub.file_name().to_string_lossy().to_string();
                    if sub_name.ends_with(".py") {
                        files.push(format!("{name}/{sub_name}"));
                    }
                }
            }
        }
    }

    Ok(files)
}
