import { useEffect, useState } from 'react';
import { Link } from '@tanstack/react-router';
import { toast } from 'sonner';
import { useAuthStore } from '@/lib/store/auth.store';
import { api } from '@/services/api';

export type StatusCode = 403 | 500 | 503;
export type ForbiddenReason = 'not_allowed';
export type AccessRequestPageStatus = 'pending';

const REQUEST_ACCESS_INTENT_KEY = 'shipyard_request_access_intent';

interface StatusPageConfig {
  leadingDigit: string;
  trailingDigit: string;
  imageSrc: string;
  imageAlt: string;
  title: string;
  subtitle: string;
  actionLabel: string;
  actionType: 'link' | 'retry';
  showHomeSecondary?: boolean;
  explanation: string;
}

const STATUS_PAGES: Record<StatusCode, StatusPageConfig> = {
  403: {
    leadingDigit: '4',
    trailingDigit: '3',
    imageSrc: '/images/status/ghost-403.png',
    imageAlt: 'Ghost guarding a padlock',
    title: 'Whoa! No entry!',
    subtitle: "This ghost is guarding the dock - you don't have permission to view this resource.",
    actionLabel: 'Back to dashboard',
    actionType: 'link',
    explanation:
      "HTTP 403 Forbidden means your account is signed in, but doesn't own or have access to this project or route.",
  },
  500: {
    leadingDigit: '5',
    trailingDigit: '0',
    imageSrc: '/images/status/ghost-500.png',
    imageAlt: 'Ghost holding a sparking power cable',
    title: 'Sparks in the hull!',
    subtitle: 'Something broke on our end while handling your request.',
    actionLabel: 'Try again',
    actionType: 'retry',
    showHomeSecondary: true,
    explanation:
      'HTTP 500 Internal Server Error means the Shipyard API or UI hit an unexpected error before it could finish your request.',
  },
  503: {
    leadingDigit: '5',
    trailingDigit: '3',
    imageSrc: '/images/status/ghost-503.png',
    imageAlt: 'Ghost in a hard hat holding a wrench',
    title: 'Docked for repairs!',
    subtitle: 'The Shipyard API is temporarily unreachable or undergoing maintenance.',
    actionLabel: 'Retry connection',
    actionType: 'retry',
    explanation:
      'HTTP 503 Service Unavailable means the server is currently offline, restarting, or overloaded. Try again in a moment.',
  },
};

export interface StatusPageProps {
  code: StatusCode;
  reason?: ForbiddenReason;
  username?: string;
  requestToken?: string;
  requestStatus?: AccessRequestPageStatus;
  onRetry?: () => void;
}

/** Shared full-page status view matching the 404 ghost aesthetic for 403, 500, and 503. */
export function StatusPage({
  code,
  reason,
  username,
  requestToken,
  requestStatus,
  onRetry,
}: StatusPageProps) {
  const isAuthenticated = useAuthStore((s) => s.isAuthenticated);
  const [showInfo, setShowInfo] = useState(false);
  const [verifiedToken, setVerifiedToken] = useState<string | null>(requestToken ?? null);
  const [showRequestForm, setShowRequestForm] = useState(false);
  const [note, setNote] = useState('');
  const [isSubmitting, setIsSubmitting] = useState(false);
  const [submitted, setSubmitted] = useState(requestStatus === 'pending');

  // Clear any request-access login intent flag once landed on a status page.
  useEffect(() => {
    sessionStorage.removeItem(REQUEST_ACCESS_INTENT_KEY);
  }, []);

  // Keep verified token in state and strip it from browser URL history.
  useEffect(() => {
    if (!requestToken) return;
    setVerifiedToken(requestToken);
    const params = new URLSearchParams(window.location.search);
    if (params.has('request_token')) {
      params.delete('request_token');
      const next = params.toString();
      window.history.replaceState(
        null,
        '',
        next ? `${window.location.pathname}?${next}` : window.location.pathname,
      );
    }
  }, [requestToken]);

  const config = STATUS_PAGES[code];
  const homePath = isAuthenticated ? '/dashboard' : '/';
  const isNotAllowed = code === 403 && reason === 'not_allowed';
  const cleanUser = username?.trim();

  const title = isNotAllowed
    ? submitted
      ? 'Request sent!'
      : 'Private dock! Access restricted.'
    : config.title;
  const subtitle = isNotAllowed
    ? submitted
      ? cleanUser
        ? `Your access request for @${cleanUser} is in — hang tight and wait for approval from the admin.`
        : 'Your access request is in — hang tight and wait for approval from the admin.'
      : cleanUser
        ? `GitHub account @${cleanUser} isn't on the allowed list for this Shipyard instance.`
        : "Your GitHub account isn't on the allowed list for this Shipyard instance."
    : config.subtitle;
  const explanation = isNotAllowed
    ? 'This Shipyard instance is currently invite-only and restricted to approved GitHub accounts. Request access and the instance owner can approve your username.'
    : config.explanation;

  const handleRequestAccessClick = () => {
    if (verifiedToken) {
      setShowRequestForm(true);
      return;
    }
    // No verified token yet — authenticate via GitHub so we detect the real username.
    window.location.assign(api.oauthGithubUrl());
  };

  const handleSubmitRequest = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!verifiedToken) {
      window.location.assign(api.oauthGithubUrl());
      return;
    }
    setIsSubmitting(true);
    try {
      await api.submitAccessRequest(verifiedToken, note);
      setVerifiedToken(null);
      setShowRequestForm(false);
      setSubmitted(true);
      toast.success('Access request submitted.');
    } catch {
      setVerifiedToken(null);
      setShowRequestForm(false);
      toast.error('Your GitHub verification expired. Click Request access to verify again.');
    } finally {
      setIsSubmitting(false);
    }
  };

  const handleRetry = () => {
    if (onRetry) {
      onRetry();
      return;
    }
    window.location.assign(homePath);
  };

  const isRequestSent = isNotAllowed && submitted;

  return (
    <div
      className={`min-h-screen flex flex-col items-center justify-center px-6 py-16 text-center ${
        isRequestSent ? 'bg-white text-neutral-900' : 'bg-canvas text-foreground'
      }`}
    >
      {isRequestSent ? (
        <img
          src="/images/status/ghost-request-sent.png"
          alt="Happy ghost celebrating your sent access request"
          className="h-40 sm:h-48 w-auto select-none"
        />
      ) : (
        <div className="flex items-center justify-center gap-4 sm:gap-6">
          <span className="text-7xl sm:text-8xl font-bold leading-none text-foreground/65 select-none">
            {config.leadingDigit}
          </span>
          <img
            src={config.imageSrc}
            alt={config.imageAlt}
            className="h-36 sm:h-44 w-auto select-none"
          />
          <span className="text-7xl sm:text-8xl font-bold leading-none text-foreground/65 select-none">
            {config.trailingDigit}
          </span>
        </div>
      )}

      <h1
        className={`mt-8 font-sans font-bold text-3xl sm:text-4xl tracking-[-0.03em] ${
          isRequestSent ? 'text-neutral-900' : 'text-foreground'
        }`}
      >
        {title}
      </h1>
      <p className={`mt-3 max-w-md text-base ${isRequestSent ? 'text-neutral-600' : 'text-muted'}`}>
        {subtitle}
      </p>

      {isNotAllowed && showRequestForm && !submitted ? (
        <form
          onSubmit={handleSubmitRequest}
          className="mt-8 w-full max-w-sm rounded-lg border border-border bg-panel p-5 text-left space-y-3"
        >
          <div className="text-xs text-muted">
            Requesting access as{' '}
            <span className="font-mono font-medium text-foreground">
              {cleanUser ? `@${cleanUser}` : 'your verified GitHub account'}
            </span>
          </div>
          <textarea
            value={note}
            onChange={(e) => setNote(e.target.value)}
            maxLength={500}
            rows={2}
            placeholder="Optional note (e.g. what you'd like to deploy)"
            className="w-full rounded-md border border-border bg-canvas px-3 py-2 text-sm text-foreground placeholder:text-muted focus:outline-none focus:border-foreground/40"
          />
          <div className="flex items-center justify-end gap-2">
            <button
              type="button"
              onClick={() => setShowRequestForm(false)}
              className="rounded-md border border-border bg-panel px-3 py-2 text-xs font-medium text-muted hover:text-foreground cursor-pointer"
            >
              Cancel
            </button>
            <button
              type="submit"
              disabled={isSubmitting}
              className="rounded-md bg-accent px-4 py-2 text-sm font-medium text-white hover:bg-accent-hover disabled:opacity-60 transition-opacity cursor-pointer"
            >
              {isSubmitting ? 'Submitting...' : 'Submit request'}
            </button>
          </div>
        </form>
      ) : (
        <div className="mt-10 flex flex-wrap items-center justify-center gap-3">
          {isNotAllowed ? (
            submitted ? (
              <>
                <Link
                  to="/"
                  className="inline-flex items-center rounded-md bg-accent px-5 py-2.5 text-sm font-medium text-white hover:bg-accent-hover transition-opacity"
                >
                  Back to home
                </Link>
                <Link
                  to="/login"
                  className="inline-flex items-center rounded-md border border-border bg-panel px-4 py-2.5 text-sm font-medium text-foreground hover:border-foreground/30 transition-colors"
                >
                  Try another account
                </Link>
              </>
            ) : (
              <>
                <button
                  type="button"
                  onClick={handleRequestAccessClick}
                  className="inline-flex items-center rounded-md bg-accent px-6 py-3 text-base font-medium text-white hover:bg-accent-hover transition-opacity cursor-pointer"
                >
                  Request access
                </button>
                <Link
                  to="/login"
                  className="inline-flex items-center rounded-md border border-border bg-panel px-4 py-3 text-sm font-medium text-foreground hover:border-foreground/30 transition-colors"
                >
                  Try another account
                </Link>
              </>
            )
          ) : (
            <>
              {config.actionType === 'link' ? (
                <Link
                  to={homePath}
                  className="inline-flex items-center rounded-md bg-accent px-5 py-2.5 text-sm font-medium text-white hover:bg-accent-hover transition-opacity"
                >
                  {isAuthenticated ? config.actionLabel : 'Go home'}
                </Link>
              ) : (
                <button
                  type="button"
                  onClick={handleRetry}
                  className="inline-flex items-center rounded-md bg-accent px-5 py-2.5 text-sm font-medium text-white hover:bg-accent-hover transition-opacity cursor-pointer"
                >
                  {config.actionLabel}
                </button>
              )}

              {config.showHomeSecondary && (
                <Link
                  to={homePath}
                  className="inline-flex items-center rounded-md border border-border bg-panel px-4 py-2.5 text-sm font-medium text-foreground hover:border-foreground/30 transition-colors"
                >
                  {isAuthenticated ? 'Back to dashboard' : 'Go home'}
                </Link>
              )}
            </>
          )}
        </div>
      )}

      {!isRequestSent && (
        <>
          <button
            type="button"
            onClick={() => setShowInfo((prev) => !prev)}
            className="mt-6 text-xs text-muted underline underline-offset-4 hover:text-foreground cursor-pointer"
          >
            What means {code}?
          </button>

          {showInfo && (
            <p className="mt-3 max-w-md text-xs text-muted leading-relaxed">{explanation}</p>
          )}
        </>
      )}
    </div>
  );
}
