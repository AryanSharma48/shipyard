import type { ReactNode } from 'react';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { StatusPage } from '@/components/common/status-page';
import { AdminPage } from '@/pages/admin-page';
import { LoginPage } from '@/pages/login-page';

const toastSuccessMock = vi.fn();
const toastErrorMock = vi.fn();
const submitAccessRequestMock = vi.fn();
const listAccessRequestsMock = vi.fn();
const approveAccessRequestMock = vi.fn();
const rejectAccessRequestMock = vi.fn();

vi.mock('@tanstack/react-router', () => ({
  Link: ({ to, children, className }: { to: string; children: ReactNode; className?: string }) => (
    <a href={to} className={className}>
      {children}
    </a>
  ),
  useNavigate: () => vi.fn(),
}));

vi.mock('sonner', () => ({
  toast: {
    success: (...args: unknown[]) => toastSuccessMock(...args),
    error: (...args: unknown[]) => toastErrorMock(...args),
  },
}));

vi.mock('@/services/api', () => ({
  api: {
    oauthGithubUrl: () => 'http://127.0.0.1:3000/oauth/github',
    submitAccessRequest: (...args: unknown[]) => submitAccessRequestMock(...args),
    listAccessRequests: () => listAccessRequestsMock(),
    approveAccessRequest: (...args: unknown[]) => approveAccessRequestMock(...args),
    rejectAccessRequest: (...args: unknown[]) => rejectAccessRequestMock(...args),
    appUrl: (name: string) => `https://${name}.shipyardcloud.site/`,
  },
}));

describe('StatusPage 403 allowlist and Request Access flow', () => {
  beforeEach(() => {
    toastSuccessMock.mockReset();
    toastErrorMock.mockReset();
    submitAccessRequestMock.mockReset();
    listAccessRequestsMock.mockReset();
    approveAccessRequestMock.mockReset();
    rejectAccessRequestMock.mockReset();
  });

  it('submits an access request with verified token and shows pending state', async () => {
    submitAccessRequestMock.mockResolvedValue({
      github_id: 99,
      username: 'someone-else',
      status: 'pending',
    });

    render(
      <StatusPage
        code={403}
        reason="not_allowed"
        username="someone-else"
        requestToken="verified-token-123"
      />,
    );

    expect(screen.getByText('Private dock! Access restricted.')).toBeInTheDocument();
    expect(screen.getByText(/@someone-else/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Request access' }));
    const noteBox = screen.getByPlaceholderText(/Optional note/i);
    fireEvent.change(noteBox, { target: { value: 'Testing Shipyard' } });
    fireEvent.click(screen.getByRole('button', { name: 'Submit request' }));

    await waitFor(() => {
      expect(submitAccessRequestMock).toHaveBeenCalledWith(
        'verified-token-123',
        'Testing Shipyard',
      );
    });
    expect(screen.getByText('Request sent!')).toBeInTheDocument();
    expect(screen.getByAltText(/Happy ghost/i)).toHaveAttribute(
      'src',
      '/images/status/ghost-request-sent.png',
    );
  });

  it('shows pending screen directly when requestStatus is pending', () => {
    render(
      <StatusPage
        code={403}
        reason="not_allowed"
        username="waiting-dev"
        requestStatus="pending"
      />,
    );

    expect(screen.getByText('Request sent!')).toBeInTheDocument();
    expect(screen.getByText(/@waiting-dev/)).toBeInTheDocument();
    expect(screen.getByText(/wait for approval from the admin/i)).toBeInTheDocument();
  });

  it('keeps the default 403 copy when no allowlist reason is provided', () => {
    render(<StatusPage code={403} />);

    expect(screen.getByText('Whoa! No entry!')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Request access' })).not.toBeInTheDocument();
  });

  it('renders the Request access button below GitHub login on LoginPage', () => {
    render(<LoginPage />);

    expect(screen.getByRole('button', { name: /Continue with GitHub/i })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Request access' })).toBeInTheDocument();
  });

  it('lists and approves access requests on AdminPage', async () => {
    listAccessRequestsMock.mockResolvedValue([
      {
        github_id: 99,
        username: 'new-dev',
        avatar_url: null,
        email: 'new-dev@example.com',
        note: 'Want to deploy my app',
        status: 'pending',
        created_at: new Date().toISOString(),
        reviewed_at: null,
      },
    ]);
    approveAccessRequestMock.mockResolvedValue({
      github_id: 99,
      username: 'new-dev',
      status: 'approved',
    });

    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    render(
      <QueryClientProvider client={queryClient}>
        <AdminPage />
      </QueryClientProvider>,
    );

    expect(await screen.findByText('@new-dev')).toBeInTheDocument();
    expect(screen.getByText('Want to deploy my app')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Approve' }));

    await waitFor(() => {
      expect(approveAccessRequestMock).toHaveBeenCalledWith(99);
    });
  });

  it('shows projects, deployment status, and links for approved users on AdminPage', async () => {
    listAccessRequestsMock.mockResolvedValue([
      {
        github_id: 101,
        username: 'accepted-dev',
        avatar_url: null,
        email: null,
        note: null,
        status: 'approved',
        created_at: new Date().toISOString(),
        reviewed_at: new Date().toISOString(),
        projects: [
          {
            id: 'proj-1',
            name: 'orders-api',
            repo_url: 'https://github.com/accepted-dev/orders-api',
            latest_deployment_status: 'healthy',
          },
          {
            id: 'proj-2',
            name: 'draft-app',
            repo_url: 'https://github.com/accepted-dev/draft-app',
            latest_deployment_status: null,
          },
        ],
      },
    ]);

    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    render(
      <QueryClientProvider client={queryClient}>
        <AdminPage />
      </QueryClientProvider>,
    );

    expect(await screen.findByText('@accepted-dev')).toBeInTheDocument();
    expect(screen.getByText('orders-api')).toBeInTheDocument();
    expect(screen.getByText('Healthy')).toBeInTheDocument();
    expect(screen.getByText('draft-app')).toBeInTheDocument();
    expect(screen.getByText('No deploys')).toBeInTheDocument();

    const liveLinks = screen.getAllByRole('link', { name: /live app/i });
    expect(liveLinks[0]).toHaveAttribute('href', 'https://orders-api.shipyardcloud.site/');
    const repoLinks = screen.getAllByRole('link', { name: /repo/i });
    expect(repoLinks[0]).toHaveAttribute('href', 'https://github.com/accepted-dev/orders-api');
  });
});
