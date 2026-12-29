import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { NewProjectPage } from '@/pages/new-project-page';
import { ProjectBuildsPage } from '@/pages/project-builds-page';
import { ProjectDeploymentsPage } from '@/pages/project-deployments-page';
import { ProjectSettingsPage } from '@/pages/project-settings-page';
import { api, formatBackendProxyUrl, type Build, type Deployment, type Project } from '@/services/api';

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
    expect(screen.getByRole('heading', { name: '6. Environment variables' })).toBeInTheDocument();
    expect(screen.getByText('Your app will be live at')).toBeInTheDocument();
    const previewLink = screen.getByRole('link', { name: /your-project/i });
    expect(previewLink).toHaveAttribute('target', '_blank');
    expect(previewLink.textContent).not.toMatch(/^https?:\/\//i);
    expect(previewLink.textContent).not.toMatch(/\/$/);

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

  it('auto-detects static site in Single app mode and hides API routing', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'getGithubInstallation').mockResolvedValue({
      configured: false,
      installed: false,
      installation_id: null,
      repositories: [],
    });
    vi.spyOn(api, 'inspectRepo').mockResolvedValue({
      repo_url: 'https://github.com/acme/vite-site',
      branch: 'main',
      root_has_dockerfile: false,
      root_lockfiles: ['package-lock.json'],
      root_deployable: true,
      root_runtime: 'node',
      root_is_static: true,
      root_build_output_dir: 'dist',
      root_runtime_ambiguous: false,
      needs_root_dir_selection: false,
      suggested_root_dir: '.',
      directories: [],
    });

    wrap(<NewProjectPage />);
    expect(
      screen.getByText(/Project mode cannot be changed after the project is created/i),
    ).toBeInTheDocument();
    // Only 2 project type cards exist: Single app & Full-stack app
    expect(screen.getByRole('radio', { name: /Single app/i })).toBeInTheDocument();
    expect(screen.getByRole('radio', { name: /Full-stack app/i })).toBeInTheDocument();
    expect(screen.queryByRole('radio', { name: /Static frontend/i })).not.toBeInTheDocument();

    await user.type(
      screen.getByLabelText(/GitHub Repository URL/i),
      'https://github.com/acme/vite-site',
    );

    await waitFor(() => {
      expect(screen.getByText(/Static site \(dist\)/i)).toBeInTheDocument();
    });
    expect(screen.queryByText(/Caching is on by default/i)).not.toBeInTheDocument();
    expect(screen.queryByLabelText(/Frontend Root Directory/i)).not.toBeInTheDocument();
    expect(screen.getByLabelText(/Root directory/i)).toBeInTheDocument();
    expect(screen.getByLabelText(/Build output directory/i)).toBeInTheDocument();
  });

  it('shows Static site / Server app fallback options when GitHub inspection is rate-limited', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'getGithubInstallation').mockResolvedValue({
      configured: false,
      installed: false,
      installation_id: null,
      repositories: [],
    });
    vi.spyOn(api, 'inspectRepo').mockRejectedValue(new Error('GitHub API rate limit exceeded'));
    const createSpy = vi.spyOn(api, 'createProject').mockResolvedValue({
      ...FULLSTACK_PROJECT,
      project_mode: 'backend',
    });
    vi.spyOn(api, 'triggerProjectBuild').mockResolvedValue({
      id: 'b-py',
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
    vi.spyOn(api, 'getBuild').mockResolvedValue({
      id: 'b-py',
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
    await user.type(
      screen.getByLabelText(/GitHub Repository URL/i),
      'https://github.com/acme/py-service',
    );

    const fallbackGroup = await screen.findByRole('radiogroup', { name: /Fallback hosting/i });
    const staticBtn = within(fallbackGroup).getByRole('radio', { name: /^Static site/i });
    const serverBtn = within(fallbackGroup).getByRole('radio', { name: /^Server app/i });

    // Start deployment stays disabled until user selects a fallback hosting mode
    const submitBtn = screen.getByRole('button', { name: /Start deployment/i });
    expect(submitBtn).toBeDisabled();

    // Selecting Static site switches hosting to static and hides backend API caching
    await user.click(staticBtn);
    expect(submitBtn).not.toBeDisabled();
    expect(screen.queryByText(/Caching is on by default/i)).not.toBeInTheDocument();

    // Selecting Server app switches hosting to backend
    await user.click(serverBtn);
    expect(screen.getByText(/Caching is on by default/i)).toBeInTheDocument();
    await user.click(submitBtn);
    await waitFor(() => {
      expect(createSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          project_mode: 'backend',
        }),
      );
    });
  });

  it('blocks submission and hides fallback runtime picker on hard 404 repo errors', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'getGithubInstallation').mockResolvedValue({
      configured: false,
      installed: false,
      installation_id: null,
      repositories: [],
    });
    vi.spyOn(api, 'inspectRepo').mockRejectedValue({
      response: {
        status: 404,
        data: { error: "GitHub repository 'acme/missing' was not found or is private" },
      },
    });
    const createSpy = vi.spyOn(api, 'createProject');

    wrap(<NewProjectPage />);
    await user.type(
      screen.getByLabelText(/GitHub Repository URL/i),
      'https://github.com/acme/missing',
    );

    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/was not found or is private/i);
    });
    expect(screen.queryByRole('radiogroup', { name: /Fallback hosting/i })).not.toBeInTheDocument();
    expect(screen.getByRole('button', { name: /Start deployment/i })).toBeDisabled();
    expect(createSpy).not.toHaveBeenCalled();
  });

  it('validates deployability on pre-debounce submit and resets fallback selection when rootDir changes', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'getGithubInstallation').mockResolvedValue({
      configured: false,
      installed: false,
      installation_id: null,
      repositories: [],
    });
    vi.spyOn(api, 'inspectRepo').mockResolvedValue({
      repo_url: 'https://github.com/acme/empty-root',
      branch: 'main',
      root_has_dockerfile: false,
      root_lockfiles: [],
      root_deployable: false,
      needs_root_dir_selection: true,
      suggested_root_dir: null,
      directories: [
        {
          path: 'web',
          runtime: 'node',
          has_dockerfile: false,
          lockfiles: [],
          manifests: ['package.json'],
          deployable: true,
          runtime_ambiguous: true,
        },
        {
          path: 'api',
          runtime: 'node',
          has_dockerfile: false,
          lockfiles: [],
          manifests: ['package.json'],
          deployable: true,
          runtime_ambiguous: true,
        },
      ],
    });
    const createSpy = vi.spyOn(api, 'createProject');

    wrap(<NewProjectPage />);
    await user.type(
      screen.getByLabelText(/GitHub Repository URL/i),
      'https://github.com/acme/empty-root',
    );
    // Submit immediately before the 450ms auto-inspect debounce fires
    await user.click(screen.getByRole('button', { name: /Start deployment/i }));

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Start deployment/i })).toBeDisabled();
    });
    expect(createSpy).not.toHaveBeenCalled();

    // Pick ambiguous /web -> select Static site fallback -> switch to /api -> fallback selection clears
    await user.click(screen.getByRole('button', { name: /\/web/i }));
    const fallbackGroup = await screen.findByRole('radiogroup', { name: /Fallback hosting/i });
    await user.click(within(fallbackGroup).getByRole('radio', { name: /^Static site/i }));
    expect(screen.getByRole('button', { name: /Start deployment/i })).not.toBeDisabled();

    await user.click(screen.getByRole('button', { name: /\/api/i }));
    expect(screen.getByRole('button', { name: /Start deployment/i })).toBeDisabled();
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

  it('auto-fills monorepo fullstack dirs, shows Strip /api prefix, and pairs builds with one delivery_id', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'getGithubInstallation').mockResolvedValue({
      configured: false,
      installed: false,
      installation_id: null,
      repositories: [],
    });
    vi.spyOn(api, 'inspectRepo').mockResolvedValue({
      repo_url: 'https://github.com/acme/online-buzzer',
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
          is_static: true,
          build_output_dir: 'dist',
        },
        {
          path: 'backend',
          runtime: 'python',
          has_dockerfile: false,
          lockfiles: [],
          manifests: ['requirements.txt'],
          deployable: true,
          is_static: false,
        },
      ],
    });
    const monoProject: Project = {
      ...FULLSTACK_PROJECT,
      id: 'proj-mono',
      name: 'online-buzzer',
      repo_url: 'https://github.com/acme/online-buzzer',
      frontend_repo_url: null,
      frontend_root_dir: 'frontend',
      backend_root_dir: 'backend',
      strip_api_prefix: true,
    };
    const createSpy = vi.spyOn(api, 'createProject').mockResolvedValue(monoProject);
    const buildCalls: Array<{ target?: string; delivery_id?: string }> = [];
    vi.spyOn(api, 'triggerProjectBuild').mockImplementation(async (_id, data) => {
      buildCalls.push({ target: data?.target, delivery_id: data?.delivery_id });
      return {
        id: data?.target === 'frontend' ? 'b-fe' : 'b-be',
        project_id: 'proj-mono',
        commit_sha: 'a237a2b8fde8',
        branch: 'main',
        status: 'queued',
        build_target: data?.target ?? 'backend',
        image_digest: null,
        artifact_prefix: null,
        created_at: '2026-01-01T00:00:00Z',
        started_at: null,
        finished_at: null,
        failure_reason: null,
      };
    });
    vi.spyOn(api, 'getBuild').mockImplementation(async (id) => ({
      id,
      project_id: 'proj-mono',
      commit_sha: 'a237a2b8fde8',
      branch: 'main',
      status: 'queued',
      build_target: id === 'b-fe' ? 'frontend' : 'backend',
      image_digest: null,
      artifact_prefix: null,
      created_at: '2026-01-01T00:00:00Z',
      started_at: null,
      finished_at: null,
      failure_reason: null,
    }));

    wrap(<NewProjectPage />);
    await user.type(
      screen.getByLabelText(/GitHub Repository URL/i),
      'https://github.com/acme/online-buzzer',
    );
    await screen.findByText('Detected Directories');

    // Switch to Full-stack app -> single-root warning disappears and frontend/backend dirs auto-fill
    await user.click(screen.getByRole('radio', { name: /Full-stack app/i }));
    expect(screen.queryByText('Detected Directories')).not.toBeInTheDocument();
    expect(screen.getByLabelText(/Frontend root directory/i)).toHaveValue('frontend');
    expect(screen.getByLabelText(/Backend root directory/i)).toHaveValue('backend');

    // Strip /api prefix toggle is shown on Full-Stack New Project
    const stripCheckbox = screen.getByLabelText(/Strip \/api prefix/i);
    await user.click(stripCheckbox);
    expect(stripCheckbox).toBeChecked();

    await user.click(screen.getByRole('button', { name: /Start deployment/i }));

    await waitFor(() => {
      expect(createSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          project_mode: 'fullstack',
          root_dir: null,
          frontend_root_dir: 'frontend',
          backend_root_dir: 'backend',
          strip_api_prefix: true,
        }),
      );
      expect(buildCalls).toHaveLength(2);
      expect(buildCalls[0].delivery_id).toMatch(/^manual-/);
      expect(buildCalls[0].delivery_id).toBe(buildCalls[1].delivery_id);
    });
  });

  it('renders separate Frontend & Backend cards with direct curl URL on Deployments and links frontend builds to healthy releases', async () => {
    const user = userEvent.setup();
    const healthyDep: Deployment = {
      id: 'dep-healthy',
      project_id: 'proj-fs',
      build_id: 'b-be',
      environment: 'production',
      target_type: 'aws_ecs_fargate',
      commit_sha: 'a237a2b8fde8',
      status: 'healthy',
      target_url: 'https://shop-app.shipyardcloud.site/',
      frontend_deploy_prefix: 'proj-fs/b-fe/',
      created_at: '2026-01-01T00:02:00Z',
      started_at: '2026-01-01T00:01:00Z',
      finished_at: '2026-01-01T00:02:00Z',
      failure_reason: null,
    };
    const feBuild: Build = {
      id: 'b-fe',
      project_id: 'proj-fs',
      commit_sha: 'a237a2b8fde8',
      branch: 'main',
      status: 'succeeded',
      build_target: 'frontend',
      image_digest: null,
      artifact_prefix: 'proj-fs/b-fe/',
      created_at: '2026-01-01T00:00:10Z',
      started_at: '2026-01-01T00:00:10Z',
      finished_at: '2026-01-01T00:00:30Z',
      failure_reason: null,
    };
    const beBuild: Build = {
      id: 'b-be',
      project_id: 'proj-fs',
      commit_sha: 'a237a2b8fde8',
      branch: 'main',
      status: 'succeeded',
      build_target: 'backend',
      image_digest: 'sha256:beef',
      artifact_prefix: null,
      created_at: '2026-01-01T00:00:05Z',
      started_at: '2026-01-01T00:00:05Z',
      finished_at: '2026-01-01T00:01:00Z',
      failure_reason: null,
    };

    vi.spyOn(api, 'getProject').mockResolvedValue(FULLSTACK_PROJECT);
    vi.spyOn(api, 'listProjectDeployments').mockResolvedValue([healthyDep]);
    vi.spyOn(api, 'listProjectBuilds').mockResolvedValue([feBuild, beBuild]);
    vi.spyOn(api, 'getBuildLogs').mockResolvedValue({
      build_id: 'b-fe',
      content: 'Static bundle uploaded',
      truncated: false,
      updated_at: '2026-01-01T00:00:30Z',
    });
    const buildSpy = vi.spyOn(api, 'triggerProjectBuild').mockResolvedValue(beBuild);

    const { unmount } = wrap(<ProjectDeploymentsPage />);

    expect(await screen.findByText('Frontend · Static UI')).toBeInTheDocument();
    expect(screen.getByText('Backend · API Container')).toBeInTheDocument();
    expect(
      screen.getByText(formatBackendProxyUrl(FULLSTACK_PROJECT)),
    ).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: /^Build Backend$/i }));
    await waitFor(() => {
      expect(buildSpy).toHaveBeenCalledWith('proj-fs', { target: 'backend' });
    });

    unmount();

    // Builds page links the succeeded frontend build via frontend_deploy_prefix -> Live & Healthy
    wrap(<ProjectBuildsPage />);
    expect(await screen.findByText(/Deployment Live & Healthy/i)).toBeInTheDocument();
    expect(screen.queryByText('Deploying container')).not.toBeInTheDocument();

    // Target filter tabs filter the build list
    await user.click(screen.getByRole('tab', { name: /^backend$/i }));
    expect(screen.getByText('ECR Image Digest')).toBeInTheDocument();
  });
});
