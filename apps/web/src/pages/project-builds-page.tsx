import { useEffect, useRef, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, useParams } from '@tanstack/react-router';
import {
  AlertCircle,
  CheckCircle2,
  Copy,
  ExternalLink,
  GitBranch,
  GitCommit,
  Hammer,
  Loader2,
  Play,
} from 'lucide-react';
import { toast } from 'sonner';
import { Skeleton } from '@/components/common/skeleton';
import { StatusBadge } from '@/components/common/status-badge';
import { LogViewer, rawContentToLogLines } from '@/components/logs/log-viewer';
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

  // Tracks incremental line cursor for the currently viewed live build so 5s polls only fetch deltas.
  const liveCursorRef = useRef<{
    buildId: string;
    content: string;
    offset: number;
    isLive: boolean;
  } | null>(null);

  const buildLogsQuery = useQuery({
    queryKey: queryKeys.builds.logs(selected?.id ?? ''),
    queryFn: async () => {
      const id = selected!.id;
      const cursor = liveCursorRef.current;
      const useOffset =
        isSelectedActive && cursor && cursor.buildId === id && cursor.isLive ? cursor.offset : 0;

      const res = await api.getBuildLogs(id, useOffset);

      if (res.is_live) {
        const mergedContent =
          useOffset > 0 && cursor
            ? res.content
              ? cursor.content
                ? `${cursor.content}\n${res.content}`
                : res.content
              : cursor.content
            : res.content;
        liveCursorRef.current = {
          buildId: id,
          content: mergedContent,
          offset: res.next_offset ?? useOffset,
          isLive: true,
        };
        return { ...res, content: mergedContent };
      }

      // Build just transitioned to finished while we were tailing: fetch full archived snapshot once.
      const finalLog = useOffset > 0 ? await api.getBuildLogs(id, 0) : res;
      liveCursorRef.current = {
        buildId: id,
        content: finalLog.content,
        offset: finalLog.next_offset ?? 0,
        isLive: false,
      };
      return finalLog;
    },
    enabled: Boolean(selected?.id),
    refetchInterval: () => (isSelectedActive ? 5000 : false),
  });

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
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-5">
        <div className="lg:col-span-5 space-y-2">
          {BUILD_SKELETONS.map((i) => (
            <div key={i} className="h-20 rounded-lg border border-border bg-panel p-4 space-y-2.5">
              <Skeleton className="h-4 w-24" />
              <Skeleton className="h-3 w-36" />
            </div>
          ))}
        </div>
        <Skeleton className="lg:col-span-7 h-96 rounded-lg border border-border" />
      </div>
    );
  }

  if (buildsQuery.isError) {
    return (
      <div className="rounded-lg border border-border bg-panel p-6 text-sm text-status-failed">
        Failed to load builds for this project.
      </div>
    );
  }

  if (builds.length === 0) {
    return (
      <div className="rounded-lg border border-border bg-panel p-10 text-center space-y-4">
        <div className="mx-auto flex h-10 w-10 items-center justify-center rounded-md border border-border bg-canvas text-muted">
          <Hammer className="h-5 w-5" />
        </div>
        <div className="space-y-1">
          <p className="text-sm font-medium text-foreground">No builds yet</p>
          <p className="text-xs text-muted max-w-md mx-auto">
            Push to your project&apos;s default branch or trigger a manual build to produce an
            immutable OCI image in Amazon ECR.
          </p>
        </div>
        <button
          type="button"
          onClick={() => triggerBuildMutation.mutate()}
          disabled={triggerBuildMutation.isPending}
          className="inline-flex items-center gap-1.5 rounded-md bg-accent px-3.5 py-2 text-xs font-medium text-white hover:opacity-90 disabled:opacity-50 cursor-pointer"
        >
          <Play className="h-3.5 w-3.5" />
          <span>{triggerBuildMutation.isPending ? 'Queueing...' : 'Trigger Build'}</span>
        </button>
      </div>
    );
  }

  const duration = isSelectedActive
    ? formatDuration(selected?.started_at ?? selected?.created_at, now)
    : formatDuration(selected?.started_at, selected?.finished_at);
  const logLines = rawContentToLogLines(buildLogsQuery.data?.content ?? '');

  return (
    <div className="grid grid-cols-1 lg:grid-cols-12 gap-5 items-start">
      {/* Left: Build history list */}
      <div className="lg:col-span-5 space-y-2">
        <div className="flex items-center justify-between px-1 pb-1">
          <span className="text-xs font-medium text-muted">
            {builds.length} {builds.length === 1 ? 'build' : 'builds'}
          </span>
          <button
            type="button"
            onClick={() => triggerBuildMutation.mutate()}
            disabled={triggerBuildMutation.isPending}
            className="inline-flex items-center gap-1 text-xs font-medium text-accent hover:underline disabled:opacity-50 cursor-pointer"
          >
            <Play className="h-3 w-3" />
            <span>{triggerBuildMutation.isPending ? 'Queueing...' : 'Trigger build'}</span>
          </button>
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
              onClick={() => setSelectedId(b.id)}
              className={cn(
                'w-full text-left rounded-lg border p-3.5 cursor-pointer transition-colors duration-150',
                isSelected
                  ? 'border-foreground bg-panel shadow-[0_1px_2px_rgba(0,0,0,0.05)]'
                  : 'border-border bg-panel/70 hover:bg-panel hover:border-foreground/30',
              )}
            >
              <div className="flex items-center justify-between gap-2">
                <StatusBadge status={b.status} />
                <span className={cn('text-xs text-muted', isActive && 'font-mono tabular-nums')}>
                  {timeLabel}
                </span>
              </div>
              <div className="mt-2.5 flex items-center justify-between gap-2 text-xs">
                <span className="inline-flex items-center gap-1.5 font-mono text-foreground">
                  <GitCommit className="h-3.5 w-3.5 text-muted" />
                  {shortSha(b.commit_sha)}
                </span>
                <span className="inline-flex items-center gap-1 font-mono text-muted">
                  <GitBranch className="h-3 w-3" />
                  {b.branch}
                </span>
              </div>
            </button>
          );
        })}
      </div>

      {/* Right: Build detail & PostgreSQL build logs */}
      {selected && (
        <div className="lg:col-span-7 space-y-4">
          <div className="rounded-lg border border-border bg-panel p-5 space-y-4">
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div className="space-y-1">
                <div className="flex items-center gap-2">
                  <StatusBadge status={selected.status} />
                  {duration && (
                    <span className="text-xs font-mono tabular-nums text-muted">{duration}</span>
                  )}
                </div>
                <p className="text-xs text-muted font-mono">Build {selected.id}</p>
              </div>
            </div>

            {selected.failure_reason && (
              <div className="rounded-md border border-red-200 bg-red-50 px-3.5 py-2.5 flex items-start gap-2.5 text-xs text-red-800">
                <AlertCircle className="h-4 w-4 shrink-0 mt-0.5 text-status-failed" />
                <p className="leading-relaxed">{selected.failure_reason}</p>
              </div>
            )}

            <dl className="grid grid-cols-1 sm:grid-cols-2 gap-3 text-xs border-t border-border pt-4">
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
                  <span className="font-mono text-foreground truncate">
                    {selected.image_digest ?? 'Pending build completion'}
                  </span>
                  {selected.image_digest && (
                    <button
                      type="button"
                      onClick={() => {
                        navigator.clipboard.writeText(selected.image_digest!);
                        toast.success('Image digest copied.');
                      }}
                      className="text-muted hover:text-foreground cursor-pointer shrink-0"
                      title="Copy digest"
                    >
                      <Copy className="h-3.5 w-3.5" />
                    </button>
                  )}
                </dd>
              </div>
            </dl>
          </div>

          {isSelectedSucceeded && linkedDeployStatus === 'healthy' && liveUrl && (
            <div className="rounded-lg border border-status-healthy/30 bg-status-healthy/5 p-4 flex flex-col sm:flex-row sm:items-center justify-between gap-3">
              <div className="min-w-0 space-y-1">
                <div className="flex items-center gap-2">
                  <CheckCircle2 className="h-4 w-4 text-status-healthy shrink-0" />
                  <span className="text-sm font-semibold text-foreground">
                    Deployment Live &amp; Healthy
                  </span>
                </div>
                <a
                  href={liveUrl}
                  target="_blank"
                  rel="noreferrer"
                  className="block text-xs font-mono text-accent hover:underline truncate"
                >
                  {liveUrl}
                </a>
              </div>
              <div className="flex items-center gap-2 shrink-0">
                <button
                  type="button"
                  onClick={() => {
                    navigator.clipboard.writeText(liveUrl);
                    toast.success('Live URL copied.');
                  }}
                  className="inline-flex items-center gap-1.5 rounded-md border border-border bg-panel px-3 py-1.5 text-xs font-medium text-foreground hover:border-foreground/40 cursor-pointer"
                >
                  <Copy className="h-3.5 w-3.5 text-muted" />
                  <span>Copy URL</span>
                </button>
                <a
                  href={liveUrl}
                  target="_blank"
                  rel="noreferrer"
                  className="inline-flex items-center gap-1.5 rounded-md bg-accent px-3 py-1.5 text-xs font-medium text-white hover:bg-accent-hover"
                >
                  <span>Open App</span>
                  <ExternalLink className="h-3.5 w-3.5" />
                </a>
              </div>
            </div>
          )}

          {isSelectedSucceeded &&
            (!linkedDeployment || ACTIVE_DEPLOY_STATUSES.has(linkedDeployStatus)) && (
              <div className="rounded-lg border border-border bg-panel p-4 flex flex-col sm:flex-row sm:items-center justify-between gap-3">
                <div className="flex items-center gap-2.5 min-w-0">
                  <Loader2 className="h-4 w-4 animate-spin text-accent shrink-0" />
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
                </div>
                <Link
                  to="/projects/$projectId"
                  params={{ projectId }}
                  className="text-xs font-medium text-accent hover:underline shrink-0"
                >
                  View Deployments
                </Link>
              </div>
            )}

          {isSelectedSucceeded &&
            linkedDeployment &&
            (linkedDeployStatus === 'failed' ||
              linkedDeployStatus === 'rolled_back' ||
              linkedDeployStatus === 'rolledback') && (
              <div className="rounded-lg border border-red-200 bg-red-50 p-4 flex items-start justify-between gap-3 text-xs text-red-800">
                <div className="flex items-start gap-2.5 min-w-0">
                  <AlertCircle className="h-4 w-4 shrink-0 mt-0.5 text-status-failed" />
                  <div className="space-y-1">
                    <div className="flex items-center gap-2">
                      <span className="font-semibold">Deployment did not become healthy</span>
                      <StatusBadge status={linkedDeployment.status} />
                    </div>
                    {linkedDeployment.failure_reason && (
                      <p className="leading-relaxed">{linkedDeployment.failure_reason}</p>
                    )}
                  </div>
                </div>
                <Link
                  to="/projects/$projectId"
                  params={{ projectId }}
                  className="font-medium underline shrink-0"
                >
                  Details
                </Link>
              </div>
            )}

          <LogViewer
            title="Build Logs"
            subtitle={`${buildLogsQuery.data?.is_live ? 'CloudWatch · Live' : 'PostgreSQL'} · ${shortSha(selected.commit_sha)}`}
            lines={logLines}
            truncated={buildLogsQuery.data?.truncated ?? false}
            isLoading={buildLogsQuery.isLoading}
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
