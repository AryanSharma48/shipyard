import { useEffect } from 'react';
import { useNavigate } from '@tanstack/react-router';
import { toast } from 'sonner';
import { ShipyardLogo } from '@/components/common/shipyard-logo';
import { useAuthStore } from '@/lib/store/auth.store';
import { api } from '@/services/api';

export function AuthCallbackPage() {
  const navigate = useNavigate();
  const { setToken, setCredentials, clearCredentials } = useAuthStore();

  useEffect(() => {
    const hash = window.location.hash.replace(/^#/, '');
    const params = new URLSearchParams(hash);
    const token = params.get('token');

    // Clear token from browser URL immediately
    window.history.replaceState(null, '', '/auth/callback');

    if (!token) {
      toast.error('Missing authentication token from OAuth callback.');
      navigate({ to: '/login', replace: true });
      return;
    }

    setToken(token);

    api
      .me()
      .then((user) => {
        setCredentials(token, user);
        navigate({ to: '/dashboard', replace: true });
      })
      .catch(() => {
        clearCredentials();
        toast.error('Could not verify your session. Please sign in again.');
        navigate({ to: '/login', replace: true });
      });
  }, [clearCredentials, navigate, setCredentials, setToken]);

  return (
    <div className="min-h-screen bg-canvas flex flex-col items-center justify-center gap-4">
      <ShipyardLogo className="h-10 w-10" />
      <p className="text-sm text-muted">Completing GitHub sign-in...</p>
    </div>
  );
}
