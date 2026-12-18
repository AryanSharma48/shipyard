use crate::builder::detector::{
    DetectedRuntime, NodeProjectConfig, PackageManager, PythonPackageManager, PythonProjectConfig,
};
use std::fmt::Write;

pub struct DockerfileGenerator;

impl DockerfileGenerator {
    /**
     * Generates a hardened, multi-stage Dockerfile from a [`NodeProjectConfig`].
     *
     * The generated Dockerfile follows security and caching best practices:
     * 1. Stage 1 (deps): Installs dependencies with cached lockfile
     * 2. Stage 2 (builder): Runs build script (if configured)
     * 3. Stage 3 (runner): Minimal alpine image, non-root `node` user, healthcheck, and exposed port 3000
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
        let (lockfile, pm_setup) = match config.package_manager {
            PackageManager::Npm => ("package-lock.json*", ""),
            PackageManager::Pnpm => (
                "pnpm-lock.yaml*",
                "RUN corepack enable && corepack prepare pnpm@latest --activate\n",
            ),
            PackageManager::Yarn => (
                "yarn.lock*",
                "RUN corepack enable && corepack prepare yarn@stable --activate\n",
            ),
        };

        let mut dockerfile = String::with_capacity(1024);

        if let Some(dir) = sub {
            // Stage 1: deps
            let _ = writeln!(
                dockerfile,
                "# Stage 1: Dependencies\n\
                FROM node:{version} AS deps\n\
                WORKDIR /app/{dir}\n\
                {pm_setup}\
                COPY {dir}/package.json {dir}/{lockfile} ./\n\
                RUN {install_cmd}\n",
                install_cmd = config.install_command
            );

            // Stage 2: builder
            if let Some(build_cmd) = &config.build_command {
                let _ = writeln!(
                    dockerfile,
                    "# Stage 2: Builder\n\
                    FROM node:{version} AS builder\n\
                    WORKDIR /app\n\
                    {pm_setup}\
                    COPY . .\n\
                    WORKDIR /app/{dir}\n\
                    COPY --from=deps /app/{dir}/node_modules ./node_modules\n\
                    RUN {build_cmd}\n",
                );
            }

            // Stage 3: runner
            let _ = writeln!(
                dockerfile,
                "# Stage 3: Production Runner\n\
                FROM node:{version} AS runner\n\
                WORKDIR /app\n\
                ENV NODE_ENV=production\n\
                ENV PORT=3000\n\
                USER node",
            );

            if config.build_command.is_some() {
                let _ = writeln!(
                    dockerfile,
                    "COPY --from=builder --chown=node:node /app ./\n\
                    WORKDIR /app/{dir}",
                );
            } else {
                let _ = writeln!(
                    dockerfile,
                    "COPY --chown=node:node . ./\n\
                    COPY --from=deps --chown=node:node /app/{dir}/node_modules ./{dir}/node_modules\n\
                    WORKDIR /app/{dir}",
                );
            }
        } else {
            // Stage 1: deps
            let _ = writeln!(
                dockerfile,
                "# Stage 1: Dependencies\n\
                FROM node:{version} AS deps\n\
                WORKDIR /app\n\
                {pm_setup}\
                COPY package.json {lockfile} ./\n\
                RUN {install_cmd}\n",
                install_cmd = config.install_command
            );

            // Stage 2: builder
            if let Some(build_cmd) = &config.build_command {
                let _ = writeln!(
                    dockerfile,
                    "# Stage 2: Builder\n\
                    FROM node:{version} AS builder\n\
                    WORKDIR /app\n\
                    {pm_setup}\
                    COPY --from=deps /app/node_modules ./node_modules\n\
                    COPY . .\n\
                    RUN {build_cmd}\n",
                );
            }

            // Stage 3: runner
            let _ = writeln!(
                dockerfile,
                "# Stage 3: Production Runner\n\
                FROM node:{version} AS runner\n\
                WORKDIR /app\n\
                ENV NODE_ENV=production\n\
                ENV PORT=3000\n\
                USER node",
            );

            if config.build_command.is_some() {
                dockerfile.push_str("COPY --from=builder --chown=node:node /app ./\n");
            } else {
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
        let version = "22-alpine";
        let sub = root_dir
            .map(|r| r.trim_matches('/'))
            .filter(|r| !r.is_empty());
        let out_dir = output_dir.trim_matches('/');
        let (lockfile, pm_setup) = match config.package_manager {
            PackageManager::Npm => ("package-lock.json*", ""),
            PackageManager::Pnpm => (
                "pnpm-lock.yaml*",
                "RUN corepack enable && corepack prepare pnpm@latest --activate\n",
            ),
            PackageManager::Yarn => (
                "yarn.lock*",
                "RUN corepack enable && corepack prepare yarn@stable --activate\n",
            ),
        };
        let build_cmd = config.build_command.as_deref().unwrap_or("npm run build");

        let mut arg_lines = String::new();
        for key in build_arg_keys {
            let _ = writeln!(arg_lines, "ARG {key}");
        }

        let mut dockerfile = String::with_capacity(1024);
        let built_path = if let Some(dir) = sub {
            let _ = writeln!(
                dockerfile,
                "# Stage 1: Dependencies\n\
                FROM node:{version} AS deps\n\
                WORKDIR /app/{dir}\n\
                {pm_setup}\
                COPY {dir}/package.json {dir}/{lockfile} ./\n\
                RUN {install_cmd}\n\n\
                # Stage 2: Builder\n\
                FROM node:{version} AS builder\n\
                WORKDIR /app\n\
                {pm_setup}\
                COPY . .\n\
                WORKDIR /app/{dir}\n\
                COPY --from=deps /app/{dir}/node_modules ./node_modules\n\
                {arg_lines}\
                RUN {build_cmd}\n",
                install_cmd = config.install_command
            );
            format!("/app/{dir}/{out_dir}")
        } else {
            let _ = writeln!(
                dockerfile,
                "# Stage 1: Dependencies\n\
                FROM node:{version} AS deps\n\
                WORKDIR /app\n\
                {pm_setup}\
                COPY package.json {lockfile} ./\n\
                RUN {install_cmd}\n\n\
                # Stage 2: Builder\n\
                FROM node:{version} AS builder\n\
                WORKDIR /app\n\
                {pm_setup}\
                COPY --from=deps /app/node_modules ./node_modules\n\
                COPY . .\n\
                {arg_lines}\
                RUN {build_cmd}\n",
                install_cmd = config.install_command
            );
            format!("/app/{out_dir}")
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
                "COPY {dir}/requirements.txt ./{dir}/requirements.txt\n\
                WORKDIR /app/{dir}\n\
                RUN pip install --upgrade pip && {install_cmd}\n",
                install_cmd = config.install_command
            ),
            (PythonPackageManager::Pyproject, Some(dir)) => format!(
                "COPY . .\n\
                WORKDIR /app/{dir}\n\
                RUN pip install --upgrade pip && {install_cmd}\n",
                install_cmd = config.install_command
            ),
            (PythonPackageManager::Pip, None) => format!(
                "COPY requirements.txt ./\n\
                RUN pip install --upgrade pip && {install_cmd}\n",
                install_cmd = config.install_command
            ),
            (PythonPackageManager::Pyproject, None) => format!(
                "COPY pyproject.toml ./\n\
                COPY . .\n\
                RUN pip install --upgrade pip && {install_cmd}\n",
                install_cmd = config.install_command
            ),
        };

        let _ = writeln!(
            dockerfile,
            "# Stage 1: Builder\n\
            FROM python:{version} AS builder\n\
            WORKDIR /app\n\
            RUN python -m venv /opt/venv\n\
            ENV PATH=\"/opt/venv/bin:$PATH\"\n\
            {copy_and_install}"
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
        let mut words = start_command.split_whitespace();
        let first = match words.next() {
            Some(w) => w,
            None => return "[\"node\", \"server.js\"]".to_string(),
        };

        let mut out = String::from("[\"");
        out.push_str(first);
        out.push('"');

        for word in words {
            out.push_str(", \"");
            out.push_str(word);
            out.push('"');
        }

        out.push(']');
        out
    }
}
