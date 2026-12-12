import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import { useAuthStore } from '@/lib/store/auth.store';

export type StatusCode = 403 | 500 | 503;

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
  onRetry?: () => void;
}

/** Shared full-page status view matching the 404 ghost aesthetic for 403, 500, and 503. */
export function StatusPage({ code, onRetry }: StatusPageProps) {
  const isAuthenticated = useAuthStore((s) => s.isAuthenticated);
  const [showInfo, setShowInfo] = useState(false);

  const config = STATUS_PAGES[code];
  const homePath = isAuthenticated ? '/dashboard' : '/';

  const handleRetry = () => {
    if (onRetry) {
      onRetry();
      return;
    }
    window.location.assign(homePath);
  };

  return (
    <div className="min-h-screen bg-canvas text-foreground flex flex-col items-center justify-center px-6 py-16 text-center">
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

      <h1 className="mt-8 font-sans font-bold text-3xl sm:text-4xl tracking-[-0.03em] text-foreground">
        {config.title}
      </h1>
      <p className="mt-3 max-w-md text-base text-muted">{config.subtitle}</p>

      <div className="mt-10 flex flex-wrap items-center justify-center gap-3">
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
      </div>

      <button
        type="button"
        onClick={() => setShowInfo((prev) => !prev)}
        className="mt-6 text-xs text-muted underline underline-offset-4 hover:text-foreground cursor-pointer"
      >
        What means {code}?
      </button>

      {showInfo && (
        <p className="mt-3 max-w-md text-xs text-muted leading-relaxed">{config.explanation}</p>
      )}
    </div>
  );
}
