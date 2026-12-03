import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import { Ghost404Svg } from '@/components/common/ghost-404-svg';
import { useAuthStore } from '@/lib/store/auth.store';

export function NotFoundPage() {
  const isAuthenticated = useAuthStore((s) => s.isAuthenticated);
  const [showInfo, setShowInfo] = useState(false);

  return (
    <div className="min-h-screen bg-canvas text-foreground flex flex-col items-center justify-center px-6 py-16 text-center">
      <div className="flex items-center justify-center gap-4 sm:gap-6">
        <span className="text-7xl sm:text-8xl font-bold leading-none text-foreground/65 select-none">
          4
        </span>
        <Ghost404Svg className="h-32 sm:h-40 w-auto" />
        <span className="text-7xl sm:text-8xl font-bold leading-none text-foreground/65 select-none">
          4
        </span>
      </div>

      <h1 className="mt-8 font-sans font-bold text-3xl sm:text-4xl tracking-[-0.03em] text-foreground">
        Boo! Page missing!
      </h1>
      <p className="mt-3 text-base text-muted">
        Whoops! This page must be a ghost - it&apos;s not here!
      </p>

      <Link
        to={isAuthenticated ? '/dashboard' : '/'}
        className="mt-10 inline-flex items-center rounded-md bg-accent px-5 py-2.5 text-sm font-medium text-white hover:bg-accent-hover transition-opacity"
      >
        Find shelter
      </Link>

      <button
        type="button"
        onClick={() => setShowInfo((prev) => !prev)}
        className="mt-6 text-xs text-muted underline underline-offset-4 hover:text-foreground cursor-pointer"
      >
        What means 404?
      </button>

      {showInfo && (
        <p className="mt-3 max-w-md text-xs text-muted leading-relaxed">
          HTTP 404 Not Found means the requested route does not exist on this Shipyard instance.
        </p>
      )}
    </div>
  );
}
