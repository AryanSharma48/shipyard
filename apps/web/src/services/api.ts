import { API_BASE_URL, apiClient } from '@/lib/axios';
import type { GithubUser } from '@/lib/store/auth.store';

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

export const api = {
  oauthGithubUrl: () => `${API_BASE_URL}/oauth/github`,
  health: async () => (await apiClient.get<HealthResponse>('/health')).data,
  me: async () => (await apiClient.get<GithubUser>('/auth/me')).data,
  logout: async () => {
    await apiClient.post('/auth/logout');
  },

  // Projects
  listProjects: async () => (await apiClient.get<Project[]>('/projects')).data,
  getProject: async (id: string) => (await apiClient.get<Project>(`/projects/${id}`)).data,
  createProject: async (data: CreateProjectRequest) =>
    (await apiClient.post<Project>('/projects', data)).data,
  updateProject: async (id: string, data: UpdateProjectRequest) =>
    (await apiClient.patch<Project>(`/projects/${id}`, data)).data,
  inspectRepo: async (data: InspectRepoRequest) =>
    (await apiClient.post<RepoInspection>('/projects/inspect', data)).data,

  // Deployments
  listProjectDeployments: async (projectId: string) =>
    (await apiClient.get<Deployment[]>(`/projects/${projectId}/deployments`)).data,
  getDeployment: async (id: string) =>
    (await apiClient.get<Deployment>(`/deployments/${id}`)).data,
  rollbackDeployment: async (id: string) =>
    (await apiClient.post<Deployment>(`/deployments/${id}/rollback`, {})).data,

  // Builds & Build Logs
  listProjectBuilds: async (projectId: string) =>
    (await apiClient.get<Build[]>(`/projects/${projectId}/builds`)).data,
  getBuild: async (id: string) => (await apiClient.get<Build>(`/builds/${id}`)).data,
  getBuildLogs: async (id: string) => (await apiClient.get<BuildLog>(`/builds/${id}/logs`)).data,

  // Environment Variables
  listEnvVars: async (projectId: string, environment = 'production') =>
    (
      await apiClient.get<ProjectEnvVarsResponse>(`/projects/${projectId}/env`, {
        params: { environment },
      })
    ).data,
  upsertEnvVars: async (projectId: string, data: UpsertEnvVarsRequest) =>
    (await apiClient.put<ProjectEnvVarsResponse>(`/projects/${projectId}/env`, data)).data,
  deleteEnvVar: async (projectId: string, key: string, environment = 'production') => {
    await apiClient.delete(`/projects/${projectId}/env/${encodeURIComponent(key)}`, {
      params: { environment },
    });
  },

  appUrl: (projectRef: string) => `${PUBLIC_BASE_URL}/apps/${projectRef}/`,
};
