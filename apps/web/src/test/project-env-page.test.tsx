import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ProjectEnvPage } from '@/pages/project-env-page';
import { api } from '@/services/api';

vi.mock('@tanstack/react-router', () => ({
  useParams: () => ({ projectId: 'proj-1' }),
}));

function renderEnvPage() {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={queryClient}>
      <ProjectEnvPage />
    </QueryClientProvider>,
  );
}

describe('ProjectEnvPage (redaction-safe env editor)', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it('keeps saved values masked and only submits explicitly replaced keys', async () => {
    const user = userEvent.setup();

    vi.spyOn(api, 'listEnvVars').mockResolvedValue({
      project_id: 'proj-1',
      environment: 'production',
      variables: [
        { key: 'DATABASE_URL', value: '********', updated_at: new Date().toISOString() },
        { key: 'PORT', value: '********', updated_at: new Date().toISOString() },
      ],
    });
    const upsertSpy = vi.spyOn(api, 'upsertEnvVars').mockResolvedValue({
      project_id: 'proj-1',
      environment: 'production',
      variables: [],
    });

    renderEnvPage();

    expect(await screen.findByText('DATABASE_URL')).toBeInTheDocument();
    expect(screen.getByText('PORT')).toBeInTheDocument();
    // 1 masked reference in the info banner + 2 masked variable rows
    expect(screen.getAllByText('********').length).toBeGreaterThanOrEqual(2);

    // Click Replace on the first row (DATABASE_URL)
    const replaceButtons = screen.getAllByRole('button', { name: /replace/i });
    await user.click(replaceButtons[0]);

    const replaceInput = screen.getByPlaceholderText(/enter new value to replace/i);
    await user.type(replaceInput, 'postgres://new-host/db');

    await user.click(screen.getByRole('button', { name: /save changes/i }));

    await waitFor(() => {
      expect(upsertSpy).toHaveBeenCalledWith('proj-1', {
        environment: 'production',
        variables: { DATABASE_URL: 'postgres://new-host/db' },
      });
    });
  });

  it('blocks saving invalid POSIX environment variable keys', async () => {
    const user = userEvent.setup();

    vi.spyOn(api, 'listEnvVars').mockResolvedValue({
      project_id: 'proj-1',
      environment: 'production',
      variables: [],
    });
    const upsertSpy = vi.spyOn(api, 'upsertEnvVars');

    renderEnvPage();

    await screen.findByText(/no variables configured/i);
    await user.click(screen.getByRole('button', { name: /add variable/i }));

    await user.type(screen.getByLabelText('Variable key'), '123_INVALID');
    await user.type(screen.getByLabelText('Variable value'), 'secret');
    await user.click(screen.getByRole('button', { name: /save changes/i }));

    expect(screen.getByText(/must match \[A-Za-z_\]\[A-Za-z0-9_\]\*/i)).toBeInTheDocument();
    expect(upsertSpy).not.toHaveBeenCalled();
  });
});
