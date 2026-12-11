import { StrictMode } from 'react';
import { render, waitFor } from '@testing-library/react';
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
});
