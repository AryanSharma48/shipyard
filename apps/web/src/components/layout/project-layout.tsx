import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, Outlet, useParams, useRouterState } from '@tanstack/react-router';
import { toast } from 'sonner';
import { Skeleton } from '@/components/common/skeleton';
import { Alert } from '@/components/ui/alert';
import { Button, buttonVariants } from '@/components/ui/button';
import { queryKeys } from '@/lib/queryKeys';
import { cn, safeHttpUrl, shortSha } from '@/lib/utils';
import { api, createManualBuildBatchId, isMonorepoFullstack } from '@/services/api';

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
        ].filter((b): b is NonNullable<typeof b> => b != null);
        if (created.length === 0) {
          throw new Error('Failed to queue frontend and backend builds.');
        }
        const partialError = feRes.status === 'rejected' || beRes.status === 'rejected';
        return { created, partialError };
      }
      const created = await api.triggerProjectBuild(projectId, {
        target: mode === 'static' ? 'frontend' : 'backend',
      });
      return { created: [created], partialError: false };
    },
    onSuccess: ({ created, partialError }) => {
      if (created.length === 2) {
        toast.success(`Frontend & backend builds queued @ ${shortSha(created[0].commit_sha)}`);
      } else if (partialError) {
        toast.warning(
          `Only ${created[0].build_target ?? 'one'} build queued @ ${shortSha(created[0].commit_sha)}.`,
        );
      } else {
        toast.success(`Build queued for ${created[0].branch} @ ${shortSha(created[0].commit_sha)}`);
      }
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
    navigator.clipboard.writeText(api.appUrl(project));
    toast.success(
      project.project_mode === 'fullstack' ? 'Frontend URL copied.' : 'Live proxy URL copied.',
    );
  };

  const copyBackendUrl = () => {
    if (!project) return;
    navigator.clipboard.writeText(api.backendProxyUrl(project));
    toast.success('Direct backend URL copied.');
  };

  if (projectQuery.isLoading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-6 w-48" />
        <Skeleton className="h-10 w-full" />
      </div>
    );
  }

  if (projectQuery.isError || !project) {
    return (
      <Alert variant="danger" className="space-y-3 p-6">
        <p>Project not found or failed to load.</p>
        <Link to="/dashboard" className="font-medium underline">
          Return to dashboard
        </Link>
      </Alert>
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
          className="inline-flex items-center text-xs text-muted hover:text-foreground"
        >
          Back to projects
        </Link>

        <div className="flex flex-col justify-between gap-4 sm:flex-row sm:items-center">
          <div className="min-w-0">
            <h1 className="truncate font-serif text-3xl font-medium tracking-[-0.02em] text-foreground sm:text-4xl">
              {project.name}
            </h1>
            <div className="mt-1 flex flex-wrap items-center gap-3 text-xs text-muted">
              {safeHttpUrl(project.repo_url) ? (
                <a
                  href={safeHttpUrl(project.repo_url)}
                  target="_blank"
                  rel="noreferrer"
                  className="max-w-md truncate font-mono hover:text-foreground"
                >
                  {project.repo_url}
                </a>
              ) : (
                <span className="max-w-md truncate font-mono">{project.repo_url}</span>
              )}
              <span className="inline-flex items-center gap-1 font-mono text-foreground">
                <span className="text-muted">branch</span> {project.default_branch}
              </span>
              {project.root_dir && (
                <span className="font-mono text-foreground">/{project.root_dir}</span>
              )}
              {project.project_mode && project.project_mode !== 'backend' && (
                <span className="rounded-full border border-border-strong bg-panel px-2 py-0.5 text-[11px] font-medium text-foreground">
                  {project.project_mode === 'static' ? 'Static' : 'Full-Stack'}
                </span>
              )}
            </div>
          </div>

          <div className="flex shrink-0 flex-wrap items-center gap-2">
            <Button
              variant="primary"
              size="sm"
              onClick={() => triggerBuildMutation.mutate()}
              disabled={triggerBuildMutation.isPending}
              aria-busy={triggerBuildMutation.isPending}
            >
              {triggerBuildMutation.isPending ? 'Queueing...' : 'Trigger Build'}
            </Button>
            <Button variant="secondary" size="sm" onClick={copyLiveUrl}>
              Copy URL
            </Button>
            {project.project_mode === 'fullstack' && (
              <Button variant="secondary" size="sm" onClick={copyBackendUrl}>
                Copy Backend URL
              </Button>
            )}
            <a
              href={api.appUrl(project)}
              target="_blank"
              rel="noreferrer"
              className={buttonVariants({ variant: 'secondary', size: 'sm' })}
            >
              Open App
            </a>
          </div>
        </div>
      </div>

      <div className="overflow-x-auto overflow-y-hidden border-b border-border">
        <nav className="flex min-w-max items-center gap-6" aria-label="Project sections">
          {tabs.map((tab) => (
            <Link
              key={tab.label}
              to={tab.to}
              params={{ projectId: project.id }}
              aria-current={tab.active ? 'page' : undefined}
              data-state={tab.active ? 'current' : undefined}
              className={cn(
                'whitespace-nowrap border-b-2 pb-2.5 text-sm font-medium transition-colors duration-150',
                tab.active
                  ? 'border-accent text-foreground'
                  : 'border-transparent text-muted hover:text-foreground',
              )}
            >
              {tab.label}
            </Link>
          ))}
        </nav>
      </div>

      <Outlet />
    </div>
  );
}
