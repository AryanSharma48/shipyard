import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { NewProjectPage } from '@/pages/new-project-page';
import { api, type Build, type Deployment, type Project, type RepoInspection } from '@/services/api';

vi.mock('@tanstack/react-router', () => ({
  Link: ({
    to,
    params,
    children,
    className,
  }: {
    to: string;
    params?: Record<string, string>;
    children: ReactNode;
    className?: string;
  }) => {
    const href = params
      ? Object.entries(params).reduce((acc, [k, v]) => acc.replace(`$${k}`, v), to)
      : to;
    return (
      <a href={href} className={className}>
        {children}
      </a>
    );
  },
}));

const MOCK_INSPECTION: RepoInspection = {
  repo_url: 'https://github.com/acme/monorepo',
  branch: 'main',
  root_has_dockerfile: false,
  root_lockfiles: [],
  root_deployable: false,
  needs_root_dir_selection: true,
  suggested_root_dir: 'apps/api',
  directories: [
    {
      path: 'apps/api',
      runtime: 'rust',
      has_dockerfile: true,
      lockfiles: ['Cargo.lock'],
      manifests: ['Dockerfile', 'Cargo.toml'],
      deployable: true,
    },
    {
      path: 'apps/web',
      runtime: 'node',
      has_dockerfile: false,
      lockfiles: ['package-lock.json'],
      manifests: ['package.json'],
      deployable: true,
    },
  ],
};

const MOCK_PROJECT: Project = {
  id: 'proj-42',
  name: 'monorepo',
  repo_url: 'https://github.com/acme/monorepo',
  default_branch: 'main',
  root_dir: 'apps/api',
  owner_username: 'acme',
  created_at: '2026-01-01T00:00:00Z',
  updated_at: '2026-01-01T00:00:00Z',
};

const MOCK_BUILD_BUILDING: Build = {
  id: 'build-1',
  project_id: 'proj-42',
  commit_sha: 'abcdef1234567',
  branch: 'main',
  status: 'building',
  image_digest: null,
  created_at: '2026-01-01T00:00:00Z',
  started_at: '2026-01-01T00:00:01Z',
  finished_at: null,
  failure_reason: null,
};

const MOCK_BUILD_SUCCEEDED: Build = {
  ...MOCK_BUILD_BUILDING,
  status: 'succeeded',
  image_digest: 'sha256:deadbeef',
  finished_at: '2026-01-01T00:01:00Z',
};

const MOCK_DEPLOY_HEALTHY: Deployment = {
  id: 'dep-1',
  project_id: 'proj-42',
  build_id: 'build-1',
  environment: 'production',
  target_type: 'ecs',
  commit_sha: 'abcdef1234567',
  status: 'healthy',
  target_url: 'https://monorepo.shipyard.app/',
  created_at: '2026-01-01T00:01:01Z',
  started_at: '2026-01-01T00:01:02Z',
  finished_at: '2026-01-01T00:01:30Z',
  failure_reason: null,
};

function renderNewProjectPage() {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return {
    queryClient,
    ...render(
      <QueryClientProvider client={queryClient}>
        <NewProjectPage />
      </QueryClientProvider>,
    ),
  };
}

describe('NewProjectPage onboarding flow', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    window.history.replaceState({}, '', '/projects/new');
  });

  it('auto-inspects when a GitHub repo is selected and has no manual Inspect button', async () => {
    const user = userEvent.setup();

    vi.spyOn(api, 'getGithubInstallation').mockResolvedValue({
      configured: true,
      installed: true,
      installation_id: 99,
      repositories: [
        {
          full_name: 'acme/monorepo',
          html_url: 'https://github.com/acme/monorepo',
          default_branch: 'main',
          private: false,
        },
      ],
    });
    const inspectSpy = vi.spyOn(api, 'inspectRepo').mockResolvedValue(MOCK_INSPECTION);

    renderNewProjectPage();

    // No manual Inspect button exists
    expect(screen.queryByRole('button', { name: /^inspect$/i })).not.toBeInTheDocument();

    const repoButton = await screen.findByRole('button', { name: /acme\/monorepo/i });
    await user.click(repoButton);

    await waitFor(() => {
      expect(inspectSpy).toHaveBeenCalledWith({
        repo_url: 'https://github.com/acme/monorepo',
        branch: 'main',
      });
    });

    expect(await screen.findByText('Detected Directories')).toBeInTheDocument();
    expect(screen.getByText('/apps/api')).toBeInTheDocument();
    expect(screen.getByText('/apps/web')).toBeInTheDocument();
  });

  it('saves env vars before triggering build, shows Building with See Logs, and transitions to Live', async () => {
    const user = userEvent.setup();
    const callOrder: string[] = [];

    vi.spyOn(api, 'getGithubInstallation').mockResolvedValue({
      configured: true,
      installed: true,
      installation_id: 99,
      repositories: [
        {
          full_name: 'acme/monorepo',
          html_url: 'https://github.com/acme/monorepo',
          default_branch: 'main',
          private: false,
        },
      ],
    });
    vi.spyOn(api, 'inspectRepo').mockResolvedValue(MOCK_INSPECTION);
    vi.spyOn(api, 'createProject').mockImplementation(async () => {
      callOrder.push('createProject');
      return MOCK_PROJECT;
    });
    const upsertSpy = vi.spyOn(api, 'upsertEnvVars').mockImplementation(async () => {
      callOrder.push('upsertEnvVars');
      return { project_id: MOCK_PROJECT.id, environment: 'production', variables: [] };
    });
    vi.spyOn(api, 'triggerProjectBuild').mockImplementation(async () => {
      callOrder.push('triggerProjectBuild');
      return MOCK_BUILD_BUILDING;
    });

    const getBuildSpy = vi.spyOn(api, 'getBuild').mockResolvedValue(MOCK_BUILD_BUILDING);
    vi.spyOn(api, 'listProjectDeployments').mockResolvedValue([MOCK_DEPLOY_HEALTHY]);

    const { queryClient } = renderNewProjectPage();

    await user.click(await screen.findByRole('button', { name: /acme\/monorepo/i }));
    await screen.findByText('/apps/api');

    // Add environment variables via paste
    await user.click(screen.getByRole('button', { name: /add variable/i }));
    fireEvent.paste(screen.getByLabelText('Variable key'), {
      clipboardData: {
        getData: () => 'DATABASE_URL=postgres://db/app\nAPI_SECRET=shh',
      },
    });

    await user.click(screen.getByRole('button', { name: /start deployment/i }));

    await waitFor(() => {
      expect(callOrder).toEqual(['createProject', 'upsertEnvVars', 'triggerProjectBuild']);
    });
    expect(upsertSpy).toHaveBeenCalledWith('proj-42', {
      environment: 'production',
      variables: {
        DATABASE_URL: 'postgres://db/app',
        API_SECRET: 'shh',
      },
    });

    // Building stage is active and shows See Logs pointing to the project's builds page
    expect(await screen.findByText('Building your application...')).toBeInTheDocument();
    const seeLogsLink = screen.getByRole('link', { name: /see logs/i });
    expect(seeLogsLink).toHaveAttribute('href', '/projects/proj-42/builds');

    // Transition build to succeeded -> deployments query returns healthy -> Live!
    getBuildSpy.mockResolvedValue(MOCK_BUILD_SUCCEEDED);
    await queryClient.invalidateQueries({ queryKey: ['shipyard', 'builds', 'build-1'] });

    expect(await screen.findByText('Your app is live!')).toBeInTheDocument();
    expect(screen.getByRole('link', { name: /continue to dashboard/i })).toHaveAttribute(
      'href',
      '/projects/proj-42',
    );
    expect(screen.getByRole('link', { name: /open app/i })).toHaveAttribute(
      'href',
      api.appUrl('monorepo'),
    );
  });

  it('auto-inspects a typed GitHub URL and shows failure state with See Logs if the build fails', async () => {
    const user = userEvent.setup();

    vi.spyOn(api, 'getGithubInstallation').mockResolvedValue({
      configured: true,
      installed: false,
      installation_id: null,
      repositories: [],
    });
    const inspectSpy = vi.spyOn(api, 'inspectRepo').mockResolvedValue(MOCK_INSPECTION);
    vi.spyOn(api, 'createProject').mockResolvedValue(MOCK_PROJECT);
    vi.spyOn(api, 'triggerProjectBuild').mockResolvedValue({
      ...MOCK_BUILD_BUILDING,
      status: 'failed',
      failure_reason: 'Dockerfile syntax error on line 4',
    });
    vi.spyOn(api, 'getBuild').mockResolvedValue({
      ...MOCK_BUILD_BUILDING,
      status: 'failed',
      failure_reason: 'Dockerfile syntax error on line 4',
    });

    renderNewProjectPage();

    const repoInput = screen.getByLabelText(/github repository url/i);
    await user.type(repoInput, 'https://github.com/acme/monorepo');

    await waitFor(() => {
      expect(inspectSpy).toHaveBeenCalledWith({
        repo_url: 'https://github.com/acme/monorepo',
        branch: 'main',
      });
    });

    expect(await screen.findByText('Detected Directories')).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: /start deployment/i }));

    expect(await screen.findByRole('heading', { name: 'Build failed' })).toBeInTheDocument();
    expect(screen.getByText('Dockerfile syntax error on line 4')).toBeInTheDocument();
    expect(screen.getByRole('link', { name: /see logs/i })).toHaveAttribute(
      'href',
      '/projects/proj-42/builds',
    );
    expect(screen.getByRole('link', { name: /go to dashboard/i })).toHaveAttribute(
      'href',
      '/projects/proj-42',
    );
  });

  it('disables Start Deployment when the selected root directory is not deployable', async () => {
    const user = userEvent.setup();

    vi.spyOn(api, 'getGithubInstallation').mockResolvedValue({
      configured: true,
      installed: false,
      installation_id: null,
      repositories: [],
    });
    vi.spyOn(api, 'inspectRepo').mockResolvedValue({
      repo_url: 'https://github.com/acme/fullstack',
      branch: 'main',
      root_has_dockerfile: false,
      root_lockfiles: [],
      root_deployable: false,
      needs_root_dir_selection: true,
      suggested_root_dir: null,
      directories: [
        {
          path: 'frontend',
          runtime: 'node',
          has_dockerfile: false,
          lockfiles: ['package-lock.json'],
          manifests: ['package.json'],
          deployable: true,
        },
        {
          path: 'backend',
          runtime: 'python',
          has_dockerfile: false,
          lockfiles: [],
          manifests: ['requirements.txt'],
          deployable: true,
        },
      ],
    });

    renderNewProjectPage();

    await user.type(
      screen.getByLabelText(/github repository url/i),
      'https://github.com/acme/fullstack',
    );
    await screen.findByText('Detected Directories');

    const submitButton = screen.getByRole('button', { name: /start deployment/i });
    expect(submitButton).toBeDisabled();
    expect(screen.getByRole('alert')).toHaveTextContent(/not directly deployable/i);

    await user.click(screen.getByRole('button', { name: /\/frontend/i }));
    expect(submitButton).toBeEnabled();
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();

    const rootDirInput = screen.getByLabelText(/root directory/i);
    await user.clear(rootDirInput);
    await user.type(rootDirInput, 'docs');
    expect(submitButton).toBeDisabled();
  });

  it('sends the eval gate checkbox state when creating a project', async () => {
    const user = userEvent.setup();
    window.history.replaceState({}, '', '/projects/new?evals=1');

    vi.spyOn(api, 'getGithubInstallation').mockResolvedValue({
      configured: true,
      installed: true,
      installation_id: 99,
      repositories: [
        {
          full_name: 'acme/monorepo',
          html_url: 'https://github.com/acme/monorepo',
          default_branch: 'main',
          private: false,
        },
      ],
    });
    vi.spyOn(api, 'inspectRepo').mockResolvedValue(MOCK_INSPECTION);
    const createSpy = vi.spyOn(api, 'createProject').mockResolvedValue(MOCK_PROJECT);
    vi.spyOn(api, 'triggerProjectBuild').mockResolvedValue(MOCK_BUILD_BUILDING);
    vi.spyOn(api, 'getBuild').mockResolvedValue(MOCK_BUILD_BUILDING);
    vi.spyOn(api, 'listProjectDeployments').mockResolvedValue([MOCK_DEPLOY_HEALTHY]);

    renderNewProjectPage();

    await user.click(await screen.findByRole('button', { name: /acme\/monorepo/i }));
    await screen.findByText('/apps/api');

    const checkbox = screen.getByRole('checkbox', {
      name: /Verify releases with shipyard\.eval\.json before flipping traffic/i,
    });
    expect(checkbox).toBeChecked();
    await user.click(checkbox);
    expect(checkbox).not.toBeChecked();

    await user.click(screen.getByRole('button', { name: /start deployment/i }));

    await waitFor(() => {
      expect(createSpy).toHaveBeenCalledWith(
        expect.objectContaining({ eval_gate_enabled: false }),
      );
    });
  });
});
