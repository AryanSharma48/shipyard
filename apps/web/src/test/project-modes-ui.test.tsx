import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { NewProjectPage } from '@/pages/new-project-page';
import { ProjectBuildsPage } from '@/pages/project-builds-page';
import { ProjectDeploymentsPage } from '@/pages/project-deployments-page';
import { ProjectSettingsPage } from '@/pages/project-settings-page';
import { api, formatBackendProxyUrl } from '@/services/api';
import {
  makeBuild,
  makeDeployment,
  makeInspection,
  makeProject,
  mockGithubInstallation,
  renderWithQueryClient,
} from './helpers';

const navigateMock = vi.fn();

vi.mock('@tanstack/react-router', async () => ({
  useParams: () => ({ projectId: 'proj-fs' }),
  useNavigate: () => navigateMock,
  Link: (await import('./helpers')).MockLink,
}));

const FULLSTACK_PROJECT = makeProject({
  id: 'proj-fs',
  name: 'shop-app',
  repo_url: 'https://github.com/acme/shop-api',
  project_mode: 'fullstack',
  frontend_repo_url: 'https://github.com/acme/shop-web',
  frontend_root_dir: 'web',
  frontend_build_output: 'dist',
  backend_root_dir: 'api',
  strip_api_prefix: false,
  edge_cache_enabled: true,
  subdomain: 'shop-app',
});

describe('Project modes web UI', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    navigateMock.mockReset();
    window.history.replaceState({}, '', '/projects/new');
  });

  it('creates a fullstack project, shows opt-out edge cache warning, and triggers both targets', async () => {
    const user = userEvent.setup();
    mockGithubInstallation({ configured: true });
    vi.spyOn(api, 'inspectRepo').mockResolvedValue(
      makeInspection({
        repo_url: 'https://github.com/acme/shop-api',
        root_has_dockerfile: true,
        root_deployable: true,
        needs_root_dir_selection: false,
      }),
    );
    const createSpy = vi.spyOn(api, 'createProject').mockResolvedValue(FULLSTACK_PROJECT);
    const buildSpy = vi.spyOn(api, 'triggerProjectBuild').mockImplementation(async (_id, data) =>
      makeBuild({
        id: data?.target === 'frontend' ? 'b-fe' : 'b-be',
        project_id: 'proj-fs',
        build_target: data?.target ?? 'backend',
      }),
    );
    vi.spyOn(api, 'getBuild').mockResolvedValue(
      makeBuild({ id: 'b-be', project_id: 'proj-fs', build_target: 'backend' }),
    );

    renderWithQueryClient(<NewProjectPage />);

    expect(screen.getByText(/Caching is on by default/i)).toBeInTheDocument();

    await user.click(screen.getByRole('radio', { name: /Full-Stack App/i }));
    await user.type(
      screen.getByLabelText(/Backend Repository URL/i),
      'https://github.com/acme/shop-api',
    );
    await user.type(
      screen.getByLabelText(/Frontend Repository URL/i),
      'https://github.com/acme/shop-web',
    );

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
    mockGithubInstallation();
    vi.spyOn(api, 'inspectRepo').mockResolvedValue(
      makeInspection({
        repo_url: 'https://github.com/acme/vite-site',
        root_lockfiles: ['package-lock.json'],
        root_deployable: true,
        root_runtime: 'node',
        root_is_static: true,
        root_build_output_dir: 'dist',
        root_runtime_ambiguous: false,
        needs_root_dir_selection: false,
        suggested_root_dir: '.',
      }),
    );

    renderWithQueryClient(<NewProjectPage />);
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
    mockGithubInstallation();
    vi.spyOn(api, 'inspectRepo').mockRejectedValue(new Error('GitHub API rate limit exceeded'));
    const createSpy = vi.spyOn(api, 'createProject').mockResolvedValue({
      ...FULLSTACK_PROJECT,
      project_mode: 'backend',
    });
    const pyBuild = makeBuild({ id: 'b-py', project_id: 'proj-fs', build_target: 'backend' });
    vi.spyOn(api, 'triggerProjectBuild').mockResolvedValue(pyBuild);
    vi.spyOn(api, 'getBuild').mockResolvedValue(pyBuild);

    renderWithQueryClient(<NewProjectPage />);
    await user.type(
      screen.getByLabelText(/GitHub Repository URL/i),
      'https://github.com/acme/py-service',
    );

    const fallbackGroup = await screen.findByRole('radiogroup', { name: /Fallback hosting/i });
    const staticBtn = within(fallbackGroup).getByRole('radio', { name: /^Static site/i });
    const serverBtn = within(fallbackGroup).getByRole('radio', { name: /^Server app/i });

    const submitBtn = screen.getByRole('button', { name: /Start deployment/i });
    expect(submitBtn).toBeDisabled();

    await user.click(staticBtn);
    expect(submitBtn).not.toBeDisabled();
    expect(screen.queryByText(/Caching is on by default/i)).not.toBeInTheDocument();

    await user.click(serverBtn);
    expect(screen.getByText(/Caching is on by default/i)).toBeInTheDocument();
    await user.click(submitBtn);
    await waitFor(() => {
      expect(createSpy).toHaveBeenCalledWith(expect.objectContaining({ project_mode: 'backend' }));
    });
  });

  it('blocks submission and hides fallback runtime picker on hard 404 repo errors', async () => {
    const user = userEvent.setup();
    mockGithubInstallation();
    vi.spyOn(api, 'inspectRepo').mockRejectedValue({
      response: {
        status: 404,
        data: { error: "GitHub repository 'acme/missing' was not found or is private" },
      },
    });
    const createSpy = vi.spyOn(api, 'createProject');

    renderWithQueryClient(<NewProjectPage />);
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
    mockGithubInstallation();
    vi.spyOn(api, 'inspectRepo').mockResolvedValue(
      makeInspection({
        repo_url: 'https://github.com/acme/empty-root',
        directories: ['web', 'api'].map((path) => ({
          path,
          runtime: 'node',
          has_dockerfile: false,
          lockfiles: [],
          manifests: ['package.json'],
          deployable: true,
          runtime_ambiguous: true,
        })),
      }),
    );
    const createSpy = vi.spyOn(api, 'createProject');

    renderWithQueryClient(<NewProjectPage />);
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

    renderWithQueryClient(<ProjectSettingsPage />);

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

  it('auto-fills monorepo fullstack dirs, shows Strip /api prefix, and pairs builds with one delivery_id', async () => {
    const user = userEvent.setup();
    mockGithubInstallation();
    vi.spyOn(api, 'inspectRepo').mockResolvedValue(
      makeInspection({
        repo_url: 'https://github.com/acme/online-buzzer',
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
      }),
    );
    const monoProject = makeProject({
      ...FULLSTACK_PROJECT,
      id: 'proj-mono',
      name: 'online-buzzer',
      repo_url: 'https://github.com/acme/online-buzzer',
      frontend_repo_url: null,
      frontend_root_dir: 'frontend',
      backend_root_dir: 'backend',
      strip_api_prefix: true,
    });
    const createSpy = vi.spyOn(api, 'createProject').mockResolvedValue(monoProject);
    const buildCalls: Array<{ target?: string; delivery_id?: string }> = [];
    vi.spyOn(api, 'triggerProjectBuild').mockImplementation(async (_id, data) => {
      buildCalls.push({ target: data?.target, delivery_id: data?.delivery_id });
      return makeBuild({
        id: data?.target === 'frontend' ? 'b-fe' : 'b-be',
        project_id: 'proj-mono',
        commit_sha: 'a237a2b8fde8',
        build_target: data?.target ?? 'backend',
      });
    });
    vi.spyOn(api, 'getBuild').mockImplementation(async (id) =>
      makeBuild({
        id,
        project_id: 'proj-mono',
        commit_sha: 'a237a2b8fde8',
        build_target: id === 'b-fe' ? 'frontend' : 'backend',
      }),
    );

    renderWithQueryClient(<NewProjectPage />);
    await user.type(
      screen.getByLabelText(/GitHub Repository URL/i),
      'https://github.com/acme/online-buzzer',
    );
    await screen.findByText('Detected Directories');

    await user.click(screen.getByRole('radio', { name: /Full-stack app/i }));
    expect(screen.queryByText('Detected Directories')).not.toBeInTheDocument();
    expect(screen.getByLabelText(/Frontend root directory/i)).toHaveValue('frontend');
    expect(screen.getByLabelText(/Backend root directory/i)).toHaveValue('backend');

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
    const healthyDep = makeDeployment({
      id: 'dep-healthy',
      project_id: 'proj-fs',
      build_id: 'b-be',
      target_type: 'aws_ecs_fargate',
      commit_sha: 'a237a2b8fde8',
      target_url: 'https://shop-app.shipyardcloud.site/',
      frontend_deploy_prefix: 'proj-fs/b-fe/',
    });
    const feBuild = makeBuild({
      id: 'b-fe',
      project_id: 'proj-fs',
      commit_sha: 'a237a2b8fde8',
      status: 'succeeded',
      build_target: 'frontend',
      artifact_prefix: 'proj-fs/b-fe/',
      started_at: '2026-01-01T00:00:10Z',
      finished_at: '2026-01-01T00:00:30Z',
    });
    const beBuild = makeBuild({
      id: 'b-be',
      project_id: 'proj-fs',
      commit_sha: 'a237a2b8fde8',
      status: 'succeeded',
      build_target: 'backend',
      image_digest: 'sha256:beef',
      started_at: '2026-01-01T00:00:05Z',
      finished_at: '2026-01-01T00:01:00Z',
    });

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

    const { unmount } = renderWithQueryClient(<ProjectDeploymentsPage />);

    expect(await screen.findByText('Frontend · Static UI')).toBeInTheDocument();
    expect(screen.getByText('Backend · API Container')).toBeInTheDocument();
    expect(screen.getByText(formatBackendProxyUrl(FULLSTACK_PROJECT))).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: /^Build Backend$/i }));
    await waitFor(() => {
      expect(buildSpy).toHaveBeenCalledWith('proj-fs', { target: 'backend' });
    });

    unmount();

    // Builds page links the succeeded frontend build via frontend_deploy_prefix -> Live & Healthy
    // and exposes R2 artifact prefix + frontend target trigger + target filter tabs
    renderWithQueryClient(<ProjectBuildsPage />);
    expect(await screen.findByText(/Deployment Live & Healthy/i)).toBeInTheDocument();
    expect(screen.queryByText('Deploying container')).not.toBeInTheDocument();
    expect(screen.getByText('Static Asset Path')).toBeInTheDocument();
    expect(screen.getByText('proj-fs/b-fe/')).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: /Build frontend/i }));
    await waitFor(() => {
      expect(buildSpy).toHaveBeenCalledWith('proj-fs', { target: 'frontend' });
    });

    await user.click(screen.getByRole('tab', { name: /^backend$/i }));
    expect(screen.getByText('ECR Image Digest')).toBeInTheDocument();
  });
});
