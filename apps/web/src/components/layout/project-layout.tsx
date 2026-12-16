import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, Outlet, useParams, useRouterState } from '@tanstack/react-router';
import { ArrowLeft, Copy, ExternalLink, GitBranch, Play } from 'lucide-react';
import { toast } from 'sonner';
import { queryKeys } from '@/lib/queryKeys';
import { cn, safeHttpUrl, shortSha } from '@/lib/utils';
import { api } from '@/services/api';

export function ProjectLayout() {
  const { projectId } = useParams({ strict: false }) as { projectId: string };
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const queryClient = useQueryClient();

  const projectQuery = useQuery({
    queryKey: queryKeys.projects.detail(projectId),
    queryFn: () => api.getProject(projectId),
    enabled: Boolean(projectId),
  });

  const triggerBuildMutation = useMutation({
    mutationFn: () => api.triggerProjectBuild(projectId),
    onSuccess: (created) => {
      toast.success(`Build queued for ${created.branch} @ ${shortSha(created.commit_sha)}`);
      queryClient.invalidateQueries({ queryKey: queryKeys.builds.list(projectId) });
      queryClient.invalidateQueries({ queryKey: queryKeys.deployments.list(projectId) });
    },
    onError: (err: Error) => {
      toast.error(err.message || 'Failed to trigger build.');
    },
  });

  const project = projectQuery.data;

  const copyLiveUrl = () => {
    if (!project) return;
    navigator.clipboard.writeText(api.appUrl(project.name));
    toast.success('Live proxy URL copied.');
  };

  if (projectQuery.isLoading) {
    return (
      <div className="space-y-4">
        <div className="h-6 w-48 rounded bg-border/60" />
        <div className="h-10 w-full rounded bg-border/40" />
      </div>
    );
  }

  if (projectQuery.isError || !project) {
    return (
      <div className="rounded-lg border border-border bg-panel p-6 space-y-3">
        <p className="text-sm text-status-failed">Project not found or failed to load.</p>
        <Link to="/dashboard" className="text-xs font-medium text-foreground underline">
          Return to dashboard
        </Link>
      </div>
    );
  }

  const basePath = `/projects/${project.id}`;
  const tabs = [
    { label: 'Deployments', to: '/projects/$projectId' as const, active: pathname === basePath },
    {
      label: 'Builds',
      to: '/projects/$projectId/builds' as const,
      active: pathname === `${basePath}/builds`,
    },
    {
      label: 'Logs',
      to: '/projects/$projectId/logs' as const,
      active: pathname === `${basePath}/logs`,
    },
    {
      label: 'Env Vars',
      to: '/projects/$projectId/env' as const,
      active: pathname === `${basePath}/env`,
    },
    {
      label: 'Settings',
      to: '/projects/$projectId/settings' as const,
      active: pathname === `${basePath}/settings`,
    },
  ];

  return (
    <div className="space-y-6">
      <div className="space-y-3">
        <Link
          to="/dashboard"
          className="inline-flex items-center gap-1.5 text-xs text-muted hover:text-foreground"
        >
          <ArrowLeft className="h-3.5 w-3.5" />
          <span>Projects</span>
        </Link>

        <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-4">
          <div className="min-w-0">
            <h1 className="font-sans font-bold text-2xl sm:text-3xl tracking-[-0.03em] text-foreground truncate">
              {project.name}
            </h1>
            <div className="mt-1 flex flex-wrap items-center gap-3 text-xs text-muted">
              {safeHttpUrl(project.repo_url) ? (
                <a
                  href={safeHttpUrl(project.repo_url)}
                  target="_blank"
                  rel="noreferrer"
                  className="font-mono hover:text-foreground truncate max-w-md"
                >
                  {project.repo_url}
                </a>
              ) : (
                <span className="font-mono truncate max-w-md">{project.repo_url}</span>
              )}
              <span className="inline-flex items-center gap-1 font-mono text-foreground">
                <GitBranch className="h-3 w-3 text-muted" />
                {project.default_branch}
              </span>
              {project.root_dir && (
                <span className="font-mono text-foreground">/{project.root_dir}</span>
              )}
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2 shrink-0">
            <button
              type="button"
              onClick={() => triggerBuildMutation.mutate()}
              disabled={triggerBuildMutation.isPending}
              className="inline-flex items-center gap-1.5 rounded-md bg-accent px-3 py-1.5 text-xs font-medium text-white hover:opacity-90 disabled:opacity-50 cursor-pointer"
            >
              <Play className="h-3.5 w-3.5" />
              <span>{triggerBuildMutation.isPending ? 'Queueing...' : 'Trigger Build'}</span>
            </button>
            <button
              type="button"
              onClick={copyLiveUrl}
              className="inline-flex items-center gap-1.5 rounded-md border border-border bg-panel px-3 py-1.5 text-xs font-medium text-foreground hover:border-foreground/30 cursor-pointer"
            >
              <Copy className="h-3.5 w-3.5 text-muted" />
              <span>Copy URL</span>
            </button>
            <a
              href={api.appUrl(project.name)}
              target="_blank"
              rel="noreferrer"
              className="inline-flex items-center gap-1.5 rounded-md bg-foreground px-3 py-1.5 text-xs font-medium text-panel hover:opacity-90"
            >
              <span>Open App</span>
              <ExternalLink className="h-3.5 w-3.5" />
            </a>
          </div>
        </div>
      </div>

      {/* Sub-navigation tabs */}
      <div className="border-b border-border flex items-center gap-6">
        {tabs.map((tab) => (
          <Link
            key={tab.label}
            to={tab.to}
            params={{ projectId: project.id }}
            className={cn(
              'pb-2.5 text-sm font-medium border-b-2 -mb-px',
              tab.active
                ? 'border-accent text-foreground'
                : 'border-transparent text-muted hover:text-foreground',
            )}
          >
            {tab.label}
          </Link>
        ))}
      </div>

      <Outlet />
    </div>
  );
}
