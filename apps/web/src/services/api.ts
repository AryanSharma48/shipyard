import { API_BASE_URL, apiClient } from '@/lib/axios';
import type { GithubUser } from '@/lib/store/auth.store';

const GITHUB_APP_SLUG = (import.meta.env.VITE_GITHUB_APP_SLUG ?? '').trim();
export const GITHUB_APP_INSTALL_URL = GITHUB_APP_SLUG
  ? `https://github.com/apps/${encodeURIComponent(GITHUB_APP_SLUG)}/installations/new`
  : null;

export interface HealthResponse {
  status: string;
}

export interface GitHubInstallationRepo {
  full_name: string;
  html_url: string;
  default_branch: string;
  private: boolean;
}

export interface GitHubInstallationStatus {
  configured: boolean;
  installed: boolean;
  installation_id: number | null;
  repositories: GitHubInstallationRepo[];
}

export type ProjectMode = 'static' | 'backend' | 'fullstack';
export type BuildTarget = 'backend' | 'frontend';

export interface Project {
  id: string;
  name: string;
  repo_url: string;
  default_branch: string;
  root_dir: string | null;
  project_mode?: ProjectMode;
  frontend_repo_url?: string | null;
  frontend_root_dir?: string | null;
  frontend_build_output?: string | null;
  backend_root_dir?: string | null;
  strip_api_prefix?: boolean;
  edge_cache_enabled?: boolean;
  eval_gate_enabled?: boolean;
  subdomain?: string | null;
  owner_username: string | null;
  github_installation_id?: number | null;
  created_at: string;
  updated_at: string;
}

export interface CreateProjectRequest {
  name: string;
  repo_url: string;
  default_branch?: string;
  root_dir?: string | null;
  project_mode?: ProjectMode;
  frontend_repo_url?: string | null;
  frontend_root_dir?: string | null;
  frontend_build_output?: string | null;
  backend_root_dir?: string | null;
  strip_api_prefix?: boolean;
  edge_cache_enabled?: boolean;
  eval_gate_enabled?: boolean;
  subdomain?: string | null;
}

export interface UpdateProjectRequest {
  name?: string;
  default_branch?: string;
  root_dir?: string | null;
  project_mode?: ProjectMode;
  frontend_repo_url?: string | null;
  frontend_root_dir?: string | null;
  frontend_build_output?: string | null;
  backend_root_dir?: string | null;
  strip_api_prefix?: boolean;
  edge_cache_enabled?: boolean;
  eval_gate_enabled?: boolean;
  subdomain?: string | null;
}

export interface InspectRepoRequest {
  repo_url: string;
  branch?: string;
}

export interface DetectedDirectory {
  path: string;
  runtime: string | null;
  has_dockerfile: boolean;
  lockfiles: string[];
  manifests: string[];
  deployable: boolean;
  is_static?: boolean | null;
  build_output_dir?: string | null;
  runtime_ambiguous?: boolean;
}

export interface RepoInspection {
  repo_url: string;
  branch: string;
  root_has_dockerfile: boolean;
  root_lockfiles: string[];
  root_deployable: boolean;
  root_runtime?: string | null;
  root_is_static?: boolean | null;
  root_build_output_dir?: string | null;
  root_runtime_ambiguous?: boolean;
  needs_root_dir_selection: boolean;
  suggested_root_dir: string | null;
  directories: DetectedDirectory[];
  has_eval_config?: boolean;
  eval_config_path?: string | null;
}

export type EvalStatus = 'passed' | 'failed' | 'error';

export interface EvalCaseSummary {
  name: string;
  passed: boolean;
  status_code: number | null;
  latency_ms: number;
  reasons: string[];
  score?: number | null;
  judge_reason?: string | null;
}

export interface EvalSummary {
  total: number;
  passed: number;
  failed: number;
  pass_rate?: number;
  min_pass_rate: number;
  avg_score?: number | null;
  judge_model?: string | null;
  cases: EvalCaseSummary[];
}

export interface EvalErrorSummary {
  error?: string;
}

export type EvalSummaryPayload = EvalSummary | EvalErrorSummary;

export function isEvalSummary(value: unknown): value is EvalSummary {
  return Boolean(value && typeof value === 'object' && 'cases' in value);
}

export interface Deployment {
  id: string;
  project_id: string;
  build_id: string | null;
  environment: string;
  target_type: string;
  commit_sha: string;
  status: string;
  target_url: string | null;
  frontend_deploy_prefix?: string | null;
  created_at: string;
  started_at: string | null;
  finished_at: string | null;
  failure_reason: string | null;
  eval_status?: EvalStatus | null;
  eval_pass_rate?: number | null;
  eval_summary?: EvalSummaryPayload | null;
}

export interface Build {
  id: string;
  project_id: string;
  commit_sha: string;
  branch: string;
  status: string;
  build_target?: BuildTarget;
  image_digest: string | null;
  artifact_prefix?: string | null;
  created_at: string;
  started_at: string | null;
  finished_at: string | null;
  failure_reason: string | null;
}

export interface BuildLog {
  build_id: string;
  content: string;
  truncated: boolean;
  updated_at: string;
  is_live?: boolean;
  next_offset?: number;
}

export interface TriggerBuildRequest {
  branch?: string;
  commit_sha?: string;
  target?: BuildTarget;
  delivery_id?: string;
}

function normalizeRepoKey(url?: string | null): string {
  return (url ?? '')
    .trim()
    .replace(/^https?:\/\/github\.com\//i, '')
    .replace(/^git@github\.com:/i, '')
    .replace(/\.git$/i, '')
    .replace(/^\/+|\/+$/g, '')
    .toLowerCase();
}

export function isMonorepoFullstack(
  project?: Pick<Project, 'project_mode' | 'repo_url' | 'frontend_repo_url'> | null,
): boolean {
  if (!project || project.project_mode !== 'fullstack') return false;
  const fe = normalizeRepoKey(project.frontend_repo_url);
  return !fe || fe === normalizeRepoKey(project.repo_url);
}

export function createManualBuildBatchId(): string {
  const rand =
    typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
      ? crypto.randomUUID()
      : `${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
  return `manual-${rand}`;
}

export interface RuntimeLogEvent {
  timestamp: number;
  message: string;
  log_stream_name: string | null;
  event_id: string | null;
}

export interface ProjectRuntimeLogsResponse {
  project_id: string;
  environment: string;
  log_group: string;
  stream_prefix: string;
  configured: boolean;
  events: RuntimeLogEvent[];
  next_token: string | null;
}

export interface MaskedEnvVar {
  key: string;
  value: string;
  updated_at: string;
}

export interface ProjectEnvVarsResponse {
  project_id: string;
  environment: string;
  target?: BuildTarget;
  variables: MaskedEnvVar[];
}

export interface UpsertEnvVarsRequest {
  environment?: string;
  target?: BuildTarget;
  variables: Record<string, string>;
}

export type AccessRequestStatus = 'pending' | 'approved' | 'rejected';

export interface AdminUserProject {
  id: string;
  name: string;
  repo_url: string;
  latest_deployment_status: string | null;
  requests_24h?: number;
}

export interface AccessRequest {
  github_id: number;
  username: string;
  avatar_url: string | null;
  email: string | null;
  note: string | null;
  status: AccessRequestStatus;
  created_at: string;
  reviewed_at: string | null;
  projects?: AdminUserProject[];
  telemetry?: UsageResponse;
}

const PUBLIC_BASE_URL = (
  import.meta.env.VITE_SHIPYARD_PUBLIC_BASE_URL ?? API_BASE_URL
).replace(/\/$/, '');

const APP_DOMAIN = (import.meta.env.VITE_SHIPYARD_APP_DOMAIN ?? '')
  .trim()
  .replace(/^https?:\/\//i, '')
  .replace(/^\.+/, '')
  .replace(/\/+$/, '')
  .toLowerCase();

export type AppUrlTarget = string | { name: string; subdomain?: string | null };

function resolveProjectSlug(projectRef: AppUrlTarget): string {
  const raw =
    typeof projectRef === 'string'
      ? projectRef
      : projectRef.subdomain?.trim() || projectRef.name;
  return (
    raw
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, '-')
      .replace(/^-|-$/g, '') || encodeURIComponent(raw)
  );
}

export function formatAppUrl(projectRef: AppUrlTarget, appDomain = APP_DOMAIN): string {
  const slug = resolveProjectSlug(projectRef);
  const domain = appDomain
    .trim()
    .replace(/^https?:\/\//i, '')
    .replace(/^\.+/, '')
    .replace(/\/+$/, '')
    .toLowerCase();
  if (domain) {
    return `https://${slug}.${domain}/`;
  }
  return `${PUBLIC_BASE_URL}/apps/${slug}/`;
}

export function formatBackendProxyUrl(
  projectRef: AppUrlTarget,
  publicBaseUrl = PUBLIC_BASE_URL,
): string {
  const slug = resolveProjectSlug(projectRef);
  return `${publicBaseUrl.replace(/\/$/, '')}/apps/${slug}/`;
}

export function formatEdgeApiUrl(projectRef: AppUrlTarget, appDomain = APP_DOMAIN): string {
  return `${formatAppUrl(projectRef, appDomain).replace(/\/$/, '')}/api/`;
}

export interface EdgeTelemetryRollup {
  project_id: string;
  bucket_hour: string;
  request_count: number;
  cache_hit_count: number;
  status_2xx: number;
  status_4xx: number;
  status_5xx: number;
  latency_sum_ms: number;
  latency_max_ms: number;
}

export interface ProjectTelemetrySummary {
  request_count: number;
  cache_hit_count: number;
  cache_hit_rate: number;
  status_2xx: number;
  status_4xx: number;
  status_5xx: number;
  error_rate: number;
  avg_latency_ms: number;
  max_latency_ms: number;
}

export interface ProjectTelemetryResponse {
  project_id: string;
  window_hours: number;
  summary: ProjectTelemetrySummary;
  buckets: EdgeTelemetryRollup[];
}

export interface UsageResponse {
  period_start: string;
  fargate_seconds_used: number;
  monthly_fargate_seconds_limit: number | null;
  remaining_seconds: number | null;
  usage_percent: number | null;
  wake_count: number;
  active_tasks: number;
  is_admin: boolean;
  edge_24h: ProjectTelemetrySummary;
}

export const api = {
  oauthGithubUrl: () => `${API_BASE_URL}/oauth/github`,
  exchangeOAuthCode: async (code: string) =>
    (await apiClient.post<{ token: string; user: GithubUser }>('/auth/exchange', { code })).data,
  health: async () => (await apiClient.get<HealthResponse>('/health')).data,
  me: async () => (await apiClient.get<GithubUser>('/auth/me')).data,
  logout: async () => {
    await apiClient.post('/auth/logout');
  },
  submitAccessRequest: async (request_token: string, note?: string) =>
    (
      await apiClient.post<AccessRequest>('/access-requests', {
        request_token,
        ...(note?.trim() ? { note: note.trim() } : {}),
      })
    ).data,
  listAccessRequests: async () =>
    (await apiClient.get<AccessRequest[]>('/admin/access-requests')).data,
  approveAccessRequest: async (githubId: number) =>
    (await apiClient.post<AccessRequest>(`/admin/access-requests/${encodeURIComponent(String(githubId))}/approve`, {})).data,
  rejectAccessRequest: async (githubId: number) =>
    (await apiClient.post<AccessRequest>(`/admin/access-requests/${encodeURIComponent(String(githubId))}/reject`, {})).data,

  // Projects
  getGithubInstallation: async () =>
    (await apiClient.get<GitHubInstallationStatus>('/github/installation')).data,
  listProjects: async () => (await apiClient.get<Project[]>('/projects')).data,
  getProject: async (id: string) =>
    (await apiClient.get<Project>(`/projects/${encodeURIComponent(id)}`)).data,
  createProject: async (data: CreateProjectRequest) =>
    (await apiClient.post<Project>('/projects', data)).data,
  updateProject: async (id: string, data: UpdateProjectRequest) =>
    (await apiClient.patch<Project>(`/projects/${encodeURIComponent(id)}`, data)).data,
  deleteProject: async (id: string) => {
    await apiClient.delete(`/projects/${encodeURIComponent(id)}`);
  },
  inspectRepo: async (data: InspectRepoRequest) =>
    (await apiClient.post<RepoInspection>('/projects/inspect', data)).data,

  // Deployments
  listProjectDeployments: async (projectId: string) =>
    (await apiClient.get<Deployment[]>(`/projects/${encodeURIComponent(projectId)}/deployments`)).data,
  getDeployment: async (id: string) =>
    (await apiClient.get<Deployment>(`/deployments/${encodeURIComponent(id)}`)).data,
  rollbackDeployment: async (id: string) =>
    (await apiClient.post<Deployment>(`/deployments/${encodeURIComponent(id)}/rollback`, {})).data,

  // Builds & Build Logs
  listProjectBuilds: async (projectId: string) =>
    (await apiClient.get<Build[]>(`/projects/${encodeURIComponent(projectId)}/builds`)).data,
  triggerProjectBuild: async (projectId: string, data: TriggerBuildRequest = {}) =>
    (await apiClient.post<Build>(`/projects/${encodeURIComponent(projectId)}/builds`, data)).data,
  getBuild: async (id: string) =>
    (await apiClient.get<Build>(`/builds/${encodeURIComponent(id)}`)).data,
  getBuildLogs: async (id: string, offset?: number) =>
    (
      await apiClient.get<BuildLog>(`/builds/${encodeURIComponent(id)}/logs`, {
        params: offset && offset > 0 ? { offset } : undefined,
      })
    ).data,

  // Runtime Logs (CloudWatch)
  getProjectRuntimeLogs: async (
    projectId: string,
    params: { environment?: string; limit?: number; filter?: string } = {},
  ) =>
    (
      await apiClient.get<ProjectRuntimeLogsResponse>(`/projects/${encodeURIComponent(projectId)}/logs`, {
        params,
      })
    ).data,

  // Environment Variables
  listEnvVars: async (projectId: string, environment = 'production', target?: BuildTarget) =>
    (
      await apiClient.get<ProjectEnvVarsResponse>(`/projects/${encodeURIComponent(projectId)}/env`, {
        params: target ? { environment, target } : { environment },
      })
    ).data,
  upsertEnvVars: async (projectId: string, data: UpsertEnvVarsRequest) =>
    (await apiClient.put<ProjectEnvVarsResponse>(`/projects/${encodeURIComponent(projectId)}/env`, data)).data,
  deleteEnvVar: async (
    projectId: string,
    key: string,
    environment = 'production',
    target?: BuildTarget,
  ) => {
    await apiClient.delete(`/projects/${encodeURIComponent(projectId)}/env/${encodeURIComponent(key)}`, {
      params: target ? { environment, target } : { environment },
    });
  },

  // Telemetry & Compute Usage
  getProjectTelemetry: async (projectId: string, hours = 24) =>
    (
      await apiClient.get<ProjectTelemetryResponse>(
        `/projects/${encodeURIComponent(projectId)}/telemetry`,
        { params: { hours } },
      )
    ).data,
  getUsage: async () => (await apiClient.get<UsageResponse>('/usage')).data,

  appUrl: (projectRef: AppUrlTarget) => formatAppUrl(projectRef),
  backendProxyUrl: (projectRef: AppUrlTarget) => formatBackendProxyUrl(projectRef),
  edgeApiUrl: (projectRef: AppUrlTarget) => formatEdgeApiUrl(projectRef),
};
