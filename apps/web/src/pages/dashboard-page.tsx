import { useQuery } from '@tanstack/react-query';
import { Link } from '@tanstack/react-router';
import { ExternalLink, FolderGit2, GitBranch, Plus } from 'lucide-react';
import { queryKeys } from '@/lib/queryKeys';
import { useAuthStore } from '@/lib/store/auth.store';
import { formatRelativeTime } from '@/lib/utils';
import { api } from '@/services/api';

export function DashboardPage() {
  const user = useAuthStore((s) => s.user);

  const projectsQuery = useQuery({
    queryKey: queryKeys.projects.list(),
    queryFn: api.listProjects,
  });

  return (
    <div className="space-y-6">
      <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-4">
        <div>
          <h1 className="font-sans font-bold text-2xl sm:text-3xl tracking-[-0.03em] text-foreground">
            Projects
          </h1>
          <p className="mt-1 text-sm text-muted">
            {user ? (
              <>
                Signed in as <span className="font-medium text-foreground">@{user.username}</span>
              </>
            ) : (
              'Manage your deployed AWS Fargate services.'
            )}
          </p>
        </div>

        <Link
          to="/projects/new"
          className="inline-flex items-center gap-1.5 rounded-md bg-accent px-4 py-2 text-sm font-medium text-white hover:bg-accent-hover transition-opacity"
        >
          <Plus className="h-4 w-4" />
          <span>New Project</span>
        </Link>
      </div>

      {projectsQuery.isLoading ? (
        <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-4">
          {[1, 2, 3].map((idx) => (
            <div
              key={idx}
              className="h-36 rounded-lg border border-border bg-panel p-5 space-y-3"
            >
              <div className="h-4 w-32 rounded bg-border/60" />
              <div className="h-3 w-48 rounded bg-border/40" />
              <div className="h-3 w-24 rounded bg-border/40" />
            </div>
          ))}
        </div>
      ) : projectsQuery.isError ? (
        <div className="rounded-lg border border-border bg-panel p-6 text-sm text-status-failed">
          Failed to load projects. Check that the Shipyard API is running and accessible.
        </div>
      ) : projectsQuery.data && projectsQuery.data.length > 0 ? (
        <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-4">
          {projectsQuery.data.map((project) => (
            <div
              key={project.id}
              className="rounded-lg border border-border bg-panel p-5 shadow-[0_1px_2px_rgba(0,0,0,0.05)] flex flex-col justify-between gap-4"
            >
              <div>
                <div className="flex items-start justify-between gap-2">
                  <Link
                    to="/projects/$projectId"
                    params={{ projectId: project.id }}
                    className="font-semibold text-foreground hover:text-accent truncate"
                  >
                    {project.name}
                  </Link>
                  <a
                    href={api.appUrl(project.name)}
                    target="_blank"
                    rel="noreferrer"
                    title="Open live proxy URL"
                    className="text-muted hover:text-foreground shrink-0"
                  >
                    <ExternalLink className="h-4 w-4" />
                  </a>
                </div>
                <p className="mt-1 text-xs font-mono text-muted truncate">{project.repo_url}</p>
              </div>

              <div className="flex items-center justify-between text-xs text-muted pt-3 border-t border-border">
                <div className="flex items-center gap-2 min-w-0">
                  <span className="inline-flex items-center gap-1 font-mono text-foreground">
                    <GitBranch className="h-3 w-3 text-muted" />
                    {project.default_branch}
                  </span>
                  {project.root_dir && (
                    <span className="font-mono truncate text-muted">/{project.root_dir}</span>
                  )}
                </div>
                <span className="shrink-0">{formatRelativeTime(project.updated_at)}</span>
              </div>
            </div>
          ))}
        </div>
      ) : (
        <div className="rounded-lg border border-border bg-panel p-12 text-center">
          <FolderGit2 className="h-8 w-8 text-muted mx-auto mb-3" />
          <h2 className="font-sans font-semibold text-lg tracking-[-0.015em] text-foreground">
            No projects yet
          </h2>
          <p className="mt-1 text-sm text-muted max-w-sm mx-auto">
            Connect a GitHub repository to synthesize a container and deploy to AWS ECS Fargate
            Spot.
          </p>
        </div>
      )}
    </div>
  );
}
