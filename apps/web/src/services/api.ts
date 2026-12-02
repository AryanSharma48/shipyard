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
  listProjects: async () => (await apiClient.get<Project[]>('/projects')).data,
  getProject: async (id: string) => (await apiClient.get<Project>(`/projects/${id}`)).data,
  createProject: async (data: CreateProjectRequest) =>
    (await apiClient.post<Project>('/projects', data)).data,
  updateProject: async (id: string, data: UpdateProjectRequest) =>
    (await apiClient.patch<Project>(`/projects/${id}`, data)).data,
  listProjectDeployments: async (projectId: string) =>
    (await apiClient.get<Deployment[]>(`/projects/${projectId}/deployments`)).data,
  appUrl: (projectRef: string) => `${PUBLIC_BASE_URL}/apps/${projectRef}/`,
};
