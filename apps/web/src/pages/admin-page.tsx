import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { toast } from 'sonner';
import { Skeleton } from '@/components/common/skeleton';
import { StatusBadge } from '@/components/common/status-badge';
import { Alert } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { PageHeader } from '@/components/ui/page-header';
import { Panel } from '@/components/ui/panel';
import { queryKeys } from '@/lib/queryKeys';
import { formatRelativeTime, safeHttpUrl } from '@/lib/utils';
import { api, type AccessRequest } from '@/services/api';

export function AdminPage() {
  const queryClient = useQueryClient();

  const requestsQuery = useQuery({
    queryKey: queryKeys.admin.accessRequests(),
    queryFn: api.listAccessRequests,
  });

  const approveMutation = useMutation({
    mutationFn: (githubId: number) => api.approveAccessRequest(githubId),
    onSuccess: (updated) => {
      queryClient.invalidateQueries({ queryKey: queryKeys.admin.accessRequests() });
      toast.success(`Approved @${updated.username}`);
    },
    onError: () => {
      toast.error('Failed to approve access request.');
    },
  });

  const rejectMutation = useMutation({
    mutationFn: (githubId: number) => api.rejectAccessRequest(githubId),
    onSuccess: (updated) => {
      queryClient.invalidateQueries({ queryKey: queryKeys.admin.accessRequests() });
      toast.success(`Rejected @${updated.username}`);
    },
    onError: () => {
      toast.error('Failed to reject access request.');
    },
  });

  const requests = requestsQuery.data ?? [];
  const pendingCount = requests.filter((r) => r.status === 'pending').length;

  return (
    <div className="space-y-6">
      <PageHeader
        title="Admin"
        description="Instance administration and GitHub access approvals."
      />

      <Panel className="overflow-hidden">
        <div className="flex items-center justify-between border-b border-border px-5 py-4">
          <div>
            <h2 className="text-base font-semibold text-foreground">Access Requests</h2>
            <p className="mt-0.5 text-xs text-muted">
              GitHub accounts that have requested access to this Shipyard instance.
            </p>
          </div>
          {pendingCount > 0 && (
            <span className="inline-flex items-center gap-1.5 rounded-full border border-border-strong bg-panel px-2.5 py-0.5 text-xs font-medium text-foreground">
              <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-status-queued" />
              {pendingCount} pending
            </span>
          )}
        </div>

        {requestsQuery.isLoading ? (
          <div className="space-y-3 p-5">
            <Skeleton className="h-14 w-full" />
            <Skeleton className="h-14 w-full" />
          </div>
        ) : requestsQuery.isError ? (
          <div className="p-5">
            <Alert
              variant="danger"
              className="flex flex-col justify-between gap-3 sm:flex-row sm:items-center"
            >
              <p>Could not load access requests. Make sure you are signed in as an admin.</p>
              <Button variant="secondary" size="sm" onClick={() => requestsQuery.refetch()}>
                Retry
              </Button>
            </Alert>
          </div>
        ) : requests.length === 0 ? (
          <div className="p-8 text-center text-sm text-muted">
            No access requests yet. When someone clicks Request access on the login screen, they will
            appear here.
          </div>
        ) : (
          <ul className="divide-y divide-border">
            {requests.map((req: AccessRequest) => {
              const isBusy =
                (approveMutation.isPending && approveMutation.variables === req.github_id) ||
                (rejectMutation.isPending && rejectMutation.variables === req.github_id);

              const userProjects = req.projects ?? [];

              return (
                <li key={req.github_id} className="space-y-3 px-5 py-4">
                  <div className="flex flex-col justify-between gap-4 sm:flex-row sm:items-center">
                    <div className="flex min-w-0 items-start gap-3">
                      {safeHttpUrl(req.avatar_url) ? (
                        <img
                          src={safeHttpUrl(req.avatar_url)}
                          alt={req.username}
                          className="h-9 w-9 shrink-0 rounded-full border border-border"
                        />
                      ) : (
                        <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-full bg-foreground text-xs font-medium uppercase text-panel">
                          {req.username.slice(0, 1)}
                        </div>
                      )}
                      <div className="min-w-0">
                        <div className="flex flex-wrap items-center gap-2">
                          <a
                            href={`https://github.com/${encodeURIComponent(req.username)}`}
                            target="_blank"
                            rel="noreferrer"
                            className="text-sm font-semibold text-foreground hover:underline"
                          >
                            @{req.username}
                          </a>
                          <StatusBadge status={req.status} />
                          <span className="text-xs text-muted">
                            {formatRelativeTime(req.created_at)}
                          </span>
                        </div>
                        {req.email && <p className="truncate text-xs text-muted">{req.email}</p>}
                        {req.note && (
                          <p className="mt-1.5 whitespace-pre-wrap break-words text-sm text-foreground">
                            {req.note}
                          </p>
                        )}
                      </div>
                    </div>

                    <div className="flex shrink-0 items-center gap-2">
                      {req.status !== 'approved' && (
                        <Button
                          variant="primary"
                          size="sm"
                          disabled={isBusy}
                          aria-busy={isBusy}
                          onClick={() => approveMutation.mutate(req.github_id)}
                        >
                          {isBusy ? 'Working...' : 'Approve'}
                        </Button>
                      )}
                      {req.status !== 'rejected' && (
                        <Button
                          variant="secondary"
                          size="sm"
                          disabled={isBusy}
                          aria-busy={isBusy}
                          onClick={() => rejectMutation.mutate(req.github_id)}
                        >
                          Reject
                        </Button>
                      )}
                    </div>
                  </div>

                  {req.status === 'approved' && (
                    <div className="space-y-3 sm:pl-12">
                      {req.telemetry && (
                        <div className="space-y-2.5 rounded-control border border-border bg-canvas p-3">
                          <div className="flex flex-wrap items-end justify-between gap-2">
                            <div>
                              <p className="text-[11px] uppercase tracking-wider text-muted">
                                Compute Hours
                              </p>
                              <p className="mt-0.5 font-mono text-lg font-semibold tabular-nums text-foreground">
                                {(req.telemetry.fargate_seconds_used / 3600).toFixed(2)}h
                                {req.telemetry.monthly_fargate_seconds_limit !== null ? (
                                  <span className="text-sm font-normal text-muted">
                                    {' '}
                                    / {(req.telemetry.monthly_fargate_seconds_limit / 3600).toFixed(0)}h
                                    {req.telemetry.usage_percent !== null
                                      ? ` (${req.telemetry.usage_percent.toFixed(0)}%)`
                                      : ''}
                                  </span>
                                ) : (
                                  <span className="text-sm font-normal text-muted">
                                    {' '}
                                    / Uncapped
                                  </span>
                                )}
                              </p>
                            </div>
                            <span className="font-mono text-xs tabular-nums text-muted">
                              {req.telemetry.wake_count} wake
                              {req.telemetry.wake_count === 1 ? '' : 's'} ·{' '}
                              {req.telemetry.active_tasks} active
                            </span>
                          </div>
                          {req.telemetry.usage_percent !== null && (
                            <div className="h-1.5 w-full overflow-hidden rounded-full bg-border">
                              <div
                                className={
                                  req.telemetry.usage_percent >= 100
                                    ? 'h-full rounded-full bg-status-failed transition-all'
                                    : req.telemetry.usage_percent >= 80
                                      ? 'h-full rounded-full bg-status-queued transition-all'
                                      : 'h-full rounded-full bg-foreground transition-all'
                                }
                                style={{
                                  width: `${Math.min(100, Math.max(0, req.telemetry.usage_percent))}%`,
                                }}
                              />
                            </div>
                          )}
                          <div className="grid grid-cols-2 gap-2 pt-0.5 text-xs sm:grid-cols-4">
                            <div>
                              <span className="text-muted">Requests (24h): </span>
                              <span className="font-mono font-medium tabular-nums text-foreground">
                                {req.telemetry.edge_24h.request_count.toLocaleString()}
                              </span>
                            </div>
                            <div>
                              <span className="text-muted">Cache hit: </span>
                              <span className="font-mono font-medium tabular-nums text-foreground">
                                {req.telemetry.edge_24h.cache_hit_rate.toFixed(1)}%
                              </span>
                            </div>
                            <div>
                              <span className="text-muted">Errors: </span>
                              <span className="font-mono font-medium tabular-nums text-foreground">
                                {req.telemetry.edge_24h.error_rate.toFixed(1)}%
                              </span>
                            </div>
                            <div>
                              <span className="text-muted">Avg latency: </span>
                              <span className="font-mono font-medium tabular-nums text-foreground">
                                {Math.round(req.telemetry.edge_24h.avg_latency_ms)} ms
                              </span>
                            </div>
                          </div>
                        </div>
                      )}

                      {userProjects.length === 0 ? (
                        <p className="text-xs text-muted">No projects yet.</p>
                      ) : (
                        <div className="divide-y divide-border rounded-control border border-border bg-canvas">
                          {userProjects.map((project) => {
                            const liveUrl = safeHttpUrl(api.appUrl(project.name));
                            const repoHref = safeHttpUrl(project.repo_url);
                            return (
                              <div
                                key={project.id}
                                className="flex flex-wrap items-center justify-between gap-2 px-3 py-2 text-xs"
                              >
                                <div className="flex min-w-0 items-center gap-2">
                                  <span className="truncate font-mono font-medium text-foreground">
                                    {project.name}
                                  </span>
                                  {project.latest_deployment_status ? (
                                    <StatusBadge status={project.latest_deployment_status} />
                                  ) : (
                                    <span className="inline-flex items-center gap-1.5 rounded-full border border-border-strong bg-panel px-2.5 py-0.5 text-xs font-medium text-foreground">
                                      No deploys
                                    </span>
                                  )}
                                  {project.requests_24h !== undefined && (
                                    <span className="font-mono tabular-nums text-muted">
                                      {project.requests_24h.toLocaleString()} reqs (24h)
                                    </span>
                                  )}
                                </div>
                                <div className="flex shrink-0 items-center gap-3">
                                  {liveUrl && (
                                    <a
                                      href={liveUrl}
                                      target="_blank"
                                      rel="noreferrer"
                                      className="font-mono text-accent underline-offset-2 hover:underline"
                                    >
                                      Live App
                                    </a>
                                  )}
                                  {repoHref && (
                                    <a
                                      href={repoHref}
                                      target="_blank"
                                      rel="noreferrer"
                                      className="text-muted underline-offset-2 hover:text-foreground hover:underline"
                                    >
                                      Repo
                                    </a>
                                  )}
                                </div>
                              </div>
                            );
                          })}
                        </div>
                      )}
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </Panel>
    </div>
  );
}
