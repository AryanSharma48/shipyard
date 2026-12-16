import { useEffect, useRef, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { useParams } from '@tanstack/react-router';
import { ExternalLink, RotateCcw } from 'lucide-react';
import { toast } from 'sonner';
import { Skeleton } from '@/components/common/skeleton';
import { StatusBadge } from '@/components/common/status-badge';
import { LogViewer, rawContentToLogLines } from '@/components/logs/log-viewer';
import { useBuildLogs } from '@/hooks/use-build-logs';
import { queryKeys } from '@/lib/queryKeys';
import { cn, formatRelativeTime, safeHttpUrl, shortSha } from '@/lib/utils';
import { api, type Deployment } from '@/services/api';

const ACTIVE_STATUSES = new Set(['queued', 'deploying', 'verifying', 'rolling_back', 'rollingback']);

export function ProjectDeploymentsPage() {
  const { projectId } = useParams({ strict: false }) as { projectId: string };
  const queryClient = useQueryClient();
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [confirmRollbackId, setConfirmRollbackId] = useState<string | null>(null);

  const deploymentsQuery = useQuery({
    queryKey: queryKeys.deployments.list(projectId),
    queryFn: () => api.listProjectDeployments(projectId),
    refetchInterval: (query) => {
      const list = query.state.data;
      if (!list) return false;
      const hasActive = list.some((d) => ACTIVE_STATUSES.has(d.status.toLowerCase()));
      return hasActive ? 5000 : false;
    },
  });

  const deployments = deploymentsQuery.data ?? [];
  const prevStatusesRef = useRef<Map<string, string>>(new Map());

  // Notify via Sonner when a polled deployment reaches a terminal state
  useEffect(() => {
    const prev = prevStatusesRef.current;
    if (prev.size > 0) {
      for (const dep of deployments) {
        const previousStatus = prev.get(dep.id);
        if (!previousStatus || previousStatus === dep.status) continue;
        const normalized = dep.status.toLowerCase();
        if (normalized === 'healthy') {
          toast.success(`Deployment ${shortSha(dep.commit_sha)} is now Healthy.`);
        } else if (normalized === 'failed') {
          toast.error(`Deployment ${shortSha(dep.commit_sha)} failed.`);
        } else if (normalized === 'rolledback' || normalized === 'rolled_back') {
          toast.info(`Deployment ${shortSha(dep.commit_sha)} was rolled back.`);
        }
      }
    }
    const next = new Map<string, string>();
    for (const dep of deployments) {
      next.set(dep.id, dep.status);
    }
    prevStatusesRef.current = next;
  }, [deployments]);

  const selected: Deployment | undefined =
    deployments.find((d) => d.id === selectedId) ?? deployments[0];

  const selectedStatus = selected?.status.toLowerCase();
  const isSelectedActive = Boolean(selectedStatus && ACTIVE_STATUSES.has(selectedStatus));
  const canRollback = selectedStatus === 'superseded' || selectedStatus === 'failed';

  const logsQuery = useBuildLogs(selected?.build_id, isSelectedActive);

  const rollbackMutation = useMutation({
    mutationFn: api.rollbackDeployment,
    onSuccess: (result, requestedId) => {
      queryClient.invalidateQueries({ queryKey: queryKeys.deployments.list(projectId) });
      setConfirmRollbackId(null);
      setSelectedId(result.id);
      const status = result.status.toLowerCase();
      if (result.id !== requestedId) {
        if (status === 'healthy') {
          toast.success(`Rolled back to ${shortSha(result.commit_sha)}.`);
        } else {
          toast.error(
            result.failure_reason ? `Rollback failed: ${result.failure_reason}` : 'Rollback failed.',
          );
        }
      } else {
        toast.success('Rollback executed.');
      }
    },
    onError: (err: { response?: { data?: { error?: string } } }) => {
      toast.error(err.response?.data?.error ?? 'Rollback failed.');
    },
  });

  if (deploymentsQuery.isLoading) {
    return (
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-5">
        <div className="lg:col-span-5 space-y-2.5">
          {[1, 2, 3].map((i) => (
            <div key={i} className="rounded-lg border border-border bg-panel p-4 space-y-3">
              <Skeleton className="h-4 w-24" />
              <Skeleton className="h-3.5 w-40" />
            </div>
          ))}
        </div>
        <div className="lg:col-span-7 rounded-lg border border-border bg-panel p-6 space-y-4">
          <Skeleton className="h-5 w-32" />
          <Skeleton className="h-24 w-full" />
          <Skeleton className="h-48 w-full" />
        </div>
      </div>
    );
  }

  if (deployments.length === 0) {
    return (
      <div className="rounded-lg border border-border bg-panel p-10 text-center space-y-2">
        <p className="text-sm font-medium text-foreground">No deployments yet</p>
        <p className="text-xs text-muted max-w-md mx-auto">
          Push a commit to your repository&apos;s default branch (with GitHub webhook configured) to
          trigger an automated CodeBuild and ECS Fargate Spot deployment.
        </p>
      </div>
    );
  }

  return (
    <div className="grid grid-cols-1 lg:grid-cols-12 gap-6 items-start">
      {/* Left panel: Deployment list */}
      <div className="lg:col-span-5 rounded-lg border border-border bg-panel overflow-hidden">
        <div className="px-4 py-3 border-b border-border text-xs font-semibold uppercase tracking-wider text-muted">
          Releases ({deployments.length})
        </div>
        <div className="divide-y divide-border">
          {deployments.map((dep) => {
            const isSelected = selected?.id === dep.id;
            return (
              <button
                key={dep.id}
                type="button"
                onClick={() => {
                  setSelectedId(dep.id);
                  setConfirmRollbackId(null);
                }}
                className={cn(
                  'w-full text-left px-4 py-3.5 flex items-center justify-between gap-3 cursor-pointer',
                  isSelected ? 'bg-canvas' : 'hover:bg-canvas/50',
                )}
              >
                <div className="min-w-0 space-y-1">
                  <div className="flex items-center gap-2">
                    <StatusBadge status={dep.status} />
                    <span className="text-xs font-mono text-foreground">
                      {dep.commit_sha.slice(0, 7)}
                    </span>
                  </div>
                  <p className="text-xs text-muted font-mono truncate">
                    {dep.environment} · {dep.target_type}
                  </p>
                </div>
                <span className="text-xs text-muted shrink-0">
                  {formatRelativeTime(dep.created_at)}
                </span>
              </button>
            );
          })}
        </div>
      </div>

      {/* Right panel: Selected deployment detail */}
      {selected && (
        <div className="lg:col-span-7 rounded-lg border border-border bg-panel p-6 shadow-[0_1px_2px_rgba(0,0,0,0.05)] space-y-5">
          <div className="flex flex-wrap items-center justify-between gap-3 pb-4 border-b border-border">
            <div className="space-y-1">
              <div className="flex items-center gap-2.5">
                <StatusBadge status={selected.status} />
                <span className="font-mono text-sm font-medium text-foreground">
                  {selected.commit_sha.slice(0, 12)}
                </span>
              </div>
              <p className="text-xs text-muted">
                Created {formatRelativeTime(selected.created_at)} · {selected.environment}
              </p>
            </div>

            {canRollback && (
              <div className="flex items-center gap-2">
                {confirmRollbackId === selected.id ? (
                  <>
                    <button
                      type="button"
                      onClick={() => setConfirmRollbackId(null)}
                      className="rounded-md border border-border px-2.5 py-1.5 text-xs text-muted hover:text-foreground cursor-pointer"
                    >
                      Cancel
                    </button>
                    <button
                      type="button"
                      disabled={rollbackMutation.isPending}
                      onClick={() => rollbackMutation.mutate(selected.id)}
                      className="rounded-md bg-status-failed px-3 py-1.5 text-xs font-medium text-white hover:opacity-90 disabled:opacity-50 cursor-pointer"
                    >
                      {rollbackMutation.isPending ? 'Rolling back...' : 'Confirm Rollback'}
                    </button>
                  </>
                ) : (
                  <button
                    type="button"
                    onClick={() => setConfirmRollbackId(selected.id)}
                    className="inline-flex items-center gap-1.5 rounded-md border border-border bg-panel px-3 py-1.5 text-xs font-medium text-foreground hover:border-foreground/40 cursor-pointer"
                  >
                    <RotateCcw className="h-3.5 w-3.5" />
                    <span>
                      {selectedStatus === 'superseded' ? 'Rollback to this release' : 'Rollback'}
                    </span>
                  </button>
                )}
              </div>
            )}
          </div>

          {selected.failure_reason && (
            <div className="rounded-md border border-status-failed/30 bg-status-failed/5 p-3 text-xs text-status-failed font-mono">
              {selected.failure_reason}
            </div>
          )}

          <dl className="grid grid-cols-2 gap-4 text-xs">
            <div>
              <dt className="text-muted">Deployment ID</dt>
              <dd className="mt-0.5 font-mono text-foreground truncate">{selected.id}</dd>
            </div>
            <div>
              <dt className="text-muted">Runtime Target</dt>
              <dd className="mt-0.5 font-mono text-foreground">{selected.target_type}</dd>
            </div>
            {selected.target_url && (
              <div className="col-span-2">
                <dt className="text-muted">Target URL</dt>
                <dd className="mt-0.5">
                  {safeHttpUrl(selected.target_url) ? (
                    <a
                      href={safeHttpUrl(selected.target_url)}
                      target="_blank"
                      rel="noreferrer"
                      className="inline-flex items-center gap-1 font-mono text-foreground underline"
                    >
                      <span>{selected.target_url}</span>
                      <ExternalLink className="h-3 w-3" />
                    </a>
                  ) : (
                    <span className="font-mono text-foreground">{selected.target_url}</span>
                  )}
                </dd>
              </div>
            )}
          </dl>

          {/* Linked Build Logs */}
          <LogViewer
            title="Build Logs"
            subtitle={
              selected.build_id
                ? `${logsQuery.data?.is_live ? 'CloudWatch · Live' : 'Build'} · ${shortSha(selected.commit_sha)}`
                : undefined
            }
            lines={rawContentToLogLines(logsQuery.data?.content ?? '')}
            truncated={logsQuery.data?.truncated ?? false}
            isLoading={Boolean(selected.build_id) && logsQuery.isLoading}
            isLive={Boolean(logsQuery.data?.is_live)}
            emptyMessage={
              !selected.build_id
                ? 'No build attached to this deployment.'
                : isSelectedActive
                  ? 'Waiting for build logs to start streaming...'
                  : 'No build log output recorded yet.'
            }
            downloadFilename={`shipyard-deploy-${shortSha(selected.commit_sha)}.log`}
          />
        </div>
      )}
    </div>
  );
}
