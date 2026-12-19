import type { HTMLAttributes, ReactNode } from 'react';
import { cn } from '@/lib/utils';

export type AlertVariant = 'info' | 'success' | 'warning' | 'danger';

const ALERT_STYLES: Record<AlertVariant, string> = {
  info: 'border-border bg-panel text-foreground',
  success: 'border-success-border bg-success-surface text-success-ink',
  warning: 'border-warning-border bg-warning-surface text-warning-ink',
  danger: 'border-danger-border bg-danger-surface text-danger-ink',
};

export interface AlertProps extends HTMLAttributes<HTMLDivElement> {
  variant?: AlertVariant;
  children: ReactNode;
}

export function Alert({ variant = 'info', className, role, ...props }: AlertProps) {
  const defaultRole = variant === 'danger' || variant === 'warning' ? 'alert' : undefined;
  return (
    <div
      role={role ?? defaultRole}
      className={cn(
        'rounded-card border px-4 py-3 text-xs leading-relaxed',
        ALERT_STYLES[variant],
        className,
      )}
      {...props}
    />
  );
}
