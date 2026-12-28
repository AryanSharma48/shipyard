import { cn } from '@/lib/utils';

interface StatusBadgeProps {
  status: string;
  className?: string;
}

const STATUS_STYLE: Record<string, { dot: string; label: string }> = {
  healthy: { dot: 'bg-status-healthy', label: 'Healthy' },
  succeeded: { dot: 'bg-status-healthy', label: 'Succeeded' },
  passed: { dot: 'bg-status-healthy', label: 'Passed' },
  error: { dot: 'bg-status-failed', label: 'Error' },
  building: { dot: 'bg-status-building', label: 'Building' },
  deploying: { dot: 'bg-status-deploying', label: 'Deploying' },
  verifying: { dot: 'bg-status-deploying', label: 'Verifying' },
  queued: { dot: 'bg-status-queued', label: 'Queued' },
  superseded: { dot: 'bg-status-queued', label: 'Superseded' },
  cancelled: { dot: 'bg-status-queued', label: 'Cancelled' },
  failed: { dot: 'bg-status-failed', label: 'Failed' },
  rolling_back: { dot: 'bg-status-rolled-back', label: 'Rolling Back' },
  rollingback: { dot: 'bg-status-rolled-back', label: 'Rolling Back' },
  rolled_back: { dot: 'bg-status-rolled-back', label: 'Rolled Back' },
  rolledback: { dot: 'bg-status-rolled-back', label: 'Rolled Back' },
  pending: { dot: 'bg-status-queued', label: 'Pending' },
  approved: { dot: 'bg-status-healthy', label: 'Approved' },
  rejected: { dot: 'bg-status-failed', label: 'Rejected' },
};

export function StatusBadge({ status, className }: StatusBadgeProps) {
  const key = status.toLowerCase();
  const meta = STATUS_STYLE[key] ?? { dot: 'bg-status-queued', label: status };

  return (
    <span
      className={cn(
        'inline-flex items-center gap-1.5 rounded-full border border-border-strong bg-panel px-2.5 py-0.5 text-xs font-medium text-foreground',
        className,
      )}
    >
      <span className={cn('h-1.5 w-1.5 rounded-full shrink-0', meta.dot)} />
      <span>{meta.label}</span>
    </span>
  );
}
