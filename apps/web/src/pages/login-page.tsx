import { useEffect } from 'react';
import { Link, useNavigate } from '@tanstack/react-router';
import { Github } from 'lucide-react';
import { toast } from 'sonner';
import { ShipyardLogo } from '@/components/common/shipyard-logo';
import { useAuthStore } from '@/lib/store/auth.store';
import { api } from '@/services/api';

const ERROR_MESSAGES: Record<string, string> = {
  forbidden: 'Your GitHub account is not authorized for this Shipyard instance.',
  access_denied: 'GitHub authorization was cancelled.',
};

export function LoginPage() {
  const navigate = useNavigate();
  const isAuthenticated = useAuthStore((s) => s.isAuthenticated);

  useEffect(() => {
    if (isAuthenticated) {
      navigate({ to: '/dashboard', replace: true });
      return;
    }

    const params = new URLSearchParams(window.location.search);
    const err = params.get('error');
    if (err) {
      toast.error(ERROR_MESSAGES[err] ?? `Authentication failed (${err}).`);
      window.history.replaceState(null, '', '/login');
    }
  }, [isAuthenticated, navigate]);

  const handleGitHubLogin = () => {
    window.location.assign(api.oauthGithubUrl());
  };

  return (
    <div className="min-h-screen bg-canvas flex flex-col items-center justify-center px-4">
      <div className="w-full max-w-sm rounded-lg border border-border bg-panel p-8 shadow-[0_1px_2px_rgba(0,0,0,0.05)]">
        <div className="flex flex-col items-center text-center">
          <ShipyardLogo className="h-11 w-11 mb-5" />
          <h1 className="text-xl font-semibold tracking-tight text-foreground">
            Sign in to Shipyard
          </h1>
          <p className="mt-2 text-sm text-muted">
            Use your authorized GitHub account to access the deployment control plane.
          </p>
        </div>

        <button
          type="button"
          onClick={handleGitHubLogin}
          className="mt-6 w-full inline-flex items-center justify-center gap-2 rounded-md bg-foreground px-4 py-2.5 text-sm font-medium text-panel hover:opacity-90 transition-opacity cursor-pointer"
        >
          <Github className="h-4 w-4" />
          <span>Continue with GitHub</span>
        </button>

        <div className="mt-6 pt-5 border-t border-border text-center">
          <Link to="/" className="text-xs text-muted hover:text-foreground">
            Back to home
          </Link>
        </div>
      </div>
    </div>
  );
}
