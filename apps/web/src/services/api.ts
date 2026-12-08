import { API_BASE_URL, apiClient } from '@/lib/axios';
import { demoApi } from '@/lib/demo-data';
import { useAuthStore, type GithubUser } from '@/lib/store/auth.store';

export interface HealthResponse {
  status: string;
}

export interface Project {
  id: string;
  name: string;
  repo_url: string;
  default_branch: string;
  root_dir: string | null;
  created_at: string;
  updated_at: string;
}

export interface CreateProjectRequest {
  name: string;
  repo_url: string;
  default_branch?: string;
  root_dir?: string | null;
}

export interface UpdateProjectRequest {
  default_branch?: string;
  root_dir?: string | null;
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
}

export interface RepoInspection {
  repo_url: string;
  branch: string;
  root_has_dockerfile: boolean;
  root_lockfiles: string[];
  root_deployable: boolean;
  needs_root_dir_selection: boolean;
  suggested_root_dir: string | null;
  directories: DetectedDirectory[];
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
  created_at: string;
  started_at: string | null;
  finished_at: string | null;
  failure_reason: string | null;
}

export interface Build {
  id: string;
  project_id: string;
  commit_sha: string;
  branch: string;
  status: string;
  image_digest: string | null;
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
}

export interface TriggerBuildRequest {
  branch?: string;
  commit_sha?: string;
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
  variables: MaskedEnvVar[];
}

export interface UpsertEnvVarsRequest {
  environment?: string;
  variables: Record<string, string>;
}

const PUBLIC_BASE_URL = (
  import.meta.env.VITE_SHIPYARD_PUBLIC_BASE_URL ?? API_BASE_URL
).replace(/\/$/, '');

const isDemo = () => useAuthStore.getState().isDemoMode;

export const api = {
  oauthGithubUrl: () => `${API_BASE_URL}/oauth/github`,
  exchangeOAuthCode: async (code: string) =>
    (await apiClient.post<{ token: string; user: GithubUser }>('/auth/exchange', { code })).data,
  health: async () => (isDemo() ? demoApi.health() : (await apiClient.get<HealthResponse>('/health')).data),
  me: async () => (await apiClient.get<GithubUser>('/auth/me')).data,
  logout: async () => {
    if (isDemo()) return;
    await apiClient.post('/auth/logout');
  },

  // Projects
  listProjects: async () =>
    isDemo() ? demoApi.listProjects() : (await apiClient.get<Project[]>('/projects')).data,
  getProject: async (id: string) =>
    isDemo() ? demoApi.getProject(id) : (await apiClient.get<Project>(`/projects/${id}`)).data,
  createProject: async (data: CreateProjectRequest) =>
    isDemo() ? demoApi.createProject(data) : (await apiClient.post<Project>('/projects', data)).data,
  updateProject: async (id: string, data: UpdateProjectRequest) =>
    isDemo()
      ? demoApi.updateProject(id, data)
      : (await apiClient.patch<Project>(`/projects/${id}`, data)).data,
  inspectRepo: async (data: InspectRepoRequest) =>
    isDemo()
      ? demoApi.inspectRepo(data)
      : (await apiClient.post<RepoInspection>('/projects/inspect', data)).data,

  // Deployments
  listProjectDeployments: async (projectId: string) =>
    isDemo()
      ? demoApi.listProjectDeployments(projectId)
      : (await apiClient.get<Deployment[]>(`/projects/${projectId}/deployments`)).data,
  getDeployment: async (id: string) =>
    (await apiClient.get<Deployment>(`/deployments/${id}`)).data,
  rollbackDeployment: async (id: string) =>
    isDemo()
      ? demoApi.rollbackDeployment(id)
      : (await apiClient.post<Deployment>(`/deployments/${id}/rollback`, {})).data,

  // Builds & Build Logs
  listProjectBuilds: async (projectId: string) =>
    isDemo()
      ? demoApi.listProjectBuilds(projectId)
      : (await apiClient.get<Build[]>(`/projects/${projectId}/builds`)).data,
  triggerProjectBuild: async (projectId: string, data: TriggerBuildRequest = {}) =>
    isDemo()
      ? demoApi.triggerProjectBuild(projectId, data)
      : (await apiClient.post<Build>(`/projects/${projectId}/builds`, data)).data,
  getBuild: async (id: string) => (await apiClient.get<Build>(`/builds/${id}`)).data,
  getBuildLogs: async (id: string) =>
    isDemo() ? demoApi.getBuildLogs(id) : (await apiClient.get<BuildLog>(`/builds/${id}/logs`)).data,

  // Runtime Logs (CloudWatch)
  getProjectRuntimeLogs: async (
    projectId: string,
    params: { environment?: string; limit?: number; filter?: string } = {},
  ) =>
    isDemo()
      ? demoApi.getProjectRuntimeLogs(projectId, params.environment ?? 'production')
      : (
          await apiClient.get<ProjectRuntimeLogsResponse>(`/projects/${projectId}/logs`, {
            params,
          })
        ).data,

  // Environment Variables
  listEnvVars: async (projectId: string, environment = 'production') =>
    isDemo()
      ? demoApi.listEnvVars(projectId, environment)
      : (
          await apiClient.get<ProjectEnvVarsResponse>(`/projects/${projectId}/env`, {
            params: { environment },
          })
        ).data,
  upsertEnvVars: async (projectId: string, data: UpsertEnvVarsRequest) =>
    isDemo()
      ? demoApi.upsertEnvVars(projectId, data)
      : (await apiClient.put<ProjectEnvVarsResponse>(`/projects/${projectId}/env`, data)).data,
  deleteEnvVar: async (projectId: string, key: string, environment = 'production') => {
    if (isDemo()) {
      await demoApi.deleteEnvVar(projectId, key, environment);
      return;
    }
    await apiClient.delete(`/projects/${projectId}/env/${encodeURIComponent(key)}`, {
      params: { environment },
    });
  },

  appUrl: (projectRef: string) => `${PUBLIC_BASE_URL}/apps/${projectRef}/`,
};
