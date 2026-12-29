import { useEffect, useRef, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, useParams } from '@tanstack/react-router';
import { toast } from 'sonner';
import { Skeleton } from '@/components/common/skeleton';
import { StatusBadge } from '@/components/common/status-badge';
import { Alert } from '@/components/ui/alert';
import { Button, buttonVariants } from '@/components/ui/button';
import { Panel } from '@/components/ui/panel';
import { queryKeys } from '@/lib/queryKeys';
import { cn, formatRelativeTime, safeHttpUrl, shortSha } from '@/lib/utils';
import {
  api,
  createManualBuildBatchId,
  isEvalSummary,
  isMonorepoFullstack,
  type BuildTarget,
  type Deployment,
  type EvalSummary,
  type EvalSummaryPayload,
} from '@/services/api';

const ACTIVE_STATUSES = new Set(['queued', 'deploying', 'verifying', 'rolling_back', 'rollingback']);

function evalPercent(rate?: number | null): string | null {
  if (typeof rate !== 'number' || Number.isNaN(rate)) return null;
  return `${Math.round(rate * 100)}%`;
}

function evalDetailPercent(rate?: number | null): string {
  if (typeof rate !== 'number' || Number.isNaN(rate)) return '—';
  return `${(rate * 100).toFixed(1)}%`;
}

function evalPillLabel(dep: Deployment): string {
  if (dep.eval_status === 'error') return 'Eval error';
  const percent = evalPercent(dep.eval_pass_rate);
  if (percent) return `Eval ${percent}`;
  return dep.eval_status === 'failed' ? 'Eval failed' : 'Eval';
}

function evalSummaryError(summary?: EvalSummaryPayload | null): string | null {
  if (summary && typeof summary === 'object' && 'error' in summary) {
    return typeof summary.error === 'string' ? summary.error : 'Eval configuration error';
  }
  return null;
}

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

  const evalDeployments = deployments.filter((dep) => Boolean(dep.eval_status));
  const latestEvalDeployment = evalDeployments[0];
  const latestEvalSummary =
    latestEvalDeployment && isEvalSummary(latestEvalDeployment.eval_summary)
      ? latestEvalDeployment.eval_summary
      : null;
  const evalPassRates = evalDeployments
    .map((dep) => dep.eval_pass_rate)
    .filter((rate): rate is number => typeof rate === 'number' && !Number.isNaN(rate));
  const averageEvalPassRate =
    evalPassRates.length > 0
      ? evalPassRates.reduce((sum, rate) => sum + rate, 0) / evalPassRates.length
      : null;
  const evalRolloutsBlocked = evalDeployments.filter(
    (dep) => dep.eval_status === 'failed' || dep.eval_status === 'error',
  ).length;
  const selectedEvalSummary: EvalSummary | null =
    selected && isEvalSummary(selected.eval_summary) ? selected.eval_summary : null;
  const selectedEvalError = selected ? evalSummaryError(selected.eval_summary) : null;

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

  const projectQuery = useQuery({
    queryKey: queryKeys.projects.detail(projectId),
    queryFn: () => api.getProject(projectId),
    enabled: Boolean(projectId),
  });

  const triggerBuildMutation = useMutation({
    mutationFn: async () => {
      const proj = projectQuery.data;
      const mode = proj?.project_mode ?? 'backend';
      if (mode === 'fullstack') {
        const deliveryId = isMonorepoFullstack(proj) ? createManualBuildBatchId() : undefined;
        const [feRes, beRes] = await Promise.allSettled([
          api.triggerProjectBuild(projectId, {
            target: 'frontend',
            ...(deliveryId ? { delivery_id: deliveryId } : {}),
          }),
          api.triggerProjectBuild(projectId, {
            target: 'backend',
            ...(deliveryId ? { delivery_id: deliveryId } : {}),
          }),
        ]);
        const created = [
          feRes.status === 'fulfilled' ? feRes.value : null,
          beRes.status === 'fulfilled' ? beRes.value : null,
        ].filter((b) => b != null);
        if (created.length === 0) {
          throw new Error('Failed to queue frontend and backend builds.');
        }
        return created[0];
      }
      return api.triggerProjectBuild(projectId, {
        target: mode === 'static' ? 'frontend' : 'backend',
      });
    },
    onSuccess: (created) => {
      toast.success(`Build queued for ${created.branch} @ ${shortSha(created.commit_sha)}`);
      queryClient.invalidateQueries({ queryKey: queryKeys.deployments.list(projectId) });
      queryClient.invalidateQueries({ queryKey: queryKeys.builds.list(projectId) });
    },
    onError: (err: Error) => {
      toast.error(err.message || 'Failed to trigger build.');
    },
  });

  const singleTargetBuildMutation = useMutation({
    mutationFn: (target: BuildTarget) => api.triggerProjectBuild(projectId, { target }),
    onSuccess: (created, target) => {
      toast.success(
        `${target === 'frontend' ? 'Frontend' : 'Backend'} build queued @ ${shortSha(created.commit_sha)}`,
      );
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
            or trigger a manual build to start a build and deployment.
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

  const project = projectQuery.data;
  const isFullstack = project?.project_mode === 'fullstack';
  const healthyDeployment = deployments.find((d) => d.status.toLowerCase() === 'healthy');
  const frontendLiveUrl = project ? api.appUrl(project) : null;
  const backendDirectUrl = project ? api.backendProxyUrl(project) : null;
  const edgeApiLiveUrl = project ? api.edgeApiUrl(project) : null;

  return (
    <div className="space-y-5">
      {isFullstack && project && frontendLiveUrl && backendDirectUrl && edgeApiLiveUrl && (
        <div
          className="grid grid-cols-1 gap-4 md:grid-cols-2"
          aria-label="Full-stack services overview"
        >
          <Panel className="space-y-3 p-4">
            <div className="flex items-start justify-between gap-2">
              <div>
                <p className="text-xs font-semibold text-foreground">Frontend · Static UI</p>
                <p className="text-[11px] text-muted">
                  Cloudflare R2 + Edge
                  {project.frontend_root_dir ? ` · /${project.frontend_root_dir}` : ''}
                </p>
              </div>
              <Button
                variant="secondary"
                size="sm"
                disabled={singleTargetBuildMutation.isPending}
                onClick={() => singleTargetBuildMutation.mutate('frontend')}
              >
                Build Frontend
              </Button>
            </div>
            <div className="space-y-1 text-xs">
              <div className="flex items-center justify-between gap-2 rounded border border-border bg-canvas px-2.5 py-1.5">
                <a
                  href={frontendLiveUrl}
                  target="_blank"
                  rel="noreferrer"
                  className="truncate font-mono text-foreground underline-offset-2 hover:underline"
                >
                  {frontendLiveUrl}
                </a>
                <button
                  type="button"
                  onClick={() => {
                    navigator.clipboard.writeText(frontendLiveUrl);
                    toast.success('Frontend URL copied.');
                  }}
                  className="shrink-0 font-medium text-accent hover:underline"
                >
                  Copy
                </button>
              </div>
              <p className="truncate font-mono text-[11px] text-muted">
                Active bundle: {healthyDeployment?.frontend_deploy_prefix ?? 'Pending frontend build'}
              </p>
            </div>
          </Panel>

          <Panel className="space-y-3 p-4">
            <div className="flex items-start justify-between gap-2">
              <div>
                <p className="text-xs font-semibold text-foreground">Backend · API Container</p>
                <p className="text-[11px] text-muted">
                  AWS ECS Fargate
                  {project.backend_root_dir ? ` · /${project.backend_root_dir}` : ''} · Strip /api:{' '}
                  {project.strip_api_prefix ? 'On' : 'Off'}
                </p>
              </div>
              <Button
                variant="secondary"
                size="sm"
                disabled={singleTargetBuildMutation.isPending}
                onClick={() => singleTargetBuildMutation.mutate('backend')}
              >
                Build Backend
              </Button>
            </div>
            <div className="space-y-1.5 text-xs">
              <div className="flex items-center justify-between gap-2 rounded border border-border bg-canvas px-2.5 py-1.5">
                <span className="truncate font-mono text-foreground" title={backendDirectUrl}>
                  {backendDirectUrl}
                </span>
                <button
                  type="button"
                  onClick={() => {
                    navigator.clipboard.writeText(backendDirectUrl);
                    toast.success('Direct backend curl URL copied.');
                  }}
                  className="shrink-0 font-medium text-accent hover:underline"
                >
                  Copy curl URL
                </button>
              </div>
              <div className="flex items-center justify-between gap-2 text-[11px] text-muted">
                <span className="truncate font-mono" title={edgeApiLiveUrl}>
                  Edge route: {edgeApiLiveUrl}
                </span>
                <button
                  type="button"
                  onClick={() => {
                    navigator.clipboard.writeText(edgeApiLiveUrl);
                    toast.success('Edge /api URL copied.');
                  }}
                  className="shrink-0 font-medium text-accent hover:underline"
                >
                  Copy /api
                </button>
              </div>
            </div>
          </Panel>
        </div>
      )}

      {evalDeployments.length > 0 ? (
        <Panel className="p-4">
          <dl className="grid grid-cols-2 gap-4 sm:grid-cols-4">
            <div>
              <dt className="text-[11px] font-medium text-muted">Latest eval status</dt>
              <dd className="mt-1 flex items-center gap-2 text-xs text-foreground">
                {latestEvalDeployment?.eval_status ? (
                  <StatusBadge status={latestEvalDeployment.eval_status} />
                ) : (
                  '—'
                )}
              </dd>
            </div>
            <div>
              <dt className="text-[11px] font-medium text-muted">Latest pass rate</dt>
              <dd className="mt-1 font-mono text-sm font-medium tabular-nums text-foreground">
                {evalPercent(latestEvalDeployment?.eval_pass_rate) ?? '—'}
                {latestEvalSummary && (
                  <span className="ml-1.5 font-sans text-xs font-normal text-muted">
                    · {latestEvalSummary.passed}/{latestEvalSummary.total}
                  </span>
                )}
              </dd>
            </div>
            <div>
              <dt className="text-[11px] font-medium text-muted">Average pass rate</dt>
              <dd className="mt-1 font-mono text-sm font-medium tabular-nums text-foreground">
                {evalPercent(averageEvalPassRate) ?? '—'}
                <span className="ml-1.5 font-sans text-xs font-normal text-muted">
                  · {evalPassRates.length} {evalPassRates.length === 1 ? 'release' : 'releases'}
                </span>
              </dd>
            </div>
            <div>
              <dt className="text-[11px] font-medium text-muted">Rollouts blocked</dt>
              <dd className="mt-1 font-mono text-sm font-medium tabular-nums text-foreground">
                {evalRolloutsBlocked}
              </dd>
            </div>
          </dl>
        </Panel>
      ) : (
        <Panel className="flex flex-col justify-between gap-3 p-4 sm:flex-row sm:items-center">
          <div className="space-y-0.5">
            <p className="text-xs font-medium text-foreground">
              Eval-gated rollouts are opt-in
            </p>
            <p className="text-xs text-muted">
              Add <code className="font-mono text-foreground">shipyard.eval.json</code> to your
              repository to run HTTP checks on candidate containers before traffic flips.
            </p>
          </div>
          <Link
            to="/evals"
            className={buttonVariants({
              variant: 'secondary',
              size: 'sm',
              className: 'shrink-0',
            })}
          >
            Eval docs
          </Link>
        </Panel>
      )}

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
                  <span className="flex flex-wrap items-center gap-2">
                    <StatusBadge status={dep.status} />
                    <span className="font-mono text-xs text-foreground">
                      {dep.commit_sha.slice(0, 7)}
                    </span>
                    {dep.eval_status && (
                      <span
                        className={cn(
                          'inline-flex items-center rounded-full border px-2 py-0.5 text-[10px] font-medium tabular-nums',
                          dep.eval_status === 'passed'
                            ? 'border-success-border bg-success-surface text-success-ink'
                            : 'border-danger-border bg-danger-surface text-danger-ink',
                        )}
                      >
                        {evalPillLabel(dep)}
                      </span>
                    )}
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
              <dd className="mt-0.5 font-mono text-foreground">
                {!selected.build_id && selected.frontend_deploy_prefix
                  ? 'cloudflare_r2_edge'
                  : selected.target_type}
              </dd>
            </div>
            {selected.frontend_deploy_prefix && (
              <div className="col-span-2">
                <dt className="text-muted">Frontend Static Bundle</dt>
                <dd className="mt-0.5 truncate font-mono text-foreground">
                  {selected.frontend_deploy_prefix}
                </dd>
              </div>
            )}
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

          {selected.eval_status && (
            <section className="space-y-3 border-t border-border pt-4">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <h3 className="text-sm font-semibold text-foreground">Eval gate telemetry</h3>
                  <StatusBadge status={selected.eval_status} />
                </div>
                {selectedEvalSummary && (
                  <p className="text-xs text-muted">
                    {evalDetailPercent(selected.eval_pass_rate)} pass rate ·{' '}
                    {selectedEvalSummary.passed}/{selectedEvalSummary.total} cases · min{' '}
                    {Math.round(selectedEvalSummary.min_pass_rate * 100)}%
                    {typeof selectedEvalSummary.avg_score === 'number' && (
                      <> · avg score {selectedEvalSummary.avg_score.toFixed(2)}</>
                    )}
                    {selectedEvalSummary.judge_model && <> · {selectedEvalSummary.judge_model}</>}
                  </p>
                )}
              </div>

              {selectedEvalSummary ? (
                <div className="overflow-x-auto rounded-control border border-border">
                  <table className="w-full text-left text-xs">
                    <thead className="border-b border-border bg-canvas text-[11px] text-muted">
                      <tr>
                        <th scope="col" className="px-3 py-2 font-medium">
                          Case
                        </th>
                        <th scope="col" className="px-3 py-2 font-medium">
                          Result
                        </th>
                        <th scope="col" className="px-3 py-2 text-right font-medium">
                          Score
                        </th>
                        <th scope="col" className="px-3 py-2 font-medium">
                          HTTP status
                        </th>
                        <th scope="col" className="px-3 py-2 text-right font-medium">
                          Latency (ms)
                        </th>
                        <th scope="col" className="px-3 py-2 font-medium">
                          Judge / reasons
                        </th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-border">
                      {selectedEvalSummary.cases.map((ca, index) => (
                        <tr key={`${ca.name}-${index}`}>
                          <td className="px-3 py-2 font-medium text-foreground">{ca.name}</td>
                          <td className="px-3 py-2">
                            <span
                              className={cn(
                                'font-medium',
                                ca.passed ? 'text-success-ink' : 'text-danger-ink',
                              )}
                            >
                              {ca.passed ? 'Passed' : 'Failed'}
                            </span>
                          </td>
                          <td className="px-3 py-2 text-right font-mono tabular-nums text-foreground">
                            {typeof ca.score === 'number' ? ca.score.toFixed(2) : '—'}
                          </td>
                          <td className="px-3 py-2 font-mono tabular-nums text-foreground">
                            {ca.status_code ?? '—'}
                          </td>
                          <td className="px-3 py-2 text-right font-mono tabular-nums text-foreground">
                            {ca.latency_ms}
                          </td>
                          <td className="px-3 py-2 leading-relaxed text-muted">
                            {ca.reasons.length > 0
                              ? ca.reasons.join('; ')
                              : ca.judge_reason || '—'}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              ) : selectedEvalError ? (
                <Alert variant="danger" className="font-mono">
                  {selectedEvalError}
                </Alert>
              ) : (
                <p className="text-xs text-muted">
                  No per-case eval details were recorded for this release.
                </p>
              )}
            </section>
          )}
        </Panel>
      )}
      </div>
    </div>
  );
}
