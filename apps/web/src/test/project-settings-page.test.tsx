import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ProjectSettingsPage } from '@/pages/project-settings-page';
import { api, type Project } from '@/services/api';

const navigateMock = vi.fn();

vi.mock('@tanstack/react-router', () => ({
  useParams: () => ({ projectId: 'proj-1' }),
  useNavigate: () => navigateMock,
}));

const BASE_PROJECT: Project = {
  id: 'proj-1',
  name: 'my-api',
  repo_url: 'https://github.com/alice/my-api',
  default_branch: 'main',
  root_dir: null,
  owner_username: 'alice',
  created_at: new Date().toISOString(),
  updated_at: new Date().toISOString(),
};

function renderSettingsPage() {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={queryClient}>
      <ProjectSettingsPage />
    </QueryClientProvider>,
  );
}

describe('ProjectSettingsPage (rename, collision, delete)', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    navigateMock.mockReset();
  });

  it('previews updated live URL, submits new name, and surfaces 409 URL collisions', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'getProject').mockResolvedValue(BASE_PROJECT);
    const updateSpy = vi.spyOn(api, 'updateProject').mockRejectedValue({
      response: {
        status: 409,
        data: { error: "Project URL '/apps/taken-api' is not available" },
      },
    });

    renderSettingsPage();

    const nameInput = await screen.findByLabelText('Project Name');
    await user.clear(nameInput);
    await user.type(nameInput, 'Taken API');

    expect(screen.getByText(/\/apps\/taken-api\/$/)).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: /save changes/i }));

    await waitFor(() => {
      expect(updateSpy).toHaveBeenCalledWith('proj-1', {
        name: 'Taken API',
        default_branch: 'main',
        root_dir: null,
      });
    });

    expect(
      await screen.findByText("Project URL '/apps/taken-api' is not available"),
    ).toBeInTheDocument();
  });

  it('requires confirmation before deleting project and navigates to /dashboard', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'getProject').mockResolvedValue(BASE_PROJECT);
    const deleteSpy = vi.spyOn(api, 'deleteProject').mockResolvedValue();

    renderSettingsPage();

    const deleteTrigger = await screen.findByRole('button', { name: /delete project/i });
    await user.click(deleteTrigger);
    expect(deleteSpy).not.toHaveBeenCalled();

    await user.click(screen.getByRole('button', { name: /confirm delete/i }));

    await waitFor(() => {
      expect(deleteSpy).toHaveBeenCalledWith('proj-1');
      expect(navigateMock).toHaveBeenCalledWith({ to: '/dashboard', replace: true });
    });
  });
});
