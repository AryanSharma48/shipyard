import { useEffect } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, Outlet, useNavigate, useRouterState } from '@tanstack/react-router';
import { FolderGit2, LayoutGrid, LogOut, Plus, Shield } from 'lucide-react';
import { ShipyardLogo } from '@/components/common/shipyard-logo';
import { Skeleton } from '@/components/common/skeleton';
import { queryKeys } from '@/lib/queryKeys';
import { useAuthStore } from '@/lib/store/auth.store';
import { cn, safeHttpUrl } from '@/lib/utils';
import { api } from '@/services/api';

export function DashboardLayout() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const { user, setUser, clearCredentials } = useAuthStore();

  // Keep user metadata (including is_admin) in sync for existing sessions.
  const meQuery = useQuery({
    queryKey: queryKeys.auth.me(),
    queryFn: api.me,
    staleTime: 5 * 60_000,
  });

  useEffect(() => {
    if (meQuery.data) {
      setUser(meQuery.data);
    }
  }, [meQuery.data, setUser]);

  const healthQuery = useQuery({
    queryKey: queryKeys.health(),
    queryFn: api.health,
    refetchInterval: 30_000,
  });

  const projectsQuery = useQuery({
    queryKey: queryKeys.projects.list(),
    queryFn: api.listProjects,
  });

  const handleLogout = async () => {
    try {
      await api.logout();
    } catch {
      // Stateless logout: clear local credentials even if network call fails
    } finally {
      clearCredentials();
      queryClient.clear();
      navigate({ to: '/' });
    }
  };

  const apiHealthy = healthQuery.data?.status === 'ok';

  return (
    <div className="min-h-screen bg-canvas text-foreground flex flex-col">
      {/* TopBar */}
      <header className="h-14 border-b border-border bg-panel px-4 lg:px-6 flex items-center justify-between sticky top-0 z-20">
        <div className="flex items-center gap-3">
          <Link to="/dashboard" className="flex items-center gap-2.5 font-semibold tracking-tight">
            <ShipyardLogo className="h-7 w-7" />
            <span className="text-[15px]">Shipyard</span>
          </Link>
          <span className="text-border select-none">/</span>
          <div className="flex items-center gap-1.5 text-xs text-muted">
            <span
              className={cn(
                'h-2 w-2 rounded-full',
                healthQuery.isLoading
                  ? 'bg-status-queued'
                  : apiHealthy
                    ? 'bg-status-healthy'
                    : 'bg-status-failed',
              )}
            />
            <span>{healthQuery.isLoading ? 'Checking API' : apiHealthy ? 'API Online' : 'API Offline'}</span>
          </div>
        </div>

        <div className="flex items-center gap-3">
          {user && (
            <div className="flex items-center gap-2 text-sm">
              {safeHttpUrl(user.avatar_url) ? (
                <img
                  src={safeHttpUrl(user.avatar_url)}
                  alt={user.username}
                  className="h-6 w-6 rounded-full border border-border"
                />
              ) : (
                <div className="h-6 w-6 rounded-full bg-foreground text-panel text-xs font-medium flex items-center justify-center uppercase">
                  {user.username.slice(0, 1)}
                </div>
              )}
              <span className="hidden sm:inline font-medium text-foreground">@{user.username}</span>
            </div>
          )}
          <button
            type="button"
            onClick={handleLogout}
            className="inline-flex items-center gap-1.5 rounded-md border border-border bg-panel px-2.5 py-1.5 text-xs font-medium text-muted hover:text-foreground hover:border-foreground/30 transition-opacity cursor-pointer"
          >
            <LogOut className="h-3.5 w-3.5" />
            <span>Sign out</span>
          </button>
        </div>
      </header>

      {/* Body */}
      <div className="flex-1 flex">
        {/* Sidebar */}
        <aside className="hidden md:flex w-60 shrink-0 border-r border-border bg-panel flex-col justify-between p-4">
          <nav className="space-y-6">
            <div className="space-y-1">
              <Link
                to="/dashboard"
                className={cn(
                  'flex items-center gap-2.5 rounded-md px-2.5 py-2 text-sm font-medium',
                  pathname === '/dashboard'
                    ? 'bg-canvas text-foreground border border-border'
                    : 'text-muted hover:text-foreground',
                )}
              >
                <LayoutGrid className="h-4 w-4" />
                <span>Projects</span>
              </Link>
              <Link
                to="/projects/new"
                className={cn(
                  'flex items-center gap-2.5 rounded-md px-2.5 py-2 text-sm font-medium',
                  pathname === '/projects/new'
                    ? 'bg-canvas text-foreground border border-border'
                    : 'text-muted hover:text-foreground',
                )}
              >
                <Plus className="h-4 w-4" />
                <span>New Project</span>
              </Link>
              {user?.is_admin && (
                <Link
                  to="/admin"
                  className={cn(
                    'flex items-center gap-2.5 rounded-md px-2.5 py-2 text-sm font-medium',
                    pathname === '/admin'
                      ? 'bg-canvas text-foreground border border-border'
                      : 'text-muted hover:text-foreground',
                  )}
                >
                  <Shield className="h-4 w-4" />
                  <span>Admin</span>
                </Link>
              )}
            </div>

            <div>
              <p className="px-2.5 mb-2 text-[11px] font-semibold uppercase tracking-wider text-muted">
                Workspaces
              </p>
              <div className="space-y-1">
                {projectsQuery.isLoading ? (
                  <div className="space-y-2 px-2.5">
                    <Skeleton className="h-4 w-28" />
                    <Skeleton className="h-4 w-24" />
                  </div>
                ) : projectsQuery.data && projectsQuery.data.length > 0 ? (
                  projectsQuery.data.map((project) => (
                    <Link
                      key={project.id}
                      to="/projects/$projectId"
                      params={{ projectId: project.id }}
                      className={cn(
                        'flex items-center gap-2 rounded-md px-2.5 py-1.5 text-sm',
                        pathname.startsWith(`/projects/${project.id}`)
                          ? 'bg-canvas text-foreground font-medium border border-border'
                          : 'text-muted hover:text-foreground',
                      )}
                    >
                      <FolderGit2 className="h-3.5 w-3.5 shrink-0" />
                      <span className="truncate">{project.name}</span>
                    </Link>
                  ))
                ) : (
                  <p className="px-2.5 text-xs text-muted">No projects yet</p>
                )}
              </div>
            </div>
          </nav>

          <p className="px-2.5 text-[11px] text-muted">Shipyard Cloud</p>
        </aside>

        {/* Main Content */}
        <main className="flex-1 min-w-0 p-6 lg:p-8">
          <div className="max-w-5xl mx-auto">
            <Outlet />
          </div>
        </main>
      </div>
    </div>
  );
}
