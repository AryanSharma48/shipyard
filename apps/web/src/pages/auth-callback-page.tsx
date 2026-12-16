import { useEffect, useRef, useState } from 'react';
import { useNavigate } from '@tanstack/react-router';
import { toast } from 'sonner';
import { ShipyardLogo } from '@/components/common/shipyard-logo';
import { useAuthStore } from '@/lib/store/auth.store';
import { safeRedirectPath } from '@/lib/utils';
import { api } from '@/services/api';

const POST_LOGIN_REDIRECT_KEY = 'shipyard_post_login_redirect';
const REQUEST_ACCESS_INTENT_KEY = 'shipyard_request_access_intent';
const ALREADY_APPROVED_REDIRECT_SECONDS = 5;

export function AuthCallbackPage() {
  const navigate = useNavigate();
  const { setCredentials, clearCredentials } = useAuthStore();
  const exchangedRef = useRef(false);
  const [alreadyApproved, setAlreadyApproved] = useState<{
    username?: string;
    target: string;
  } | null>(null);
  const [secondsLeft, setSecondsLeft] = useState(ALREADY_APPROVED_REDIRECT_SECONDS);

  useEffect(() => {
    if (exchangedRef.current) return;
    exchangedRef.current = true;

    const searchParams = new URLSearchParams(window.location.search);
    const code = searchParams.get('code');

    // Clear code from browser URL immediately
    window.history.replaceState(null, '', '/auth/callback');

    if (!code) {
      sessionStorage.removeItem(REQUEST_ACCESS_INTENT_KEY);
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
        const target = safeRedirectPath(saved) ?? '/dashboard';

        const cameFromRequestAccess = sessionStorage.getItem(REQUEST_ACCESS_INTENT_KEY) === '1';
        sessionStorage.removeItem(REQUEST_ACCESS_INTENT_KEY);

        if (cameFromRequestAccess) {
          setAlreadyApproved({ username: user.username, target });
          return;
        }

        navigate({ href: target, replace: true });
      })
      .catch(() => {
        sessionStorage.removeItem(REQUEST_ACCESS_INTENT_KEY);
        clearCredentials();
        toast.error('Could not complete GitHub sign-in. Please try again.');
        navigate({ to: '/login', replace: true });
      });
  }, [clearCredentials, navigate, setCredentials]);

  useEffect(() => {
    if (!alreadyApproved) return;
    if (secondsLeft <= 0) {
      navigate({ href: alreadyApproved.target, replace: true });
      return;
    }
    const timer = window.setTimeout(() => {
      setSecondsLeft((s) => s - 1);
    }, 1000);
    return () => window.clearTimeout(timer);
  }, [alreadyApproved, secondsLeft, navigate]);

  if (alreadyApproved) {
    return (
      <div className="min-h-screen bg-white text-neutral-900 flex flex-col items-center justify-center px-6 py-16 text-center">
        <img
          src="/images/status/ghost-already-approved.png"
          alt="Happy ghost welcoming you aboard"
          className="h-40 sm:h-48 w-auto select-none"
        />
        <h1 className="mt-8 font-sans font-bold text-3xl sm:text-4xl tracking-[-0.03em] text-neutral-900">
          You already have access!
        </h1>
        <p className="mt-3 max-w-md text-base text-neutral-600">
          {alreadyApproved.username
            ? `Welcome back, @${alreadyApproved.username}. Redirecting you to the dashboard in ${secondsLeft}s...`
            : `Redirecting you to the dashboard in ${secondsLeft}s...`}
        </p>
        <button
          type="button"
          onClick={() => navigate({ href: alreadyApproved.target, replace: true })}
          className="mt-8 inline-flex items-center rounded-md bg-accent px-5 py-2.5 text-sm font-medium text-white hover:bg-accent-hover transition-opacity cursor-pointer"
        >
          Go to dashboard now
        </button>
      </div>
    );
  }

  return (
    <div className="min-h-screen bg-canvas flex flex-col items-center justify-center gap-4">
      <ShipyardLogo className="h-10 w-10" />
      <p className="text-sm text-muted">Completing GitHub sign-in...</p>
    </div>
  );
}
