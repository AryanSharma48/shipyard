import { cn } from '@/lib/utils';

interface ShipyardLogoProps {
  className?: string;
  variant?: 'tile' | 'mark';
}

/**
 * Exact vector mark from assets/logos/shipyard-logo-r1-01-dark-mono.svg.
 * - `tile`: rounded dark obsidian tile with white vessel mark (default)
 * - `mark`: transparent background using `currentColor`
 */
export function ShipyardLogo({ className, variant = 'tile' }: ShipyardLogoProps) {
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      viewBox="0 0 1024 1024"
      fill="none"
      aria-hidden="true"
      className={cn('h-7 w-7 shrink-0', variant === 'tile' && 'rounded-md', className)}
    >
      {variant === 'tile' && <rect width="1024" height="1024" fill="#0D0D0F" />}
      <polygon
        points="262,438 514,278 514,437 262,562"
        fill={variant === 'tile' ? '#FFFFFF' : 'currentColor'}
      />
      <polygon
        points="178,637 844,307 666,762 222,762"
        fill={variant === 'tile' ? '#FFFFFF' : 'currentColor'}
      />
    </svg>
  );
}
