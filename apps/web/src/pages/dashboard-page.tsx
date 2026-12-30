import { useDeferredValue, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link } from '@tanstack/react-router';
import { Skeleton } from '@/components/common/skeleton';
import { ComputeUsageBar, EdgeMetricsGrid } from '@/components/common/usage-telemetry';
import { Alert } from '@/components/ui/alert';
import { Button, buttonVariants } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { PageHeader } from '@/components/ui/page-header';
import { Panel } from '@/components/ui/panel';
import { openGitHubAppPopup } from '@/lib/github-popup';
import { queryKeys } from '@/lib/queryKeys';
import { useAuthStore } from '@/lib/store/auth.store';
import { formatRelativeTime } from '@/lib/utils';
import { api, GITHUB_APP_INSTALL_URL } from '@/services/api';

const SKELETON_CARDS = [1, 2, 3];
type SortKey = 'name' | 'updated_at';
type SortState = { key: SortKey; dir: 'asc' | 'desc' } | null;

export function DashboardPage() {
  const user = useAuthStore((s) => s.user);
  const queryClient = useQueryClient();
  const [search, setSearch] = useState('');
  const deferredSearch = useDeferredValue(search);
  const [sort, setSort] = useState<SortState>(null);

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

  const usageQuery = useQuery({
    queryKey: queryKeys.telemetry.usage(),
    queryFn: api.getUsage,
    staleTime: 30_000,
  });

  const projects = projectsQuery.data ?? [];
  const q = deferredSearch.trim().toLowerCase();
  const filteredProjects = q
    ? projects.filter(
        (p) => p.name.toLowerCase().includes(q) || p.repo_url.toLowerCase().includes(q),
      )
    : projects;

  const visibleProjects = sort
    ? [...filteredProjects].sort((a, b) => {
        const result =
          sort.key === 'name'
            ? a.name.localeCompare(b.name)
            : new Date(a.updated_at).getTime() - new Date(b.updated_at).getTime();
        return sort.dir === 'asc' ? result : -result;
      })
    : filteredProjects;

  const toggleSort = (key: SortKey) => {
    setSort((prev) =>
      prev?.key === key
        ? { key, dir: prev.dir === 'asc' ? 'desc' : 'asc' }
        : { key, dir: key === 'name' ? 'asc' : 'desc' },
    );
  };

  const sortIndicator = (key: SortKey) =>
    sort?.key === key ? (sort.dir === 'asc' ? ' ↑' : ' ↓') : '';
  const ariaSort = (key: SortKey) =>
    sort?.key === key ? (sort.dir === 'asc' ? 'ascending' : 'descending') : undefined;

  return (
    <div className="space-y-6">
      <PageHeader
        title="Projects"
        description={
          user ? (
            <>
              Signed in as <span className="font-medium text-foreground">@{user.username}</span>
            </>
          ) : (
            'Manage your deployed services.'
          )
        }
      />

      {GITHUB_APP_INSTALL_URL &&
        installationQuery.data?.configured &&
        !installationQuery.data.installed && (
          <Panel className="flex flex-col justify-between gap-3 p-4 sm:flex-row sm:items-center">
            <div>
              <p className="text-sm font-semibold text-foreground">
                Connect the Shipyard GitHub App for Auto-Deploy
              </p>
              <p className="mt-0.5 text-xs text-muted">
                Install the GitHub App on your repositories so every push automatically redeploys
                and private repos can be imported directly.
              </p>
            </div>
            <Button
              variant="primary"
              size="sm"
              className="shrink-0"
              onClick={() =>
                openGitHubAppPopup(GITHUB_APP_INSTALL_URL, () =>
                  queryClient.invalidateQueries({ queryKey: queryKeys.github.installation() }),
                )
              }
            >
              Install GitHub App
            </Button>
          </Panel>
        )}

      {usageQuery.data && (
        <Panel className="space-y-4 p-5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h2 className="text-sm font-semibold text-foreground">Usage &amp; Traffic (24h)</h2>
              <p className="mt-0.5 text-xs text-muted">
                Monthly compute hours and edge traffic across your projects.
              </p>
            </div>
            <span className="font-mono text-xs tabular-nums text-muted">
              {usageQuery.data.wake_count} wake{usageQuery.data.wake_count === 1 ? '' : 's'} ·{' '}
              {usageQuery.data.active_tasks} active
            </span>
          </div>

          <ComputeUsageBar usage={usageQuery.data} />
          <EdgeMetricsGrid summary={usageQuery.data.edge_24h} />
        </Panel>
      )}

      {projects.length > 1 && (
        <div className="max-w-sm">
          <Input
            type="search"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder="Filter projects by name or repo..."
            aria-label="Filter projects"
          />
        </div>
      )}

      {projectsQuery.isLoading ? (
        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3">
          {SKELETON_CARDS.map((idx) => (
            <Panel key={idx} className="h-40 space-y-3 p-5">
              <Skeleton className="h-4 w-32" />
              <Skeleton className="h-3 w-48" />
              <Skeleton className="h-3 w-24" />
            </Panel>
          ))}
        </div>
      ) : projectsQuery.isError ? (
        <Alert
          variant="danger"
          className="flex flex-col justify-between gap-3 p-4 sm:flex-row sm:items-center"
        >
          <p>Failed to load projects. Check that the Shipyard API is running and accessible.</p>
          <Button variant="secondary" size="sm" onClick={() => projectsQuery.refetch()}>
            Retry
          </Button>
        </Alert>
      ) : visibleProjects.length > 0 ? (
        <Panel className="overflow-hidden">
          <div className="overflow-x-auto">
            <table className="w-full text-left">
              <thead className="border-b border-border bg-canvas/60 text-xs text-muted">
                <tr>
                  <th
                    scope="col"
                    aria-sort={ariaSort('name')}
                    className="px-4 py-2.5 font-medium"
                  >
                    <button
                      type="button"
                      onClick={() => toggleSort('name')}
                      className="inline-flex items-center hover:text-foreground"
                    >
                      Project{sortIndicator('name')}
                    </button>
                  </th>
                  <th scope="col" className="px-4 py-2.5 font-medium">
                    Branch
                  </th>
                  <th scope="col" className="px-4 py-2.5 font-medium">
                    Live URL
                  </th>
                  <th
                    scope="col"
                    aria-sort={ariaSort('updated_at')}
                    className="px-4 py-2.5 text-right font-medium"
                  >
                    <button
                      type="button"
                      onClick={() => toggleSort('updated_at')}
                      className="inline-flex items-center hover:text-foreground"
                    >
                      Updated{sortIndicator('updated_at')}
                    </button>
                  </th>
                </tr>
              </thead>
              <tbody className="divide-y divide-border">
                {visibleProjects.map((project) => {
                  const liveUrl = api.appUrl(project);
                  return (
                    <tr
                      key={project.id}
                      className="transition-colors duration-150 hover:bg-canvas/60"
                    >
                      <td className="px-4 py-3">
                        <Link
                          to="/projects/$projectId"
                          params={{ projectId: project.id }}
                          className="font-medium text-foreground underline-offset-2 hover:text-accent hover:underline"
                        >
                          {project.name}
                        </Link>
                        <p className="mt-0.5 max-w-md truncate font-mono text-xs text-muted">
                          {project.repo_url}
                        </p>
                      </td>
                      <td className="whitespace-nowrap px-4 py-3 font-mono text-xs text-foreground">
                        {project.default_branch}
                        {project.root_dir ? `/${project.root_dir}` : ''}
                      </td>
                      <td className="px-4 py-3">
                        <a
                          href={liveUrl}
                          target="_blank"
                          rel="noreferrer"
                          className="inline-block max-w-[16rem] truncate font-mono text-xs text-accent underline-offset-2 hover:underline"
                        >
                          {liveUrl}
                        </a>
                      </td>
                      <td className="whitespace-nowrap px-4 py-3 text-right text-xs tabular-nums text-muted">
                        {formatRelativeTime(project.updated_at)}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        </Panel>
      ) : projects.length > 0 ? (
        <Panel className="p-8 text-center text-sm text-muted">
          No projects match &ldquo;{search}&rdquo;.
        </Panel>
      ) : (
        <Panel className="space-y-4 p-12 text-center">
          <div className="space-y-1">
            <h2 className="font-serif text-xl font-medium text-foreground">
              No projects yet
            </h2>
            <p className="mx-auto max-w-sm text-sm text-muted">
              Connect a GitHub repository to synthesize a container and deploy it to the cloud.
            </p>
          </div>
          <Link
            to="/projects/new"
            className={buttonVariants({ variant: 'primary', size: 'md' })}
          >
            Import GitHub Repository
          </Link>
        </Panel>
      )}
    </div>
  );
}
