import { useEffect, useRef, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { useParams } from '@tanstack/react-router';
import { toast } from 'sonner';
import { Skeleton } from '@/components/common/skeleton';
import { StatusBadge } from '@/components/common/status-badge';
import { Alert } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { Panel } from '@/components/ui/panel';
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
  const canRollback = selectedStatus === 'superseded' || selectedStatus === 'failed';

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

  const triggerBuildMutation = useMutation({
    mutationFn: () => api.triggerProjectBuild(projectId),
    onSuccess: (created) => {
      toast.success(`Build queued for ${created.branch} @ ${shortSha(created.commit_sha)}`);
      queryClient.invalidateQueries({ queryKey: queryKeys.deployments.list(projectId) });
      queryClient.invalidateQueries({ queryKey: queryKeys.builds.list(projectId) });
    },
    onError: (err: Error) => {
      toast.error(err.message || 'Failed to trigger build.');
    },
  });

  if (deploymentsQuery.isLoading) {
    return (
      <div className="grid grid-cols-1 items-start gap-5 lg:grid-cols-12">
        <div className="space-y-2.5 lg:col-span-5">
          {[1, 2, 3].map((i) => (
            <Panel key={i} className="space-y-3 p-4">
              <Skeleton className="h-4 w-24" />
              <Skeleton className="h-3.5 w-40" />
            </Panel>
          ))}
        </div>
        <Panel className="space-y-4 p-6 lg:col-span-7">
          <Skeleton className="h-5 w-32" />
          <Skeleton className="h-24 w-full" />
        </Panel>
      </div>
    );
  }

  if (deploymentsQuery.isError) {
    return (
      <Alert
        variant="danger"
        className="flex flex-col justify-between gap-3 p-4 sm:flex-row sm:items-center"
      >
        <p>Failed to load deployments for this project.</p>
        <Button variant="secondary" size="sm" onClick={() => deploymentsQuery.refetch()}>
          Retry
        </Button>
      </Alert>
    );
  }

  if (deployments.length === 0) {
    return (
      <Panel className="space-y-4 p-10 text-center">
        <div className="space-y-2">
          <p className="text-sm font-medium text-foreground">No deployments yet</p>
          <p className="mx-auto max-w-md text-xs text-muted">
            Push a commit to your repository&apos;s default branch (with GitHub webhook configured)
            or trigger a manual build to start a CodeBuild and ECS Fargate Spot deployment.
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

  return (
    <div className="grid grid-cols-1 items-start gap-6 lg:grid-cols-12">
      <Panel className="overflow-hidden lg:col-span-5">
        <div className="border-b border-border px-4 py-3 text-xs font-semibold text-muted">
          Releases ({deployments.length})
        </div>
        <div className="divide-y divide-border">
          {deployments.map((dep) => {
            const isSelected = selected?.id === dep.id;
            return (
              <button
                key={dep.id}
                type="button"
                aria-pressed={isSelected}
                data-state={isSelected ? 'selected' : undefined}
                onClick={() => {
                  setSelectedId(dep.id);
                  setConfirmRollbackId(null);
                }}
                className={cn(
                  'flex w-full items-center justify-between gap-3 px-4 py-3.5 text-left transition-colors duration-150',
                  isSelected ? 'bg-canvas' : 'hover:bg-canvas/50',
                )}
              >
                <span className="min-w-0 space-y-1">
                  <span className="flex items-center gap-2">
                    <StatusBadge status={dep.status} />
                    <span className="font-mono text-xs text-foreground">
                      {dep.commit_sha.slice(0, 7)}
                    </span>
                  </span>
                  <span className="block truncate font-mono text-xs text-muted">
                    {dep.environment} · {dep.target_type}
                  </span>
                </span>
                <span className="shrink-0 text-xs tabular-nums text-muted">
                  {formatRelativeTime(dep.created_at)}
                </span>
              </button>
            );
          })}
        </div>
      </Panel>

      {selected && (
        <Panel className="space-y-5 p-6 lg:col-span-7">
          <div className="flex flex-wrap items-center justify-between gap-3 border-b border-border pb-4">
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
                    <Button
                      variant="secondary"
                      size="sm"
                      onClick={() => setConfirmRollbackId(null)}
                    >
                      Cancel
                    </Button>
                    <Button
                      variant="danger"
                      size="sm"
                      disabled={rollbackMutation.isPending}
                      aria-busy={rollbackMutation.isPending}
                      onClick={() => rollbackMutation.mutate(selected.id)}
                    >
                      {rollbackMutation.isPending ? 'Rolling back...' : 'Confirm Rollback'}
                    </Button>
                  </>
                ) : (
                  <Button
                    variant="secondary"
                    size="sm"
                    onClick={() => setConfirmRollbackId(selected.id)}
                  >
                    {selectedStatus === 'superseded' ? 'Rollback to this release' : 'Rollback'}
                  </Button>
                )}
              </div>
            )}
          </div>

          {selected.failure_reason && (
            <Alert variant="danger" className="font-mono">
              {selected.failure_reason}
            </Alert>
          )}

          <dl className="grid grid-cols-2 gap-4 text-xs">
            <div>
              <dt className="text-muted">Deployment ID</dt>
              <dd className="mt-0.5 truncate font-mono text-foreground">{selected.id}</dd>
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
                      className="font-mono text-foreground underline underline-offset-2"
                    >
                      {selected.target_url}
                    </a>
                  ) : (
                    <span className="font-mono text-foreground">{selected.target_url}</span>
                  )}
                </dd>
              </div>
            )}
          </dl>
        </Panel>
      )}
    </div>
  );
}
