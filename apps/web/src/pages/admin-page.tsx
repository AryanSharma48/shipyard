import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Check, ExternalLink, FolderGit2, Shield, X } from 'lucide-react';
import { toast } from 'sonner';
import { Skeleton } from '@/components/common/skeleton';
import { StatusBadge } from '@/components/common/status-badge';
import { queryKeys } from '@/lib/queryKeys';
import { cn, formatRelativeTime, safeHttpUrl } from '@/lib/utils';
import { api, type AccessRequest, type AccessRequestStatus } from '@/services/api';

const STATUS_STYLES: Record<AccessRequestStatus, string> = {
  pending: 'bg-status-queued/15 text-status-queued border-status-queued/30',
  approved: 'bg-status-healthy/15 text-status-healthy border-status-healthy/30',
  rejected: 'bg-status-failed/15 text-status-failed border-status-failed/30',
};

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
      <div className="flex items-start justify-between gap-4">
        <div>
          <div className="flex items-center gap-2">
            <Shield className="h-5 w-5 text-foreground" />
            <h1 className="text-2xl font-semibold tracking-tight text-foreground">Admin</h1>
          </div>
          <p className="mt-1 text-sm text-muted">
            Instance administration and GitHub access approvals.
          </p>
        </div>
      </div>

      {/* Access Requests Section */}
      <section className="rounded-lg border border-border bg-panel overflow-hidden">
        <div className="flex items-center justify-between border-b border-border px-5 py-4">
          <div>
            <h2 className="text-base font-semibold text-foreground">Access Requests</h2>
            <p className="mt-0.5 text-xs text-muted">
              GitHub accounts that have requested access to this Shipyard instance.
            </p>
          </div>
          {pendingCount > 0 && (
            <span className="inline-flex items-center rounded-full border border-status-queued/30 bg-status-queued/15 px-2.5 py-0.5 text-xs font-medium text-status-queued">
              {pendingCount} pending
            </span>
          )}
        </div>

        {requestsQuery.isLoading ? (
          <div className="p-5 space-y-3">
            <Skeleton className="h-14 w-full" />
            <Skeleton className="h-14 w-full" />
          </div>
        ) : requestsQuery.isError ? (
          <div className="p-6 text-sm text-status-failed">
            Could not load access requests. Make sure you are signed in as an admin.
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
                <li key={req.github_id} className="px-5 py-4 space-y-3">
                  <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-4">
                    <div className="flex items-start gap-3 min-w-0">
                      {safeHttpUrl(req.avatar_url) ? (
                        <img
                          src={safeHttpUrl(req.avatar_url)}
                          alt={req.username}
                          className="h-9 w-9 rounded-full border border-border shrink-0"
                        />
                      ) : (
                        <div className="h-9 w-9 rounded-full bg-foreground text-panel text-xs font-medium flex items-center justify-center uppercase shrink-0">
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
                          <span
                            className={cn(
                              'inline-flex items-center rounded-full border px-2 py-0.5 text-[11px] font-medium capitalize',
                              STATUS_STYLES[req.status],
                            )}
                          >
                            {req.status}
                          </span>
                          <span className="text-xs text-muted">
                            {formatRelativeTime(req.created_at)}
                          </span>
                        </div>
                        {req.email && <p className="text-xs text-muted truncate">{req.email}</p>}
                        {req.note && (
                          <p className="mt-1.5 text-sm text-foreground/90 whitespace-pre-wrap break-words">
                            {req.note}
                          </p>
                        )}
                      </div>
                    </div>

                    <div className="flex items-center gap-2 shrink-0">
                      {req.status !== 'approved' && (
                        <button
                          type="button"
                          disabled={isBusy}
                          onClick={() => approveMutation.mutate(req.github_id)}
                          className="inline-flex items-center gap-1.5 rounded-md bg-accent px-3 py-1.5 text-xs font-medium text-white hover:bg-accent-hover disabled:opacity-50 transition-opacity cursor-pointer"
                        >
                          <Check className="h-3.5 w-3.5" />
                          <span>Approve</span>
                        </button>
                      )}
                      {req.status !== 'rejected' && (
                        <button
                          type="button"
                          disabled={isBusy}
                          onClick={() => rejectMutation.mutate(req.github_id)}
                          className="inline-flex items-center gap-1.5 rounded-md border border-border bg-canvas px-3 py-1.5 text-xs font-medium text-muted hover:text-status-failed hover:border-status-failed/40 disabled:opacity-50 transition-colors cursor-pointer"
                        >
                          <X className="h-3.5 w-3.5" />
                          <span>Reject</span>
                        </button>
                      )}
                    </div>
                  </div>

                  {req.status === 'approved' && (
                    <div className="sm:pl-12">
                      {userProjects.length === 0 ? (
                        <p className="text-xs text-muted">No projects yet.</p>
                      ) : (
                        <div className="rounded-md border border-border bg-canvas divide-y divide-border">
                          {userProjects.map((project) => {
                            const liveUrl = safeHttpUrl(api.appUrl(project.name));
                            const repoHref = safeHttpUrl(project.repo_url);
                            return (
                              <div
                                key={project.id}
                                className="flex flex-wrap items-center justify-between gap-2 px-3 py-2 text-xs"
                              >
                                <div className="flex items-center gap-2 min-w-0">
                                  <FolderGit2 className="h-3.5 w-3.5 text-muted shrink-0" />
                                  <span className="font-mono font-medium text-foreground truncate">
                                    {project.name}
                                  </span>
                                  {project.latest_deployment_status ? (
                                    <StatusBadge status={project.latest_deployment_status} />
                                  ) : (
                                    <span className="inline-flex items-center rounded-full border border-border bg-panel px-2 py-0.5 text-[11px] text-muted">
                                      No deploys
                                    </span>
                                  )}
                                </div>
                                <div className="flex items-center gap-3 shrink-0">
                                  {liveUrl && (
                                    <a
                                      href={liveUrl}
                                      target="_blank"
                                      rel="noreferrer"
                                      className="inline-flex items-center gap-1 font-mono text-accent hover:underline"
                                    >
                                      <span>Live App</span>
                                      <ExternalLink className="h-3 w-3" />
                                    </a>
                                  )}
                                  {repoHref && (
                                    <a
                                      href={repoHref}
                                      target="_blank"
                                      rel="noreferrer"
                                      className="inline-flex items-center gap-1 text-muted hover:text-foreground hover:underline"
                                    >
                                      <span>Repo</span>
                                      <ExternalLink className="h-3 w-3" />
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
      </section>
    </div>
  );
}
