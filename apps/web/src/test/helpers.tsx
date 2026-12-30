import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render } from '@testing-library/react';
import type { ReactNode } from 'react';
import { vi } from 'vitest';
import {
  api,
  type Build,
  type Deployment,
  type Project,
  type RepoInspection,
} from '@/services/api';

export function MockLink({
  to,
  params,
  search,
  children,
  className,
}: {
  to: string;
  params?: Record<string, string>;
  search?: Record<string, unknown>;
  children: ReactNode;
  className?: string;
}) {
  let href = params
    ? Object.entries(params).reduce((acc, [k, v]) => acc.replace(`$${k}`, v), to)
    : to;
  if (search) {
    const qs = new URLSearchParams(
      Object.entries(search)
        .filter(([, v]) => v !== undefined)
        .map(([k, v]) => [k, String(v)]),
    ).toString();
    if (qs) href = `${href}?${qs}`;
  }
  return (
    <a href={href} className={className}>
      {children}
    </a>
  );
}

export function renderWithQueryClient(ui: ReactNode) {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return {
    queryClient,
    ...render(<QueryClientProvider client={queryClient}>{ui}</QueryClientProvider>),
  };
}

export function mockGithubInstallation(
  overrides: Partial<Awaited<ReturnType<typeof api.getGithubInstallation>>> = {},
) {
  return vi.spyOn(api, 'getGithubInstallation').mockResolvedValue({
    configured: false,
    installed: false,
    installation_id: null,
    repositories: [],
    ...overrides,
  });
}

export function makeProject(overrides: Partial<Project> = {}): Project {
  return {
    id: 'proj-1',
    name: 'my-api',
    repo_url: 'https://github.com/acme/my-api',
    default_branch: 'main',
    root_dir: null,
    owner_username: 'acme',
    created_at: '2026-01-01T00:00:00Z',
    updated_at: '2026-01-01T00:00:00Z',
    ...overrides,
  };
}

export function makeBuild(overrides: Partial<Build> = {}): Build {
  return {
    id: 'build-1',
    project_id: 'proj-1',
    commit_sha: 'abcdef1234567',
    branch: 'main',
    status: 'queued',
    image_digest: null,
    artifact_prefix: null,
    created_at: '2026-01-01T00:00:00Z',
    started_at: null,
    finished_at: null,
    failure_reason: null,
    ...overrides,
  };
}

export function makeDeployment(overrides: Partial<Deployment> = {}): Deployment {
  return {
    id: 'dep-1',
    project_id: 'proj-1',
    build_id: 'build-1',
    environment: 'production',
    target_type: 'ecs',
    commit_sha: 'abcdef1234567',
    status: 'healthy',
    target_url: 'https://my-api.shipyard.app/',
    created_at: '2026-01-01T00:01:01Z',
    started_at: '2026-01-01T00:01:02Z',
    finished_at: '2026-01-01T00:01:30Z',
    failure_reason: null,
    ...overrides,
  };
}

export function makeInspection(overrides: Partial<RepoInspection> = {}): RepoInspection {
  return {
    repo_url: 'https://github.com/acme/monorepo',
    branch: 'main',
    root_has_dockerfile: false,
    root_lockfiles: [],
    root_deployable: false,
    needs_root_dir_selection: true,
    suggested_root_dir: null,
    directories: [],
    ...overrides,
  };
}
