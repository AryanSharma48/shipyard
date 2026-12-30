import type { ProjectTelemetrySummary, UsageResponse } from '@/services/api';

export function ComputeUsageBar({
  usage,
  label = 'Monthly Compute Hours',
  compact = false,
  showWakesInline = false,
}: {
  usage: UsageResponse;
  label?: string;
  compact?: boolean;
  showWakesInline?: boolean;
}) {
  const pct = usage.usage_percent;
  const barColor =
    pct !== null && pct >= 100
      ? 'bg-status-failed'
      : pct !== null && pct >= 80
        ? 'bg-status-queued'
        : 'bg-foreground';

  return (
    <div className="space-y-2">
      <div className="flex flex-wrap items-end justify-between gap-2">
        <div>
          <p className="text-[11px] uppercase tracking-wider text-muted">{label}</p>
          <p
            className={`mt-0.5 font-mono font-semibold tabular-nums text-foreground ${
              compact ? 'text-lg' : 'text-2xl'
            }`}
          >
            {(usage.fargate_seconds_used / 3600).toFixed(2)}h
            <span className="text-sm font-normal text-muted">
              {usage.monthly_fargate_seconds_limit !== null
                ? ` / ${(usage.monthly_fargate_seconds_limit / 3600).toFixed(0)}h${
                    compact && pct !== null ? ` (${pct.toFixed(0)}%)` : ''
                  }`
                : ' / Uncapped'}
            </span>
          </p>
        </div>
        {showWakesInline ? (
          <span className="font-mono text-xs tabular-nums text-muted">
            {usage.wake_count} wake{usage.wake_count === 1 ? '' : 's'} · {usage.active_tasks} active
          </span>
        ) : (
          pct !== null && (
            <span className="font-mono text-xs tabular-nums text-muted">{pct.toFixed(0)}%</span>
          )
        )}
      </div>
      {pct !== null && (
        <div className="h-1.5 w-full overflow-hidden rounded-full bg-border">
          <div
            className={`h-full rounded-full transition-all ${barColor}`}
            style={{ width: `${Math.min(100, Math.max(0, pct))}%` }}
          />
        </div>
      )}
    </div>
  );
}

export function EdgeMetricsGrid({
  summary,
  compact = false,
}: {
  summary?: ProjectTelemetrySummary | null;
  compact?: boolean;
}) {
  const items = [
    ['Requests (24h)', summary ? summary.request_count.toLocaleString() : '—'],
    ['Cache Hit Rate', summary ? `${summary.cache_hit_rate.toFixed(1)}%` : '—'],
    ['Error Rate', summary ? `${summary.error_rate.toFixed(1)}%` : '—'],
    ['Avg Latency', summary ? `${Math.round(summary.avg_latency_ms)} ms` : '—'],
  ] as const;

  if (compact) {
    return (
      <div className="grid grid-cols-2 gap-2 pt-0.5 text-xs sm:grid-cols-4">
        {items.map(([label, value]) => (
          <div key={label}>
            <span className="text-muted">{label}: </span>
            <span className="font-mono font-medium tabular-nums text-foreground">{value}</span>
          </div>
        ))}
      </div>
    );
  }

  return (
    <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
      {items.map(([label, value]) => (
        <div key={label} className="rounded-control border border-border bg-canvas p-3">
          <p className="text-[11px] uppercase tracking-wider text-muted">{label}</p>
          <p className="mt-1 font-mono text-base font-semibold tabular-nums text-foreground">
            {value}
          </p>
        </div>
      ))}
    </div>
  );
}
