import { useEffect } from 'react';
import { Link, useNavigate } from '@tanstack/react-router';
import { Github } from 'lucide-react';
import { toast } from 'sonner';
import { ShipyardLogo } from '@/components/common/shipyard-logo';
import { hasValidSession, useAuthStore } from '@/lib/store/auth.store';
import { parseRepoInput, safeRedirectPath } from '@/lib/utils';
import { api } from '@/services/api';

const POST_LOGIN_REDIRECT_KEY = 'shipyard_post_login_redirect';
const REQUEST_ACCESS_INTENT_KEY = 'shipyard_request_access_intent';

function resolvePostLoginTarget(): string | null {
  const params = new URLSearchParams(window.location.search);
  const rawRepoUrl = params.get('repo_url')?.trim();
  if (rawRepoUrl) {
    const parsed = parseRepoInput(rawRepoUrl);
    if (parsed) {
      const canonical = `https://github.com/${parsed.owner}/${parsed.repo}`;
      return `/projects/new?repo_url=${encodeURIComponent(canonical)}`;
    }
  }
  return safeRedirectPath(params.get('redirect'));
}

const ERROR_MESSAGES: Record<string, string> = {
  forbidden: 'Your GitHub account is not authorized for this Shipyard instance.',
  access_denied: 'GitHub authorization was cancelled.',
};

export function LoginPage() {
  const navigate = useNavigate();
  const isAuthenticated = useAuthStore((s) => s.isAuthenticated);

  useEffect(() => {
    const target = resolvePostLoginTarget();
    if (target) {
      sessionStorage.setItem(POST_LOGIN_REDIRECT_KEY, target);
    }

    if (isAuthenticated && hasValidSession()) {
      const saved = sessionStorage.getItem(POST_LOGIN_REDIRECT_KEY);
      if (saved) sessionStorage.removeItem(POST_LOGIN_REDIRECT_KEY);
      navigate({ href: safeRedirectPath(saved) ?? '/dashboard', replace: true });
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
    sessionStorage.removeItem(REQUEST_ACCESS_INTENT_KEY);
    const target = resolvePostLoginTarget();
    if (target) {
      sessionStorage.setItem(POST_LOGIN_REDIRECT_KEY, target);
    }
    window.location.assign(api.oauthGithubUrl());
  };

  const handleRequestAccess = () => {
    sessionStorage.setItem(REQUEST_ACCESS_INTENT_KEY, '1');
    window.location.assign(api.oauthGithubUrl());
  };

  return (
    <div className="min-h-screen bg-panel flex flex-col items-center justify-center px-4">
      <div className="w-full max-w-sm border border-border bg-panel p-8">
        <div className="flex flex-col items-center text-center">
          <ShipyardLogo className="h-10 w-10 mb-5" />
          <h1 className="font-serif font-light text-3xl tracking-[-0.02em] text-foreground">
            Sign in to <span className="italic">Shipyard</span>
          </h1>
          <p className="mt-2.5 text-sm text-muted leading-relaxed">
            Connect with your GitHub account to deploy and manage your services.
          </p>
        </div>

        <button
          type="button"
          onClick={handleGitHubLogin}
          className="mt-7 w-full inline-flex items-center justify-center gap-2 border border-foreground bg-foreground px-4 py-2.5 text-sm font-medium text-panel hover:opacity-90 transition-opacity cursor-pointer"
        >
          <Github className="h-4 w-4" />
          <span>Continue with GitHub</span>
        </button>

        <button
          type="button"
          onClick={handleRequestAccess}
          className="mt-2.5 w-full inline-flex items-center justify-center border border-border bg-panel px-4 py-2.5 text-sm font-medium text-foreground hover:border-foreground/40 transition-colors cursor-pointer"
        >
          Request access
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
