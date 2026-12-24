import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { NewProjectPage } from '@/pages/new-project-page';
import { ProjectBuildsPage } from '@/pages/project-builds-page';
import { ProjectSettingsPage } from '@/pages/project-settings-page';
import { api, type Build, type Project } from '@/services/api';

const navigateMock = vi.fn();

vi.mock('@tanstack/react-router', () => ({
  useParams: () => ({ projectId: 'proj-fs' }),
  useNavigate: () => navigateMock,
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

const FULLSTACK_PROJECT: Project = {
  id: 'proj-fs',
  name: 'shop-app',
  repo_url: 'https://github.com/acme/shop-api',
  default_branch: 'main',
  root_dir: null,
  project_mode: 'fullstack',
  frontend_repo_url: 'https://github.com/acme/shop-web',
  frontend_root_dir: 'web',
  frontend_build_output: 'dist',
  backend_root_dir: 'api',
  strip_api_prefix: false,
  edge_cache_enabled: true,
  subdomain: 'shop-app',
  owner_username: 'acme',
  created_at: '2026-01-01T00:00:00Z',
  updated_at: '2026-01-01T00:00:00Z',
};

function wrap(node: ReactNode) {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(<QueryClientProvider client={queryClient}>{node}</QueryClientProvider>);
}

describe('Project modes web UI', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    navigateMock.mockReset();
    window.history.replaceState({}, '', '/projects/new');
  });

  it('creates a fullstack project, shows opt-out edge cache warning, and triggers both targets', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'getGithubInstallation').mockResolvedValue({
      configured: true,
      installed: false,
      installation_id: null,
      repositories: [],
    });
    vi.spyOn(api, 'inspectRepo').mockResolvedValue({
      repo_url: 'https://github.com/acme/shop-api',
      branch: 'main',
      root_has_dockerfile: true,
      root_lockfiles: [],
      root_deployable: true,
      needs_root_dir_selection: false,
      suggested_root_dir: null,
      directories: [],
    });
    const createSpy = vi.spyOn(api, 'createProject').mockResolvedValue(FULLSTACK_PROJECT);
    const buildSpy = vi.spyOn(api, 'triggerProjectBuild').mockImplementation(async (_id, data) => ({
      id: data?.target === 'frontend' ? 'b-fe' : 'b-be',
      project_id: 'proj-fs',
      commit_sha: 'abcdef1234567',
      branch: 'main',
      status: 'queued',
      build_target: data?.target ?? 'backend',
      image_digest: null,
      artifact_prefix: null,
      created_at: '2026-01-01T00:00:00Z',
      started_at: null,
      finished_at: null,
      failure_reason: null,
    }));
    vi.spyOn(api, 'getBuild').mockResolvedValue({
      id: 'b-be',
      project_id: 'proj-fs',
      commit_sha: 'abcdef1234567',
      branch: 'main',
      status: 'queued',
      build_target: 'backend',
      image_digest: null,
      artifact_prefix: null,
      created_at: '2026-01-01T00:00:00Z',
      started_at: null,
      finished_at: null,
      failure_reason: null,
    });

    wrap(<NewProjectPage />);

    // Numbered sections and sticky summary card are rendered
    expect(screen.getByRole('heading', { name: '1. Repository' })).toBeInTheDocument();
    expect(screen.getByRole('heading', { name: '2. Project type' })).toBeInTheDocument();
    expect(screen.getByRole('heading', { name: '3. Settings' })).toBeInTheDocument();
    expect(screen.getByRole('heading', { name: '4. API routing' })).toBeInTheDocument();
    expect(screen.getByRole('heading', { name: '5. Environment variables' })).toBeInTheDocument();
    expect(screen.getByText('Your app will be live at')).toBeInTheDocument();

    // Caching warning is shown by default when backend is included
    expect(screen.getByText(/Caching is on by default/i)).toBeInTheDocument();

    // Switch to Full-Stack mode
    await user.click(screen.getByRole('radio', { name: /Full-Stack App/i }));
    await user.type(screen.getByLabelText(/Backend Repository URL/i), 'https://github.com/acme/shop-api');
    await user.type(screen.getByLabelText(/Frontend Repository URL/i), 'https://github.com/acme/shop-web');

    await user.click(screen.getByRole('button', { name: /Start Deployment/i }));

    await waitFor(() => {
      expect(createSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          project_mode: 'fullstack',
          frontend_repo_url: 'https://github.com/acme/shop-web',
          edge_cache_enabled: true,
        }),
      );
      expect(screen.queryByLabelText(/Strip \/api prefix/i)).not.toBeInTheDocument();
      expect(buildSpy).toHaveBeenCalledWith('proj-fs', { target: 'frontend' });
      expect(buildSpy).toHaveBeenCalledWith('proj-fs', { target: 'backend' });
    });
  });

  it('hides edge cache warning for static mode', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'getGithubInstallation').mockResolvedValue({
      configured: false,
      installed: false,
      installation_id: null,
      repositories: [],
    });

    wrap(<NewProjectPage />);
    expect(
      screen.getByText(/Project mode cannot be changed after the project is created/i),
    ).toBeInTheDocument();
    expect(screen.getByText(/Caching is on by default/i)).toBeInTheDocument();

    await user.click(screen.getByRole('radio', { name: /Static Frontend/i }));
    expect(screen.queryByText(/Caching is on by default/i)).not.toBeInTheDocument();
    expect(screen.queryByLabelText(/Frontend Root Directory/i)).not.toBeInTheDocument();
    expect(screen.getByLabelText(/Root Directory/i)).toBeInTheDocument();
    expect(screen.getByLabelText(/Build Output Directory/i)).toBeInTheDocument();
  });

  it('opts out of edge caching and enables strip_api_prefix in settings', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'getProject').mockResolvedValue(FULLSTACK_PROJECT);
    const updateSpy = vi.spyOn(api, 'updateProject').mockResolvedValue({
      ...FULLSTACK_PROJECT,
      edge_cache_enabled: false,
      strip_api_prefix: true,
    });

    wrap(<ProjectSettingsPage />);

    const cacheCheckbox = await screen.findByLabelText(/Cache GET API responses/i);
    expect(screen.getByLabelText(/Project Mode \(locked\)/i)).toBeDisabled();
    await user.click(cacheCheckbox);
    expect(screen.queryByText(/Caching is on by default/i)).not.toBeInTheDocument();

    await user.click(screen.getByLabelText(/Strip \/api prefix/i));
    await user.click(screen.getByRole('button', { name: /Save Changes/i }));

    await waitFor(() => {
      expect(updateSpy).toHaveBeenCalledWith('proj-fs', {
        default_branch: 'main',
        root_dir: null,
        edge_cache_enabled: false,
        strip_api_prefix: true,
      });
    });
  });

  it('shows frontend/backend target actions and R2 artifact prefix on builds page', async () => {
    const user = userEvent.setup();
    const feBuild: Build = {
      id: 'b-fe',
      project_id: 'proj-fs',
      commit_sha: '1111111222222',
      branch: 'main',
      status: 'succeeded',
      build_target: 'frontend',
      image_digest: null,
      artifact_prefix: 'proj-fs/b-fe/',
      created_at: '2026-01-01T00:00:00Z',
      started_at: '2026-01-01T00:00:00Z',
      finished_at: '2026-01-01T00:00:10Z',
      failure_reason: null,
    };
    vi.spyOn(api, 'getProject').mockResolvedValue(FULLSTACK_PROJECT);
    vi.spyOn(api, 'listProjectBuilds').mockResolvedValue([feBuild]);
    vi.spyOn(api, 'listProjectDeployments').mockResolvedValue([]);
    vi.spyOn(api, 'getBuildLogs').mockResolvedValue({
      build_id: 'b-fe',
      content: 'Synced static bundle',
      truncated: false,
      updated_at: '2026-01-01T00:00:10Z',
    });
    const buildSpy = vi.spyOn(api, 'triggerProjectBuild').mockResolvedValue(feBuild);

    wrap(<ProjectBuildsPage />);

    expect(await screen.findByText('Static Asset Path')).toBeInTheDocument();
    expect(screen.getByText('proj-fs/b-fe/')).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: /Build frontend/i }));
    await waitFor(() => {
      expect(buildSpy).toHaveBeenCalledWith('proj-fs', { target: 'frontend' });
    });
  });
});
