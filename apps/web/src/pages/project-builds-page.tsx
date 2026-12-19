import { useEffect, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, useParams } from '@tanstack/react-router';
import { toast } from 'sonner';
import { Skeleton } from '@/components/common/skeleton';
import { StatusBadge } from '@/components/common/status-badge';
import { LogViewer, rawContentToLogLines } from '@/components/logs/log-viewer';
import { Alert } from '@/components/ui/alert';
import { Button, buttonVariants } from '@/components/ui/button';
import { Panel } from '@/components/ui/panel';
import { useBuildLogs } from '@/hooks/use-build-logs';
import { queryKeys } from '@/lib/queryKeys';
import { cn, formatRelativeTime, shortSha } from '@/lib/utils';
import { api, type Build } from '@/services/api';

const ACTIVE_BUILD_STATUSES = new Set(['queued', 'building']);
const ACTIVE_DEPLOY_STATUSES = new Set([
  'queued',
  'deploying',
  'verifying',
  'rolling_back',
  'rollingback',
]);
const BUILD_SKELETONS = [1, 2, 3];

export function formatDuration(
  start?: string | null,
  end?: string | number | null,
): string | null {
  if (!start || end == null) return null;
  const endMs = typeof end === 'number' ? end : new Date(end).getTime();
  const diffSec = Math.max(0, Math.floor((endMs - new Date(start).getTime()) / 1000));
  if (diffSec < 60) return `${diffSec}s`;
  const mins = Math.floor(diffSec / 60);
  const secs = diffSec % 60;
  return `${mins}m ${secs}s`;
}

export function ProjectBuildsPage() {
  const { projectId } = useParams({ strict: false }) as { projectId: string };
  const queryClient = useQueryClient();
  const [selectedId, setSelectedId] = useState<string | null>(null);

  const projectQuery = useQuery({
    queryKey: queryKeys.projects.detail(projectId),
    queryFn: () => api.getProject(projectId),
    enabled: Boolean(projectId),
  });

  const buildsQuery = useQuery({
    queryKey: queryKeys.builds.list(projectId),
    queryFn: () => api.listProjectBuilds(projectId),
    refetchInterval: (query) => {
      const items = query.state.data ?? [];
      return items.some((b) => ACTIVE_BUILD_STATUSES.has(b.status.toLowerCase())) ? 5000 : false;
    },
  });

  const builds = buildsQuery.data ?? [];
  const hasActiveBuild = builds.some((b) => ACTIVE_BUILD_STATUSES.has(b.status.toLowerCase()));
  const selected: Build | undefined = builds.find((b) => b.id === selectedId) ?? builds[0];
  const isSelectedSucceeded = selected?.status.toLowerCase() === 'succeeded';

  const deploymentsQuery = useQuery({
    queryKey: queryKeys.deployments.list(projectId),
    queryFn: () => api.listProjectDeployments(projectId),
    enabled: Boolean(projectId),
    refetchInterval: (query) => {
      const list = query.state.data ?? [];
      if (list.some((d) => ACTIVE_DEPLOY_STATUSES.has(d.status.toLowerCase()))) return 5000;
      if (selected && selected.status.toLowerCase() === 'succeeded') {
        const linked = list.find((d) => d.build_id === selected.id);
        if (!linked) return 5000;
      }
      return false;
    },
  });

  const linkedDeployment = selected
    ? (deploymentsQuery.data ?? []).find((d) => d.build_id === selected.id)
    : undefined;
  const linkedDeployStatus = linkedDeployment?.status.toLowerCase() ?? '';
  const liveUrl = projectQuery.data ? api.appUrl(projectQuery.data.name) : null;
  const [now, setNow] = useState(() => Date.now());

  useEffect(() => {
    if (!hasActiveBuild) return;
    setNow(Date.now());
    const id = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [hasActiveBuild]);

  const isSelectedActive = Boolean(
    selected && ACTIVE_BUILD_STATUSES.has(selected.status.toLowerCase()),
  );

  const buildLogsQuery = useBuildLogs(selected?.id, isSelectedActive);

  const triggerBuildMutation = useMutation({
    mutationFn: () => api.triggerProjectBuild(projectId),
    onSuccess: (created) => {
      toast.success(`Build queued for ${created.branch} @ ${shortSha(created.commit_sha)}`);
      setSelectedId(created.id);
      queryClient.invalidateQueries({ queryKey: queryKeys.builds.list(projectId) });
      queryClient.invalidateQueries({ queryKey: queryKeys.deployments.list(projectId) });
    },
    onError: (err: Error) => {
      toast.error(err.message || 'Failed to trigger build.');
    },
  });

  if (buildsQuery.isLoading) {
    return (
      <div className="grid grid-cols-1 gap-5 lg:grid-cols-12">
        <div className="space-y-2 lg:col-span-5">
          {BUILD_SKELETONS.map((i) => (
            <Panel key={i} className="space-y-2.5 p-4">
              <Skeleton className="h-4 w-24" />
              <Skeleton className="h-3 w-36" />
            </Panel>
          ))}
        </div>
        <Panel className="h-96 lg:col-span-7">
          <Skeleton className="h-full w-full" />
        </Panel>
      </div>
    );
  }

  if (buildsQuery.isError) {
    return (
      <Alert
        variant="danger"
        className="flex flex-col justify-between gap-3 p-4 sm:flex-row sm:items-center"
      >
        <p>Failed to load builds for this project.</p>
        <Button variant="secondary" size="sm" onClick={() => buildsQuery.refetch()}>
          Retry
        </Button>
      </Alert>
    );
  }

  if (builds.length === 0) {
    return (
      <Panel className="space-y-4 p-10 text-center">
        <div className="space-y-2">
          <p className="text-sm font-medium text-foreground">No builds yet</p>
          <p className="mx-auto max-w-md text-xs text-muted">
            Push to your project&apos;s default branch or trigger a manual build to produce an
            immutable OCI image in Amazon ECR.
          </p>
        </div>
        <Button
          variant="primary"
          size="sm"
          onClick={() => triggerBuildMutation.mutate()}
          disabled={triggerBuildMutation.isPending}
          aria-busy={triggerBuildMutation.isPending}
        >
          {triggerBuildMutation.isPending ? 'Queueing...' : 'Trigger Build'}
        </Button>
      </Panel>
    );
  }

  const duration = isSelectedActive
    ? formatDuration(selected?.started_at ?? selected?.created_at, now)
    : formatDuration(selected?.started_at, selected?.finished_at);
  const logLines = rawContentToLogLines(buildLogsQuery.data?.content ?? '');

  return (
    <div className="grid grid-cols-1 items-start gap-5 lg:grid-cols-12">
      <div className="space-y-2 lg:col-span-5">
        <div className="flex items-center justify-between px-1 pb-1">
          <span className="text-xs font-medium text-muted">
            {builds.length} {builds.length === 1 ? 'build' : 'builds'}
          </span>
          <Button
            variant="ghost"
            size="sm"
            className="px-2 py-1"
            onClick={() => triggerBuildMutation.mutate()}
            disabled={triggerBuildMutation.isPending}
            aria-busy={triggerBuildMutation.isPending}
          >
            {triggerBuildMutation.isPending ? 'Queueing...' : 'Trigger build'}
          </Button>
        </div>

        {builds.map((b) => {
          const isSelected = selected?.id === b.id;
          const isActive = ACTIVE_BUILD_STATUSES.has(b.status.toLowerCase());
          const timeLabel = isActive
            ? (formatDuration(b.started_at ?? b.created_at, now) ?? '0s')
            : formatRelativeTime(b.created_at);
          return (
            <button
              key={b.id}
              type="button"
              aria-pressed={isSelected}
              data-state={isSelected ? 'selected' : undefined}
              onClick={() => setSelectedId(b.id)}
              className={cn(
                'w-full rounded-card border p-3.5 text-left transition-colors duration-150',
                isSelected
                  ? 'border-border-strong bg-panel shadow-card'
                  : 'border-border bg-panel/70 hover:border-border-strong hover:bg-panel',
              )}
            >
              <span className="flex items-center justify-between gap-2">
                <StatusBadge status={b.status} />
                <span
                  className={cn(
                    'text-xs text-muted',
                    isActive && 'font-mono tabular-nums',
                  )}
                >
                  {timeLabel}
                </span>
              </span>
              <span className="mt-2.5 flex items-center justify-between gap-2 text-xs">
                <span className="font-mono text-foreground">{shortSha(b.commit_sha)}</span>
                <span className="font-mono text-muted">{b.branch}</span>
              </span>
            </button>
          );
        })}
      </div>

      {selected && (
        <div className="space-y-4 lg:col-span-7">
          <Panel className="space-y-4 p-5">
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div className="space-y-1">
                <div className="flex items-center gap-2">
                  <StatusBadge status={selected.status} />
                  {duration && (
                    <span className="font-mono text-xs tabular-nums text-muted">{duration}</span>
                  )}
                </div>
                <p className="font-mono text-xs text-muted">Build {selected.id}</p>
              </div>
            </div>

            {selected.failure_reason && (
              <Alert variant="danger">{selected.failure_reason}</Alert>
            )}

            <dl className="grid grid-cols-1 gap-3 border-t border-border pt-4 text-xs sm:grid-cols-2">
              <div>
                <dt className="text-muted">Commit SHA</dt>
                <dd className="mt-0.5 font-mono text-foreground">{selected.commit_sha}</dd>
              </div>
              <div>
                <dt className="text-muted">Branch</dt>
                <dd className="mt-0.5 font-mono text-foreground">{selected.branch}</dd>
              </div>
              <div className="sm:col-span-2">
                <dt className="text-muted">ECR Image Digest</dt>
                <dd className="mt-0.5 flex items-center gap-2">
                  <span className="truncate font-mono text-foreground">
                    {selected.image_digest ?? 'Pending build completion'}
                  </span>
                  {selected.image_digest && (
                    <Button
                      variant="ghost"
                      size="sm"
                      className="shrink-0 px-2 py-1"
                      onClick={() => {
                        navigator.clipboard.writeText(selected.image_digest!);
                        toast.success('Image digest copied.');
                      }}
                    >
                      Copy
                    </Button>
                  )}
                </dd>
              </div>
            </dl>
          </Panel>

          {isSelectedSucceeded && linkedDeployStatus === 'healthy' && liveUrl && (
            <Alert
              variant="success"
              className="flex flex-col justify-between gap-3 p-4 sm:flex-row sm:items-center"
            >
              <div className="min-w-0 space-y-1">
                <div className="text-sm font-semibold text-foreground">
                  Deployment Live &amp; Healthy
                </div>
                <a
                  href={liveUrl}
                  target="_blank"
                  rel="noreferrer"
                  className="block truncate font-mono text-xs underline underline-offset-2"
                >
                  {liveUrl}
                </a>
              </div>
              <div className="flex shrink-0 items-center gap-2">
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => {
                    navigator.clipboard.writeText(liveUrl);
                    toast.success('Live URL copied.');
                  }}
                >
                  Copy URL
                </Button>
                <a
                  href={liveUrl}
                  target="_blank"
                  rel="noreferrer"
                  className={buttonVariants({ variant: 'secondary', size: 'sm' })}
                >
                  Open App
                </a>
              </div>
            </Alert>
          )}

          {isSelectedSucceeded &&
            (!linkedDeployment || ACTIVE_DEPLOY_STATUSES.has(linkedDeployStatus)) && (
              <Panel className="flex flex-col justify-between gap-3 p-4 sm:flex-row sm:items-center">
                <div className="min-w-0">
                  <div className="flex items-center gap-2">
                    <span className="text-xs font-semibold text-foreground">
                      Deploying to AWS Fargate
                    </span>
                    {linkedDeployment && <StatusBadge status={linkedDeployment.status} />}
                  </div>
                  <p className="text-xs text-muted">
                    Image built — starting container and running health checks. Your live URL will
                    appear here once healthy.
                  </p>
                </div>
                <Link
                  to="/projects/$projectId"
                  params={{ projectId }}
                  className="shrink-0 text-xs font-medium text-accent underline-offset-2 hover:underline"
                >
                  View Deployments
                </Link>
              </Panel>
            )}

          {isSelectedSucceeded &&
            linkedDeployment &&
            (linkedDeployStatus === 'failed' ||
              linkedDeployStatus === 'rolled_back' ||
              linkedDeployStatus === 'rolledback') && (
              <Alert
                variant="danger"
                className="flex items-start justify-between gap-3 p-4"
              >
                <div className="min-w-0 space-y-1">
                  <div className="flex items-center gap-2 font-semibold">
                    <span>Deployment did not become healthy</span>
                    <StatusBadge status={linkedDeployment.status} />
                  </div>
                  {linkedDeployment.failure_reason && (
                    <p className="leading-relaxed">{linkedDeployment.failure_reason}</p>
                  )}
                </div>
                <Link
                  to="/projects/$projectId"
                  params={{ projectId }}
                  className="shrink-0 font-medium underline"
                >
                  Details
                </Link>
              </Alert>
            )}

          <LogViewer
            title="Build Logs"
            subtitle={`${buildLogsQuery.data?.is_live ? 'CloudWatch · Live' : 'PostgreSQL'} · ${shortSha(selected.commit_sha)}`}
            lines={logLines}
            truncated={buildLogsQuery.data?.truncated ?? false}
            isLoading={buildLogsQuery.isLoading}
            isLive={Boolean(buildLogsQuery.data?.is_live)}
            emptyMessage={
              isSelectedActive
                ? 'Waiting for build logs to start streaming...'
                : 'No build logs recorded yet.'
            }
            downloadFilename={`shipyard-build-${shortSha(selected.commit_sha)}.log`}
          />
        </div>
      )}
    </div>
  );
}
