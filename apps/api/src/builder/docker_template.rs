use crate::builder::detector::{
    DetectedRuntime, NodeProjectConfig, PackageManager, PythonPackageManager, PythonProjectConfig,
};
use std::fmt::Write;

pub struct DockerfileGenerator;

fn node_pm_config(pm: PackageManager) -> (&'static str, &'static str) {
    match pm {
        PackageManager::Npm => ("package-lock.json*", ""),
        PackageManager::Pnpm => (
            "pnpm-lock.yaml*",
            "RUN corepack enable && corepack prepare pnpm@latest --activate\n",
        ),
        PackageManager::Yarn => (
            "yarn.lock*",
            "RUN corepack enable && corepack prepare yarn@stable --activate\n",
        ),
    }
}

fn write_node_deps_and_builder(
    dockerfile: &mut String,
    version: &str,
    config: &NodeProjectConfig,
    sub: Option<&str>,
    build_cmd: Option<&str>,
    arg_lines: &str,
) {
    let (lockfile, pm_setup) = node_pm_config(config.package_manager);
    let (deps_workdir, copy_manifests) = match sub {
        Some(dir) => (
            format!("/app/{dir}"),
            format!("{dir}/package.json {dir}/{lockfile}"),
        ),
        None => ("/app".to_string(), format!("package.json {lockfile}")),
    };

    let _ = writeln!(
        dockerfile,
        "# Stage 1: Dependencies\n\
         FROM node:{version} AS deps\n\
         WORKDIR {deps_workdir}\n\
         {pm_setup}\
         COPY {copy_manifests} ./\n\
         RUN {}\n",
        config.install_command
    );

    if let Some(cmd) = build_cmd {
        let copy_and_workdir = match sub {
            Some(dir) => format!(
                "COPY . .\n\
                 WORKDIR /app/{dir}\n\
                 COPY --from=deps /app/{dir}/node_modules ./node_modules\n"
            ),
            None => "COPY --from=deps /app/node_modules ./node_modules\nCOPY . .\n".to_string(),
        };
        let _ = writeln!(
            dockerfile,
            "# Stage 2: Builder\n\
             FROM node:{version} AS builder\n\
             WORKDIR /app\n\
             {pm_setup}\
             {copy_and_workdir}\
             {arg_lines}\
             RUN {cmd}\n"
        );
    }
}

impl DockerfileGenerator {
    /**
     * Generates a hardened, multi-stage Dockerfile from a [`NodeProjectConfig`].
     *
     * # Examples
     *
     * ```rust
     * use shipyard_api::builder::{DockerfileGenerator, NodeProjectConfig, PackageManager};
     *
     * let config = NodeProjectConfig {
     *     package_manager: PackageManager::Npm,
     *     install_command: "npm ci".to_string(),
     *     build_command: Some("npm run build".to_string()),
     *     start_command: "node server.js".to_string(),
     * };
     *
     * let dockerfile = DockerfileGenerator::generate(&config, Some("20-alpine"));
     * assert!(dockerfile.contains("FROM node:20-alpine AS deps"));
     * ```
     */
    pub fn generate(config: &NodeProjectConfig, node_version: Option<&str>) -> String {
        Self::generate_for_root(config, node_version, None)
    }

    /// Generates a hardened, multi-stage Node.js Dockerfile, optionally scoped to a monorepo `root_dir`
    /// while keeping the repo root as Docker build context so sibling workspace files remain readable.
    pub fn generate_for_root(
        config: &NodeProjectConfig,
        node_version: Option<&str>,
        root_dir: Option<&str>,
    ) -> String {
        let version = node_version.unwrap_or("22-alpine");
        let sub = root_dir
            .map(|r| r.trim_matches('/'))
            .filter(|r| !r.is_empty());

        let mut dockerfile = String::with_capacity(1024);
        write_node_deps_and_builder(
            &mut dockerfile,
            version,
            config,
            sub,
            config.build_command.as_deref(),
            "",
        );

        let _ = writeln!(
            dockerfile,
            "# Stage 3: Production Runner\n\
             FROM node:{version} AS runner\n\
             WORKDIR /app\n\
             ENV NODE_ENV=production\n\
             ENV PORT=3000\n\
             USER node",
        );

        match (sub, config.build_command.is_some()) {
            (Some(dir), true) => {
                let _ = writeln!(
                    dockerfile,
                    "COPY --from=builder --chown=node:node /app ./\nWORKDIR /app/{dir}"
                );
            }
            (Some(dir), false) => {
                let _ = writeln!(
                    dockerfile,
                    "COPY --chown=node:node . ./\n\
                     COPY --from=deps --chown=node:node /app/{dir}/node_modules ./{dir}/node_modules\n\
                     WORKDIR /app/{dir}"
                );
            }
            (None, true) => {
                dockerfile.push_str("COPY --from=builder --chown=node:node /app ./\n");
            }
            (None, false) => {
                dockerfile.push_str(
                    "COPY --from=deps --chown=node:node /app/node_modules ./node_modules\n\
                     COPY --chown=node:node . ./\n",
                );
            }
        }

        let formatted_cmd = Self::format_cmd(&config.start_command);
        let _ = writeln!(
            dockerfile,
            "EXPOSE 3000\n\
             HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \\\n  \
               CMD node -e \"const s=require('net').connect(3000,'127.0.0.1',()=>{{s.end();process.exit(0)}});s.on('error',()=>process.exit(1))\"\n\
             CMD {formatted_cmd}",
        );

        dockerfile
    }

    /// Generates a hardened, multi-stage Dockerfile for a Node-built static frontend served via
    /// non-root nginx on port 3000 with SPA fallback routing.
    pub fn generate_static_for_root(
        config: &NodeProjectConfig,
        output_dir: &str,
        root_dir: Option<&str>,
        build_arg_keys: &[String],
    ) -> String {
        let sub = root_dir
            .map(|r| r.trim_matches('/'))
            .filter(|r| !r.is_empty());
        let out_dir = output_dir.trim_matches('/');
        let build_cmd = config.build_command.as_deref().unwrap_or("npm run build");

        let mut arg_lines = String::new();
        for key in build_arg_keys {
            let _ = writeln!(arg_lines, "ARG {key}");
        }

        let mut dockerfile = String::with_capacity(1024);
        write_node_deps_and_builder(
            &mut dockerfile,
            "22-alpine",
            config,
            sub,
            Some(build_cmd),
            &arg_lines,
        );

        let built_path = match sub {
            Some(dir) => format!("/app/{dir}/{out_dir}"),
            None => format!("/app/{out_dir}"),
        };
        let _ = writeln!(
            dockerfile,
            "# Stage 3: Static Runner\n\
             FROM nginxinc/nginx-unprivileged:1.27-alpine AS runner\n\
             RUN printf 'server {{\\n  listen 3000;\\n  root /usr/share/nginx/html;\\n  index index.html;\\n  location / {{\\n    try_files $uri $uri/ /index.html;\\n  }}\\n}}\\n' > /etc/nginx/conf.d/default.conf\n\
             COPY --from=builder --chown=nginx:nginx {built_path} /usr/share/nginx/html\n\
             EXPOSE 3000\n\
             HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \\\n  \
               CMD wget -qO- http://127.0.0.1:3000/ >/dev/null || exit 1\n\
             CMD [\"nginx\", \"-g\", \"daemon off;\"]",
        );

        dockerfile
    }

    /// Generates a hardened, multi-stage Dockerfile for a detected Python web service.
    pub fn generate_python(config: &PythonProjectConfig, python_version: Option<&str>) -> String {
        Self::generate_python_for_root(config, python_version, None)
    }

    /// Generates a hardened, multi-stage Python Dockerfile, optionally scoped to a monorepo `root_dir`.
    pub fn generate_python_for_root(
        config: &PythonProjectConfig,
        python_version: Option<&str>,
        root_dir: Option<&str>,
    ) -> String {
        let version = python_version.unwrap_or("3.12-slim");
        let sub = root_dir
            .map(|r| r.trim_matches('/'))
            .filter(|r| !r.is_empty());
        let mut dockerfile = String::with_capacity(1024);

        let copy_and_install = match (config.package_manager, sub) {
            (PythonPackageManager::Pip, Some(dir)) => format!(
                "COPY {dir}/requirements.txt ./{dir}/requirements.txt\nWORKDIR /app/{dir}\n"
            ),
            (PythonPackageManager::Pyproject, Some(dir)) => {
                format!("COPY . .\nWORKDIR /app/{dir}\n")
            }
            (PythonPackageManager::Pip, None) => "COPY requirements.txt ./\n".to_string(),
            (PythonPackageManager::Pyproject, None) => {
                "COPY pyproject.toml ./\nCOPY . .\n".to_string()
            }
        };

        let _ = writeln!(
            dockerfile,
            "# Stage 1: Builder\n\
             FROM python:{version} AS builder\n\
             WORKDIR /app\n\
             RUN python -m venv /opt/venv\n\
             ENV PATH=\"/opt/venv/bin:$PATH\"\n\
             {copy_and_install}\
             RUN pip install --upgrade pip && {}\n",
            config.install_command
        );

        let runner_workdir = sub
            .map(|dir| format!("WORKDIR /app/{dir}\n"))
            .unwrap_or_default();
        let formatted_cmd = Self::format_cmd(&config.start_command);
        let _ = writeln!(
            dockerfile,
            "# Stage 2: Production Runner\n\
             FROM python:{version} AS runner\n\
             WORKDIR /app\n\
             ENV PYTHONDONTWRITEBYTECODE=1\n\
             ENV PYTHONUNBUFFERED=1\n\
             ENV PORT=3000\n\
             ENV PATH=\"/opt/venv/bin:$PATH\"\n\
             RUN useradd --create-home --shell /bin/bash appuser\n\
             COPY --from=builder --chown=appuser:appuser /opt/venv /opt/venv\n\
             COPY --chown=appuser:appuser . .\n\
             {runner_workdir}\
             USER appuser\n\
             EXPOSE 3000\n\
             HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \\\n  \
               CMD python -c \"import socket; s=socket.create_connection(('127.0.0.1', 3000), timeout=2); s.close()\" || exit 1\n\
             CMD {formatted_cmd}",
        );

        dockerfile
    }

    /// Resolves the final Dockerfile for any detected runtime (custom passthrough, Node.js, or Python).
    pub fn resolve(runtime: &DetectedRuntime) -> String {
        Self::resolve_for_root(runtime, None)
    }

    /// Resolves the final Dockerfile for a detected runtime, scoped to `root_dir` when building from repo root.
    pub fn resolve_for_root(runtime: &DetectedRuntime, root_dir: Option<&str>) -> String {
        match runtime {
            DetectedRuntime::CustomDockerfile(raw) => raw.clone(),
            DetectedRuntime::Node(cfg) => Self::generate_for_root(cfg, None, root_dir),
            DetectedRuntime::StaticSite { node, output_dir } => {
                Self::generate_static_for_root(node, output_dir, root_dir, &[])
            }
            DetectedRuntime::Python(cfg) => Self::generate_python_for_root(cfg, None, root_dir),
        }
    }

    fn format_cmd(start_command: &str) -> String {
        let words: Vec<String> = start_command
            .split_whitespace()
            .map(|w| format!("\"{w}\""))
            .collect();
        if words.is_empty() {
            "[\"node\", \"server.js\"]".to_string()
        } else {
            format!("[{}]", words.join(", "))
        }
    }
}
