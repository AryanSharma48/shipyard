import { StrictMode } from 'react';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { AuthCallbackPage } from '@/pages/auth-callback-page';

const navigateMock = vi.fn();
const exchangeOAuthCodeMock = vi.fn();
const toastErrorMock = vi.fn();

vi.mock('@tanstack/react-router', () => ({
  useNavigate: () => navigateMock,
}));

vi.mock('sonner', () => ({
  toast: {
    error: (...args: unknown[]) => toastErrorMock(...args),
  },
}));

vi.mock('@/services/api', () => ({
  api: {
    exchangeOAuthCode: (...args: unknown[]) => exchangeOAuthCodeMock(...args),
  },
}));

describe('AuthCallbackPage', () => {
  beforeEach(() => {
    navigateMock.mockReset();
    exchangeOAuthCodeMock.mockReset();
    toastErrorMock.mockReset();
    sessionStorage.clear();
    window.history.replaceState(null, '', '/auth/callback?code=once-only-code');
  });

  it('exchanges the OAuth code only once under React StrictMode', async () => {
    exchangeOAuthCodeMock.mockResolvedValue({
      token: 'jwt-token',
      user: { github_id: 1, github_username: 'aryan', avatar_url: null },
    });

    render(
      <StrictMode>
        <AuthCallbackPage />
      </StrictMode>,
    );

    await waitFor(() => {
      expect(navigateMock).toHaveBeenCalledWith({ href: '/dashboard', replace: true });
    });

    expect(exchangeOAuthCodeMock).toHaveBeenCalledTimes(1);
    expect(exchangeOAuthCodeMock).toHaveBeenCalledWith('once-only-code');
    expect(toastErrorMock).not.toHaveBeenCalled();
    expect(window.location.search).toBe('');
  });

  it('shows already-approved white screen when user clicked Request access', async () => {
    sessionStorage.setItem('shipyard_request_access_intent', '1');
    exchangeOAuthCodeMock.mockResolvedValue({
      token: 'jwt-token',
      user: { github_id: 1, username: 'AryanSharma48', avatar_url: null, is_admin: true },
    });

    render(<AuthCallbackPage />);

    expect(await screen.findByText('You already have access!')).toBeInTheDocument();
    expect(screen.getByText(/Redirecting you to the dashboard in 5s/i)).toBeInTheDocument();
    expect(screen.getByAltText(/Happy ghost welcoming you aboard/i)).toHaveAttribute(
      'src',
      '/images/status/ghost-already-approved.png',
    );
    expect(sessionStorage.getItem('shipyard_request_access_intent')).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: /Go to dashboard now/i }));
    expect(navigateMock).toHaveBeenCalledWith({ href: '/dashboard', replace: true });
  });

  it('ignores backslash post-login redirects and falls back to /dashboard', async () => {
    sessionStorage.setItem('shipyard_post_login_redirect', '/\\evil.example');
    exchangeOAuthCodeMock.mockResolvedValue({
      token: 'jwt-token',
      user: { github_id: 1, username: 'aryan', avatar_url: null },
    });

    render(<AuthCallbackPage />);

    await waitFor(() => {
      expect(navigateMock).toHaveBeenCalledWith({ href: '/dashboard', replace: true });
    });
  });
});
