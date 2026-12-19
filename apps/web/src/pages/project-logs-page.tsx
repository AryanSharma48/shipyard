import { useMemo, useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { useParams } from '@tanstack/react-router';
import { LogViewer, type LogLineItem } from '@/components/logs/log-viewer';
import { Alert } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { Select } from '@/components/ui/input';
import { Panel } from '@/components/ui/panel';
import { queryKeys } from '@/lib/queryKeys';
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
      <Panel className="flex flex-wrap items-center justify-between gap-3 px-4 py-3 text-xs">
        <div className="flex flex-wrap items-center gap-3 text-muted">
          <span className="font-medium text-foreground">CloudWatch Runtime Logs</span>
          {data?.log_group && (
            <span className="font-mono">
              {data.log_group} / {data.stream_prefix}
            </span>
          )}
        </div>

        <div className="flex items-center gap-2">
          <Select
            value={environment}
            onChange={(e) => setEnvironment(e.target.value)}
            aria-label="Log environment"
          >
            <option value="production">production</option>
            <option value="staging">staging</option>
          </Select>

          <Button
            variant={autoTail ? 'primary' : 'secondary'}
            size="sm"
            aria-pressed={autoTail}
            data-state={autoTail ? 'on' : 'off'}
            onClick={() => setAutoTail((prev) => !prev)}
          >
            {autoTail ? 'Auto-tail: On (5s)' : 'Auto-tail: Off'}
          </Button>

          <Button
            variant="secondary"
            size="sm"
            onClick={() => logsQuery.refetch()}
            disabled={logsQuery.isFetching}
            aria-busy={logsQuery.isFetching}
          >
            Refresh
          </Button>
        </div>
      </Panel>

      {data && !data.configured && (
        <Alert variant="info">
          AWS CloudWatch credentials (
          <span className="font-mono text-foreground">AWS_ACCESS_KEY_ID</span> /{' '}
          <span className="font-mono text-foreground">AWS_SECRET_ACCESS_KEY</span>) are not
          configured on this control plane instance. Runtime container logs are streamed from
          CloudWatch in AWS mode.
        </Alert>
      )}

      {logsQuery.isError ? (
        <Alert
          variant="danger"
          className="flex flex-col justify-between gap-3 p-4 sm:flex-row sm:items-center"
        >
          <p>Failed to fetch runtime logs from CloudWatch.</p>
          <Button variant="secondary" size="sm" onClick={() => logsQuery.refetch()}>
            Retry
          </Button>
        </Alert>
      ) : (
        <LogViewer
          title="Container Output"
          subtitle={environment}
          lines={lines}
          isLoading={logsQuery.isLoading}
          isLive={autoTail}
          emptyMessage="No runtime log events found. ECS Fargate Spot services scale to zero after 15 minutes of inactivity. Open your app URL to wake the container."
          downloadFilename={`shipyard-runtime-${environment}.log`}
        />
      )}
    </div>
  );
}
