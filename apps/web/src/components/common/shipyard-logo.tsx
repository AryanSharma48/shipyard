import { cn } from '@/lib/utils';

interface ShipyardLogoProps {
  className?: string;
  variant?: 'tile' | 'mark';
}

/**
 * Exact vector mark from assets/logos/shipyard-logo-r1-01-dark-mono.svg.
 * - `tile`: rounded solid tile with transparent vessel cutout using `currentColor` (default)
 * - `mark`: transparent background using `currentColor`
 */
export function ShipyardLogo({ className, variant = 'tile' }: ShipyardLogoProps) {
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      viewBox="0 0 1024 1024"
      fill="none"
      aria-hidden="true"
      className={cn('h-7 w-7 shrink-0', variant === 'tile' && 'rounded-md text-foreground', className)}
    >
      {variant === 'tile' ? (
        <path
          fillRule="evenodd"
          clipRule="evenodd"
          d="M0 0H1024V1024H0Z M262 438L514 278V437L262 562Z M178 637L844 307L666 762H222Z"
          fill="currentColor"
        />
      ) : (
        <>
          <polygon points="262,438 514,278 514,437 262,562" fill="currentColor" />
          <polygon points="178,637 844,307 666,762 222,762" fill="currentColor" />
        </>
      )}
    </svg>
  );
}
