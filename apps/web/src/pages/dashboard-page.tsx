import { useDeferredValue, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link } from '@tanstack/react-router';
import { Skeleton } from '@/components/common/skeleton';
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

  const newProjectLink = (
    <Link to="/projects/new" className={buttonVariants({ variant: 'primary', size: 'md' })}>
      New Project
    </Link>
  );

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
        actions={newProjectLink}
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

          <div className="space-y-2">
            <div className="flex flex-wrap items-end justify-between gap-2">
              <div>
                <p className="text-[11px] uppercase tracking-wider text-muted">
                  Monthly Compute Hours
                </p>
                <p className="mt-0.5 font-mono text-2xl font-semibold tabular-nums text-foreground">
                  {(usageQuery.data.fargate_seconds_used / 3600).toFixed(2)}h
                  {usageQuery.data.monthly_fargate_seconds_limit !== null ? (
                    <span className="text-sm font-normal text-muted">
                      {' '}
                      / {(usageQuery.data.monthly_fargate_seconds_limit / 3600).toFixed(0)}h
                    </span>
                  ) : (
                    <span className="text-sm font-normal text-muted"> / Uncapped</span>
                  )}
                </p>
              </div>
              {usageQuery.data.usage_percent !== null && (
                <span className="font-mono text-xs tabular-nums text-muted">
                  {usageQuery.data.usage_percent.toFixed(0)}%
                </span>
              )}
            </div>
            {usageQuery.data.usage_percent !== null && (
              <div className="h-1.5 w-full overflow-hidden rounded-full bg-border">
                <div
                  className={
                    usageQuery.data.usage_percent >= 100
                      ? 'h-full rounded-full bg-status-failed transition-all'
                      : usageQuery.data.usage_percent >= 80
                        ? 'h-full rounded-full bg-status-queued transition-all'
                        : 'h-full rounded-full bg-foreground transition-all'
                  }
                  style={{
                    width: `${Math.min(100, Math.max(0, usageQuery.data.usage_percent))}%`,
                  }}
                />
              </div>
            )}
          </div>

          <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
            <div className="rounded-control border border-border bg-canvas p-3">
              <p className="text-[11px] uppercase tracking-wider text-muted">Requests (24h)</p>
              <p className="mt-1 font-mono text-base font-semibold tabular-nums text-foreground">
                {usageQuery.data.edge_24h.request_count.toLocaleString()}
              </p>
            </div>
            <div className="rounded-control border border-border bg-canvas p-3">
              <p className="text-[11px] uppercase tracking-wider text-muted">Cache Hit Rate</p>
              <p className="mt-1 font-mono text-base font-semibold tabular-nums text-foreground">
                {usageQuery.data.edge_24h.cache_hit_rate.toFixed(1)}%
              </p>
            </div>
            <div className="rounded-control border border-border bg-canvas p-3">
              <p className="text-[11px] uppercase tracking-wider text-muted">Error Rate</p>
              <p className="mt-1 font-mono text-base font-semibold tabular-nums text-foreground">
                {usageQuery.data.edge_24h.error_rate.toFixed(1)}%
              </p>
            </div>
            <div className="rounded-control border border-border bg-canvas p-3">
              <p className="text-[11px] uppercase tracking-wider text-muted">Avg Latency</p>
              <p className="mt-1 font-mono text-base font-semibold tabular-nums text-foreground">
                {Math.round(usageQuery.data.edge_24h.avg_latency_ms)} ms
              </p>
            </div>
          </div>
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
                  const liveUrl = api.appUrl(project.name);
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
