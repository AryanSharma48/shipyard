import type {
  Build,
  BuildLog,
  CreateProjectRequest,
  Deployment,
  InspectRepoRequest,
  Project,
  ProjectEnvVarsResponse,
  ProjectRuntimeLogsResponse,
  RepoInspection,
  TriggerBuildRequest,
  UpdateProjectRequest,
  UpsertEnvVarsRequest,
} from '@/services/api';

const minsAgo = (m: number) => new Date(Date.now() - m * 60_000).toISOString();

let demoProjects: Project[] = [
  {
    id: 'demo-proj-orders-api',
    name: 'orders-api',
    repo_url: 'https://github.com/shipyard-demo/orders-api',
    default_branch: 'main',
    root_dir: 'apps/api',
    created_at: minsAgo(60 * 24 * 6),
    updated_at: minsAgo(4),
  },
  {
    id: 'demo-proj-billing-worker',
    name: 'billing-worker',
    repo_url: 'https://github.com/shipyard-demo/billing-worker',
    default_branch: 'main',
    root_dir: null,
    created_at: minsAgo(60 * 24 * 12),
    updated_at: minsAgo(52),
  },
  {
    id: 'demo-proj-edge-gateway',
    name: 'edge-gateway',
    repo_url: 'https://github.com/shipyard-demo/edge-gateway',
    default_branch: 'release',
    root_dir: 'services/gateway',
    created_at: minsAgo(60 * 24 * 20),
    updated_at: minsAgo(180),
  },
];

let demoDeployments: Record<string, Deployment[]> = {
  'demo-proj-orders-api': [
    {
      id: 'demo-dep-101',
      project_id: 'demo-proj-orders-api',
      build_id: 'demo-build-101',
      environment: 'production',
      target_type: 'ecs_fargate',
      commit_sha: 'a94f21c8e3b04d1f9c2a8b7e6d5c4a3b2c1d0e9f',
      status: 'Healthy',
      target_url: 'http://127.0.0.1:3000/apps/orders-api/',
      created_at: minsAgo(6),
      started_at: minsAgo(5),
      finished_at: minsAgo(4),
      failure_reason: null,
    },
    {
      id: 'demo-dep-100',
      project_id: 'demo-proj-orders-api',
      build_id: 'demo-build-100',
      environment: 'production',
      target_type: 'ecs_fargate',
      commit_sha: '7c3e10b2a9d4f8c1e2b3a4d5f6e7c8b9a0d1e2f3',
      status: 'Failed',
      target_url: null,
      created_at: minsAgo(48),
      started_at: minsAgo(47),
      finished_at: minsAgo(45),
      failure_reason: 'Health check GET /health returned 503 after 30s timeout; auto-rolled back to previous healthy task revision.',
    },
    {
      id: 'demo-dep-099',
      project_id: 'demo-proj-orders-api',
      build_id: 'demo-build-099',
      environment: 'production',
      target_type: 'ecs_fargate',
      commit_sha: '4b2d98f1c7a6e5d4c3b2a1f0e9d8c7b6a5f4e3d2',
      status: 'Superseded',
      target_url: 'http://127.0.0.1:3000/apps/orders-api/',
      created_at: minsAgo(360),
      started_at: minsAgo(359),
      finished_at: minsAgo(357),
      failure_reason: null,
    },
  ],
  'demo-proj-billing-worker': [
    {
      id: 'demo-dep-201',
      project_id: 'demo-proj-billing-worker',
      build_id: 'demo-build-201',
      environment: 'production',
      target_type: 'ecs_fargate',
      commit_sha: 'e12c88a4f9b0d1e2c3a4b5f6d7e8c9a0b1c2d3e4',
      status: 'Healthy',
      target_url: 'http://127.0.0.1:3000/apps/billing-worker/',
      created_at: minsAgo(55),
      started_at: minsAgo(54),
      finished_at: minsAgo(52),
      failure_reason: null,
    },
    {
      id: 'demo-dep-200',
      project_id: 'demo-proj-billing-worker',
      build_id: 'demo-build-200',
      environment: 'staging',
      target_type: 'ecs_fargate',
      commit_sha: '9f0a77b3c2d1e4f5a6b7c8d9e0f1a2b3c4d5e6f7',
      status: 'RolledBack',
      target_url: null,
      created_at: minsAgo(240),
      started_at: minsAgo(239),
      finished_at: minsAgo(236),
      failure_reason: 'Manual rollback triggered by operator.',
    },
  ],
  'demo-proj-edge-gateway': [
    {
      id: 'demo-dep-301',
      project_id: 'demo-proj-edge-gateway',
      build_id: 'demo-build-301',
      environment: 'production',
      target_type: 'ecs_fargate',
      commit_sha: '55d1c0a8b9e7f6d5c4b3a2e1f0d9c8b7a6e5d4c3',
      status: 'Healthy',
      target_url: 'http://127.0.0.1:3000/apps/edge-gateway/',
      created_at: minsAgo(185),
      started_at: minsAgo(183),
      finished_at: minsAgo(180),
      failure_reason: null,
    },
  ],
};

const demoBuilds: Record<string, Build[]> = {
  'demo-proj-orders-api': [
    {
      id: 'demo-build-101',
      project_id: 'demo-proj-orders-api',
      commit_sha: 'a94f21c8e3b04d1f9c2a8b7e6d5c4a3b2c1d0e9f',
      branch: 'main',
      status: 'Succeeded',
      image_digest: 'sha256:9c8e7f6a5b4d3c2e1f0a9b8c7d6e5f4a3b2c1d0e9f8a7b6c5d4e3f2a1b0c9d8e',
      created_at: minsAgo(7),
      started_at: minsAgo(7),
      finished_at: minsAgo(6),
      failure_reason: null,
    },
    {
      id: 'demo-build-100',
      project_id: 'demo-proj-orders-api',
      commit_sha: '7c3e10b2a9d4f8c1e2b3a4d5f6e7c8b9a0d1e2f3',
      branch: 'main',
      status: 'Succeeded',
      image_digest: 'sha256:4a3b2c1d0e9f8a7b6c5d4e3f2a1b0c9d8e7f6a5b4d3c2e1f0a9b8c7d6e5f4a3b',
      created_at: minsAgo(50),
      started_at: minsAgo(50),
      finished_at: minsAgo(48),
      failure_reason: null,
    },
  ],
  'demo-proj-billing-worker': [
    {
      id: 'demo-build-201',
      project_id: 'demo-proj-billing-worker',
      commit_sha: 'e12c88a4f9b0d1e2c3a4b5f6d7e8c9a0b1c2d3e4',
      branch: 'main',
      status: 'Succeeded',
      image_digest: 'sha256:1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9f0a1b2c',
      created_at: minsAgo(57),
      started_at: minsAgo(57),
      finished_at: minsAgo(55),
      failure_reason: null,
    },
  ],
  'demo-proj-edge-gateway': [
    {
      id: 'demo-build-301',
      project_id: 'demo-proj-edge-gateway',
      commit_sha: '55d1c0a8b9e7f6d5c4b3a2e1f0d9c8b7a6e5d4c3',
      branch: 'release',
      status: 'Succeeded',
      image_digest: 'sha256:7f6e5d4c3b2a1908f7e6d5c4b3a29180f7e6d5c4b3a29180f7e6d5c4b3a29180',
      created_at: minsAgo(188),
      started_at: minsAgo(188),
      finished_at: minsAgo(185),
      failure_reason: null,
    },
  ],
};

const demoBuildLogs: Record<string, BuildLog> = {
  'demo-build-101': {
    build_id: 'demo-build-101',
    truncated: false,
    updated_at: minsAgo(6),
    content: [
      '[shipyard] Cloning https://github.com/shipyard-demo/orders-api @ a94f21c8',
      '[shipyard] Inspecting root_dir: apps/api',
      '[detector] Auto-detected Node.js (pnpm) via package.json + pnpm-lock.yaml',
      '[docker]   Synthesized hardened multi-stage Dockerfile (USER node, HEALTHCHECK)',
      '[codebuild] Step 1/7 : FROM node:22-alpine AS builder',
      '[codebuild] Step 4/7 : RUN corepack enable && pnpm install --frozen-lockfile',
      '[codebuild] Step 5/7 : RUN pnpm run build',
      '[codebuild] Pushing image to Amazon ECR -> sha256:9c8e7f6a5b4d3c2e...',
      '[ecs]      Registered Fargate Spot task definition (0.25 vCPU / 0.5 GB)',
      '[ecs]      Health check GET /health -> 200 OK (112ms)',
      '[ecr]      Updated active-demo-proj-orders-api protection tag',
      '[shipyard] Deployment marked Healthy.',
    ].join('\n'),
  },
  'demo-build-100': {
    build_id: 'demo-build-100',
    truncated: false,
    updated_at: minsAgo(45),
    content: [
      '[shipyard] Cloning https://github.com/shipyard-demo/orders-api @ 7c3e10b2',
      '[detector] Auto-detected Node.js (pnpm) in apps/api',
      '[codebuild] Image built and pushed -> sha256:4a3b2c1d0e9f8a7b...',
      '[ecs]      Starting ECS Fargate Spot task revision :14',
      '[ecs]      Waiting for /health on container IP 54.210.18.42:3000...',
      '[error]    Health check GET /health returned 503 Service Unavailable (DATABASE_URL timeout)',
      '[rollback] Restoring previous healthy task revision :13',
      '[shipyard] Deployment marked Failed; previous healthy release preserved.',
    ].join('\n'),
  },
  'demo-build-099': {
    build_id: 'demo-build-099',
    truncated: false,
    updated_at: minsAgo(357),
    content: [
      '[shipyard] Build succeeded for commit 4b2d98f1',
      '[ecs]      Health check GET /health -> 200 OK',
      '[shipyard] Release superseded by newer healthy deployment demo-dep-101.',
    ].join('\n'),
  },
  'demo-build-201': {
    build_id: 'demo-build-201',
    truncated: false,
    updated_at: minsAgo(55),
    content: [
      '[shipyard] Cloning https://github.com/shipyard-demo/billing-worker @ e12c88a4',
      '[detector] Auto-detected Python (FastAPI + Uvicorn) via requirements.txt',
      '[docker]   Synthesized hardened non-root Python 3.12 Dockerfile',
      '[codebuild] Installed 24 wheels in 9.4s',
      '[codebuild] Pushed OCI digest sha256:1b2c3d4e5f6a7b8c...',
      '[ecs]      Health check GET /health -> 200 OK',
      '[shipyard] Deployment marked Healthy.',
    ].join('\n'),
  },
  'demo-build-301': {
    build_id: 'demo-build-301',
    truncated: false,
    updated_at: minsAgo(185),
    content: [
      '[shipyard] Cloning https://github.com/shipyard-demo/edge-gateway @ 55d1c0a8',
      '[detector] Custom Dockerfile detected in services/gateway (passthrough enabled)',
      '[codebuild] cargo build --release finished in 41.2s',
      '[codebuild] Pushed OCI digest sha256:7f6e5d4c3b2a1908...',
      '[ecs]      Health check GET /health -> 200 OK',
      '[shipyard] Deployment marked Healthy.',
    ].join('\n'),
  },
};

const demoEnvVars: Record<string, Record<string, Record<string, string>>> = {
  'demo-proj-orders-api': {
    production: {
      PORT: '3000',
      NODE_ENV: 'production',
      DATABASE_URL: '********',
      STRIPE_SECRET_KEY: '********',
    },
  },
};

export const demoApi = {
  health: async () => ({ status: 'ok' }),
  listProjects: async (): Promise<Project[]> => [...demoProjects],
  getProject: async (id: string): Promise<Project> => {
    const found = demoProjects.find((p) => p.id === id);
    if (!found) throw new Error(`Demo project ${id} not found`);
    return { ...found };
  },
  createProject: async (data: CreateProjectRequest): Promise<Project> => {
    const now = new Date().toISOString();
    const project: Project = {
      id: `demo-proj-${Date.now()}`,
      name: data.name.trim(),
      repo_url: data.repo_url.trim(),
      default_branch: data.default_branch?.trim() || 'main',
      root_dir: data.root_dir ?? null,
      created_at: now,
      updated_at: now,
    };
    demoProjects = [project, ...demoProjects];
    demoDeployments[project.id] = [
      {
        id: `demo-dep-${Date.now()}`,
        project_id: project.id,
        build_id: 'demo-build-101',
        environment: 'production',
        target_type: 'ecs_fargate',
        commit_sha: '1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b',
        status: 'Healthy',
        target_url: `http://127.0.0.1:3000/apps/${project.name}/`,
        created_at: now,
        started_at: now,
        finished_at: now,
        failure_reason: null,
      },
    ];
    return project;
  },
  updateProject: async (id: string, data: UpdateProjectRequest): Promise<Project> => {
    const idx = demoProjects.findIndex((p) => p.id === id);
    if (idx === -1) throw new Error(`Demo project ${id} not found`);
    const updated: Project = {
      ...demoProjects[idx],
      default_branch: data.default_branch ?? demoProjects[idx].default_branch,
      root_dir: data.root_dir !== undefined ? data.root_dir : demoProjects[idx].root_dir,
      updated_at: new Date().toISOString(),
    };
    demoProjects = demoProjects.map((p, i) => (i === idx ? updated : p));
    return updated;
  },
  inspectRepo: async (data: InspectRepoRequest): Promise<RepoInspection> => ({
    repo_url: data.repo_url,
    branch: data.branch || 'main',
    root_has_dockerfile: false,
    root_lockfiles: [],
    root_deployable: false,
    needs_root_dir_selection: true,
    suggested_root_dir: 'apps/api',
    directories: [
      {
        path: 'apps/api',
        runtime: 'Node.js (pnpm)',
        has_dockerfile: false,
        lockfiles: ['pnpm-lock.yaml'],
        manifests: ['package.json'],
        deployable: true,
      },
      {
        path: 'services/worker',
        runtime: 'Python (FastAPI)',
        has_dockerfile: false,
        lockfiles: [],
        manifests: ['requirements.txt'],
        deployable: true,
      },
      {
        path: 'services/gateway',
        runtime: 'Dockerfile',
        has_dockerfile: true,
        lockfiles: [],
        manifests: ['Dockerfile'],
        deployable: true,
      },
    ],
  }),
  listProjectDeployments: async (projectId: string): Promise<Deployment[]> => [
    ...(demoDeployments[projectId] ?? []),
  ],
  rollbackDeployment: async (id: string): Promise<Deployment> => {
    for (const [projectId, list] of Object.entries(demoDeployments)) {
      const idx = list.findIndex((d) => d.id === id);
      if (idx !== -1) {
        const updated: Deployment = {
          ...list[idx],
          status: 'RolledBack',
          failure_reason: list[idx].failure_reason ?? 'Manual rollback executed in demo mode.',
          finished_at: new Date().toISOString(),
        };
        demoDeployments[projectId] = list.map((d, i) => (i === idx ? updated : d));
        return updated;
      }
    }
    throw new Error(`Demo deployment ${id} not found`);
  },
  listProjectBuilds: async (projectId: string): Promise<Build[]> => [
    ...(demoBuilds[projectId] ?? []),
  ],
  triggerProjectBuild: async (
    projectId: string,
    data: TriggerBuildRequest = {},
  ): Promise<Build> => {
    const project = demoProjects.find((p) => p.id === projectId);
    const now = new Date().toISOString();
    const id = `demo-build-${Date.now()}`;
    const sha =
      data.commit_sha?.trim() ||
      Math.random().toString(16).slice(2, 10) + Math.random().toString(16).slice(2, 10);
    const branch = data.branch?.trim() || project?.default_branch || 'main';
    const build: Build = {
      id,
      project_id: projectId,
      commit_sha: sha,
      branch,
      status: 'Succeeded',
      image_digest: `sha256:${sha}f0e9d8c7b6a5f4e3d2c1b0a9f8e7d6c5b4a3f2e1d0c9b8a7`,
      created_at: now,
      started_at: now,
      finished_at: now,
      failure_reason: null,
    };
    demoBuilds[projectId] = [build, ...(demoBuilds[projectId] ?? [])];
    demoBuildLogs[id] = {
      build_id: id,
      truncated: false,
      updated_at: now,
      content: [
        `[shipyard] Manual build triggered for ${project?.name ?? projectId} (${branch} @ ${sha.slice(0, 8)})`,
        `[shipyard] Cloning ${project?.repo_url ?? 'repository'}`,
        `[codebuild] Building immutable OCI container image...`,
        `[codebuild] Pushed digest ${build.image_digest?.slice(0, 32)}...`,
        `[ecs]      Registered Fargate Spot task definition and verified GET /health -> 200 OK`,
        `[shipyard] Build & deploy succeeded.`,
      ].join('\n'),
    };
    return build;
  },
  getBuildLogs: async (id: string): Promise<BuildLog> =>
    demoBuildLogs[id] ?? {
      build_id: id,
      content: '[shipyard] Demo build log completed cleanly.',
      truncated: false,
      updated_at: new Date().toISOString(),
    },
  getProjectRuntimeLogs: async (
    projectId: string,
    environment = 'production',
  ): Promise<ProjectRuntimeLogsResponse> => {
    const project = demoProjects.find((p) => p.id === projectId);
    const name = project?.name ?? 'service';
    const now = Date.now();
    const stream = `shipyard-${name}/app/9f8e7d6c5b4a`;
    return {
      project_id: projectId,
      environment,
      log_group: '/ecs/shipyard-apps',
      stream_prefix: `shipyard-${name}`,
      configured: true,
      next_token: null,
      events: [
        {
          timestamp: now - 180_000,
          message: `[boot] Starting ${name} container on 0.0.0.0:3000 (env=${environment})`,
          log_stream_name: stream,
          event_id: 'demo-ev-1',
        },
        {
          timestamp: now - 175_000,
          message: `[db] Connected to PostgreSQL pool (max_connections=10, latency=4ms)`,
          log_stream_name: stream,
          event_id: 'demo-ev-2',
        },
        {
          timestamp: now - 120_000,
          message: `GET /health 200 OK 1.1ms`,
          log_stream_name: stream,
          event_id: 'demo-ev-3',
        },
        {
          timestamp: now - 65_000,
          message: `POST /api/v1/orders 201 Created 38.4ms req_id=ord_8f92a`,
          log_stream_name: stream,
          event_id: 'demo-ev-4',
        },
        {
          timestamp: now - 32_000,
          message: `WARN upstream rate-limit header approaching threshold (remaining=12)`,
          log_stream_name: stream,
          event_id: 'demo-ev-5',
        },
        {
          timestamp: now - 14_000,
          message: `GET /api/v1/orders/ord_8f92a 200 OK 12.7ms`,
          log_stream_name: stream,
          event_id: 'demo-ev-6',
        },
        {
          timestamp: now - 4_000,
          message: `GET /health 200 OK 0.9ms`,
          log_stream_name: stream,
          event_id: 'demo-ev-7',
        },
      ],
    };
  },
  listEnvVars: async (
    projectId: string,
    environment = 'production',
  ): Promise<ProjectEnvVarsResponse> => {
    const vars = demoEnvVars[projectId]?.[environment] ?? {};
    return {
      project_id: projectId,
      environment,
      variables: Object.entries(vars).map(([key, value]) => ({
        key,
        value: value ? '********' : '',
        updated_at: new Date().toISOString(),
      })),
    };
  },
  upsertEnvVars: async (
    projectId: string,
    data: UpsertEnvVarsRequest,
  ): Promise<ProjectEnvVarsResponse> => {
    const env = data.environment || 'production';
    demoEnvVars[projectId] = demoEnvVars[projectId] ?? {};
    demoEnvVars[projectId][env] = {
      ...(demoEnvVars[projectId][env] ?? {}),
      ...data.variables,
    };
    return demoApi.listEnvVars(projectId, env);
  },
  deleteEnvVar: async (projectId: string, key: string, environment = 'production') => {
    if (demoEnvVars[projectId]?.[environment]) {
      delete demoEnvVars[projectId][environment][key];
    }
  },
};
