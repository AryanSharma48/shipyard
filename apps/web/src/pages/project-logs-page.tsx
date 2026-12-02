import { useMemo, useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { useParams } from '@tanstack/react-router';
import { Cloud, Info, RefreshCw } from 'lucide-react';
import { LogViewer, type LogLineItem } from '@/components/logs/log-viewer';
import { queryKeys } from '@/lib/queryKeys';
import { cn } from '@/lib/utils';
import { api } from '@/services/api';

function formatLogTimestamp(ms: number): string {
  if (!ms) return '';
  const date = new Date(ms);
  return date.toISOString().replace('T', ' ').slice(0, 23);
}

export function ProjectLogsPage() {
  const { projectId } = useParams({ strict: false }) as { projectId: string };
  const [environment, setEnvironment] = useState('production');
  const [autoTail, setAutoTail] = useState(false);

  const logsQuery = useQuery({
    queryKey: queryKeys.runtimeLogs.list(projectId, environment),
    queryFn: () => api.getProjectRuntimeLogs(projectId, { environment, limit: 200 }),
    refetchInterval: autoTail ? 5000 : false,
  });

  const data = logsQuery.data;

  const lines: LogLineItem[] = useMemo(() => {
    if (!data?.events) return [];
    return data.events.map((ev, idx) => ({
      id: ev.event_id ?? `cw-${ev.timestamp}-${idx}`,
      timestamp: formatLogTimestamp(ev.timestamp),
      text: ev.message,
    }));
  }, [data]);

  return (
    <div className="space-y-4">
      {/* Info bar */}
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-border bg-panel px-4 py-3 text-xs">
        <div className="flex flex-wrap items-center gap-3 text-muted">
          <span className="inline-flex items-center gap-1.5 font-medium text-foreground">
            <Cloud className="h-3.5 w-3.5 text-muted" />
            CloudWatch Runtime Logs
          </span>
          {data?.log_group && (
            <span className="font-mono">
              {data.log_group} / {data.stream_prefix}
            </span>
          )}
        </div>

        <div className="flex items-center gap-2">
          <select
            value={environment}
            onChange={(e) => setEnvironment(e.target.value)}
            aria-label="Log environment"
            className="rounded border border-border bg-canvas px-2.5 py-1 text-xs font-medium text-foreground focus:outline-none focus:border-foreground/40"
          >
            <option value="production">production</option>
            <option value="staging">staging</option>
          </select>

          <button
            type="button"
            onClick={() => setAutoTail((prev) => !prev)}
            className={cn(
              'rounded border px-2.5 py-1 text-xs font-medium cursor-pointer',
              autoTail
                ? 'border-accent bg-accent text-white'
                : 'border-border bg-panel text-foreground hover:border-foreground/30',
            )}
          >
            {autoTail ? 'Auto-tail: On (5s)' : 'Auto-tail: Off'}
          </button>

          <button
            type="button"
            onClick={() => logsQuery.refetch()}
            disabled={logsQuery.isFetching}
            className="inline-flex items-center gap-1.5 rounded border border-border bg-panel px-2.5 py-1 text-xs font-medium text-foreground hover:border-foreground/30 disabled:opacity-50 cursor-pointer"
          >
            <RefreshCw className={cn('h-3.5 w-3.5', logsQuery.isFetching && 'animate-spin')} />
            <span>Refresh</span>
          </button>
        </div>
      </div>

      {/* Unconfigured AWS banner */}
      {data && !data.configured && (
        <div className="flex items-start gap-2.5 rounded-lg border border-border bg-panel px-4 py-3 text-xs text-muted">
          <Info className="h-4 w-4 shrink-0 mt-0.5 text-foreground" />
          <p className="leading-relaxed">
            AWS CloudWatch credentials (<span className="font-mono text-foreground">AWS_ACCESS_KEY_ID</span> /{' '}
            <span className="font-mono text-foreground">AWS_SECRET_ACCESS_KEY</span>) are not configured on
            this control plane instance. Runtime container logs are streamed from CloudWatch in AWS mode.
          </p>
        </div>
      )}

      {logsQuery.isError ? (
        <div className="rounded-lg border border-border bg-panel p-6 text-sm text-status-failed">
          Failed to fetch runtime logs from CloudWatch.
        </div>
      ) : (
        <LogViewer
          title="Container Output"
          subtitle={environment}
          lines={lines}
          isLoading={logsQuery.isLoading}
          emptyMessage="No runtime log events found. ECS Fargate Spot services scale to zero after 15 minutes of inactivity. Open your app URL to wake the container."
          downloadFilename={`shipyard-runtime-${environment}.log`}
          maxHeightClass="max-h-[580px]"
        />
      )}
    </div>
  );
}
