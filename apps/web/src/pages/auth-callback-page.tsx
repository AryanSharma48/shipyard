import { useEffect, useRef } from 'react';
import { useNavigate } from '@tanstack/react-router';
import { toast } from 'sonner';
import { ShipyardLogo } from '@/components/common/shipyard-logo';
import { useAuthStore } from '@/lib/store/auth.store';
import { api } from '@/services/api';

const POST_LOGIN_REDIRECT_KEY = 'shipyard_post_login_redirect';

export function AuthCallbackPage() {
  const navigate = useNavigate();
  const { setCredentials, clearCredentials } = useAuthStore();
  const exchangedRef = useRef(false);

  useEffect(() => {
    if (exchangedRef.current) return;
    exchangedRef.current = true;

    const searchParams = new URLSearchParams(window.location.search);
    const code = searchParams.get('code');

    // Clear code from browser URL immediately
    window.history.replaceState(null, '', '/auth/callback');

    if (!code) {
      toast.error('Missing authorization code from OAuth callback.');
      navigate({ to: '/login', replace: true });
      return;
    }

    api
      .exchangeOAuthCode(code)
      .then(({ token, user }) => {
        setCredentials(token, user);
        const saved = sessionStorage.getItem(POST_LOGIN_REDIRECT_KEY);
        if (saved) sessionStorage.removeItem(POST_LOGIN_REDIRECT_KEY);
        const target = saved && saved.startsWith('/') && !saved.startsWith('//') ? saved : '/dashboard';
        navigate({ href: target, replace: true });
      })
      .catch(() => {
        clearCredentials();
        toast.error('Could not complete GitHub sign-in. Please try again.');
        navigate({ to: '/login', replace: true });
      });
  }, [clearCredentials, navigate, setCredentials]);

  return (
    <div className="min-h-screen bg-canvas flex flex-col items-center justify-center gap-4">
      <ShipyardLogo className="h-10 w-10" />
      <p className="text-sm text-muted">Completing GitHub sign-in...</p>
    </div>
  );
}
