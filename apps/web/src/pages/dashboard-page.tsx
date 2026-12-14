import { useDeferredValue, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link } from '@tanstack/react-router';
import { ExternalLink, FolderGit2, GitBranch, Plus, Search } from 'lucide-react';
import { Skeleton } from '@/components/common/skeleton';
import { openGitHubAppPopup } from '@/lib/github-popup';
import { queryKeys } from '@/lib/queryKeys';
import { useAuthStore } from '@/lib/store/auth.store';
import { formatRelativeTime } from '@/lib/utils';
import { api, GITHUB_APP_INSTALL_URL } from '@/services/api';

const SKELETON_CARDS = [1, 2, 3];

export function DashboardPage() {
  const user = useAuthStore((s) => s.user);
  const queryClient = useQueryClient();
  const [search, setSearch] = useState('');
  const deferredSearch = useDeferredValue(search);

  const projectsQuery = useQuery({
    queryKey: queryKeys.projects.list(),
    queryFn: api.listProjects,
  });

  const installationQuery = useQuery({
    queryKey: queryKeys.github.installation(),
    queryFn: api.getGithubInstallation,
    enabled: Boolean(user),
    staleTime: 60_000,
  });

  const projects = projectsQuery.data ?? [];
  const q = deferredSearch.trim().toLowerCase();
  const filteredProjects = q
    ? projects.filter(
        (p) => p.name.toLowerCase().includes(q) || p.repo_url.toLowerCase().includes(q),
      )
    : projects;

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

      {GITHUB_APP_INSTALL_URL &&
        installationQuery.data?.configured &&
        !installationQuery.data.installed && (
          <div className="rounded-lg border border-border bg-panel p-4 flex flex-col sm:flex-row sm:items-center justify-between gap-3">
            <div>
              <p className="text-sm font-semibold text-foreground">
                Connect the Shipyard GitHub App for Auto-Deploy
              </p>
              <p className="mt-0.5 text-xs text-muted">
                Install the GitHub App on your repositories so every push automatically redeploys
                and private repos can be imported directly.
              </p>
            </div>
            <button
              type="button"
              onClick={() =>
                openGitHubAppPopup(GITHUB_APP_INSTALL_URL, () =>
                  queryClient.invalidateQueries({ queryKey: queryKeys.github.installation() }),
                )
              }
              className="inline-flex items-center gap-1.5 shrink-0 rounded-md bg-accent px-3.5 py-2 text-xs font-medium text-white hover:bg-accent-hover cursor-pointer"
            >
              <span>Install GitHub App</span>
              <ExternalLink className="h-3.5 w-3.5" />
            </button>
          </div>
        )}

      {projects.length > 1 && (
        <div className="relative max-w-sm">
          <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-muted" />
          <input
            type="search"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder="Filter projects by name or repo..."
            aria-label="Filter projects"
            className="w-full rounded-md border border-border bg-panel pl-9 pr-3 py-2 text-sm text-foreground placeholder:text-muted focus:outline-none focus:border-foreground"
          />
        </div>
      )}

      {projectsQuery.isLoading ? (
        <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-4">
          {SKELETON_CARDS.map((idx) => (
            <div
              key={idx}
              className="h-40 rounded-lg border border-border bg-panel p-5 space-y-3"
            >
              <Skeleton className="h-4 w-32" />
              <Skeleton className="h-3 w-48" />
              <Skeleton className="h-3 w-24" />
            </div>
          ))}
        </div>
      ) : projectsQuery.isError ? (
        <div className="rounded-lg border border-border bg-panel p-6 text-sm text-status-failed">
          Failed to load projects. Check that the Shipyard API is running and accessible.
        </div>
      ) : filteredProjects.length > 0 ? (
        <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-4">
          {filteredProjects.map((project) => {
            const liveUrl = api.appUrl(project.name);
            return (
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
                      href={liveUrl}
                      target="_blank"
                      rel="noreferrer"
                      title="Open live proxy URL"
                      className="text-muted hover:text-foreground shrink-0"
                    >
                      <ExternalLink className="h-4 w-4" />
                    </a>
                  </div>
                  <p className="mt-1 text-xs font-mono text-muted truncate">{project.repo_url}</p>
                  <p className="mt-1.5 text-[11px] font-mono text-muted truncate">{liveUrl}</p>
                </div>

                <div className="space-y-3 pt-3 border-t border-border">
                  <div className="flex items-center justify-between text-xs text-muted">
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

                  <div className="flex items-center gap-3 text-[11px] font-medium text-muted">
                    <Link
                      to="/projects/$projectId"
                      params={{ projectId: project.id }}
                      className="hover:text-foreground"
                    >
                      Deployments
                    </Link>
                    <Link
                      to="/projects/$projectId/builds"
                      params={{ projectId: project.id }}
                      className="hover:text-foreground"
                    >
                      Builds
                    </Link>
                    <Link
                      to="/projects/$projectId/logs"
                      params={{ projectId: project.id }}
                      className="hover:text-foreground"
                    >
                      Logs
                    </Link>
                    <Link
                      to="/projects/$projectId/settings"
                      params={{ projectId: project.id }}
                      className="hover:text-foreground ml-auto"
                    >
                      Settings
                    </Link>
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      ) : projects.length > 0 ? (
        <div className="rounded-lg border border-border bg-panel p-8 text-center text-sm text-muted">
          No projects match &ldquo;{search}&rdquo;.
        </div>
      ) : (
        <div className="rounded-lg border border-border bg-panel p-12 text-center space-y-4">
          <FolderGit2 className="h-8 w-8 text-muted mx-auto" />
          <div className="space-y-1">
            <h2 className="font-sans font-semibold text-lg tracking-[-0.015em] text-foreground">
              No projects yet
            </h2>
            <p className="text-sm text-muted max-w-sm mx-auto">
              Connect a GitHub repository to synthesize a container and deploy to AWS ECS Fargate
              Spot.
            </p>
          </div>
          <Link
            to="/projects/new"
            className="inline-flex items-center gap-1.5 rounded-md bg-accent px-4 py-2 text-sm font-medium text-white hover:bg-accent-hover transition-opacity"
          >
            <Plus className="h-4 w-4" />
            <span>Import GitHub Repository</span>
          </Link>
        </div>
      )}
    </div>
  );
}
