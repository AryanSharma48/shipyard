import { useEffect, useRef, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link, Outlet, useNavigate, useRouterState } from '@tanstack/react-router';
import { ShipyardLogo } from '@/components/common/shipyard-logo';
import { Skeleton } from '@/components/common/skeleton';
import { Button, buttonVariants } from '@/components/ui/button';
import { queryKeys } from '@/lib/queryKeys';
import { useAuthStore } from '@/lib/store/auth.store';
import { cn, safeHttpUrl } from '@/lib/utils';
import { api, type Project } from '@/services/api';

function NavContent({
  pathname,
  projects,
  isLoading,
  isError,
  isAdmin,
  onNavigate,
}: {
  pathname: string;
  projects: Project[];
  isLoading: boolean;
  isError: boolean;
  isAdmin: boolean;
  onNavigate?: () => void;
}) {
  const navLinkClass = (active: boolean) =>
    cn(
      'flex items-center rounded-control border px-2.5 py-2 text-sm font-medium transition-colors duration-150',
      active
        ? 'border-border-strong bg-canvas text-foreground'
        : 'border-transparent text-muted hover:bg-canvas hover:text-foreground',
    );

  return (
    <nav className="space-y-6" aria-label="Primary">
      <div className="space-y-1">
        <Link
          to="/dashboard"
          onClick={onNavigate}
          aria-current={pathname === '/dashboard' ? 'page' : undefined}
          className={navLinkClass(pathname === '/dashboard')}
        >
          Projects
        </Link>
        <Link
          to="/fullstack"
          onClick={onNavigate}
          aria-current={pathname === '/fullstack' ? 'page' : undefined}
          className={navLinkClass(pathname === '/fullstack')}
        >
          Full-Stack
        </Link>
        <Link
          to="/evals"
          onClick={onNavigate}
          aria-current={pathname === '/evals' ? 'page' : undefined}
          className={navLinkClass(pathname === '/evals')}
        >
          Evals
        </Link>
        {isAdmin && (
          <Link
            to="/admin"
            onClick={onNavigate}
            aria-current={pathname === '/admin' ? 'page' : undefined}
            className={navLinkClass(pathname === '/admin')}
          >
            Admin
          </Link>
        )}
      </div>

      <div>
        <p className="mb-2 px-2.5 text-xs font-medium text-muted">Workspaces</p>
        <div className="space-y-1">
          {isLoading ? (
            <div className="space-y-2 px-2.5">
              <Skeleton className="h-4 w-28" />
              <Skeleton className="h-4 w-24" />
            </div>
          ) : isError ? (
            <p className="px-2.5 text-xs text-muted">Could not load projects</p>
          ) : projects.length > 0 ? (
            projects.map((project) => {
              const active = pathname.startsWith(`/projects/${project.id}`);
              return (
                <Link
                  key={project.id}
                  to="/projects/$projectId"
                  params={{ projectId: project.id }}
                  onClick={onNavigate}
                  aria-current={active ? 'page' : undefined}
                  className={cn(
                    'flex items-center rounded-control border px-2.5 py-1.5 text-sm transition-colors duration-150',
                    active
                      ? 'border-border-strong bg-canvas font-medium text-foreground'
                      : 'border-transparent text-muted hover:bg-canvas hover:text-foreground',
                  )}
                >
                  <span className="truncate">{project.name}</span>
                </Link>
              );
            })
          ) : (
            <p className="px-2.5 text-xs text-muted">No projects yet</p>
          )}
        </div>
      </div>
    </nav>
  );
}

export function DashboardLayout() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const { user, setUser, clearCredentials } = useAuthStore();
  const [navOpen, setNavOpen] = useState(false);
  const dialogRef = useRef<HTMLDialogElement>(null);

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

  const projectsQuery = useQuery({
    queryKey: queryKeys.projects.list(),
    queryFn: api.listProjects,
  });

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;
    if (navOpen) {
      if (typeof dialog.showModal === 'function') {
        if (!dialog.open) dialog.showModal();
      } else {
        dialog.setAttribute('open', '');
      }
    } else if (typeof dialog.close === 'function') {
      if (dialog.open) dialog.close();
    } else {
      dialog.removeAttribute('open');
    }
  }, [navOpen]);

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

  const projects = projectsQuery.data ?? [];
  const navProps = {
    pathname,
    projects,
    isLoading: projectsQuery.isLoading,
    isError: projectsQuery.isError,
    isAdmin: Boolean(user?.is_admin),
  };

  return (
    <div className="flex min-h-screen flex-col bg-canvas text-foreground">
      <header className="sticky top-0 z-20 flex h-14 items-center justify-between gap-3 border-b border-border bg-panel px-4 lg:px-6">
        <div className="flex items-center gap-2">
          <Button
            variant="secondary"
            size="sm"
            className="md:hidden"
            aria-expanded={navOpen}
            aria-controls="mobile-nav-dialog"
            onClick={() => setNavOpen(true)}
          >
            Menu
          </Button>
          <Link
            to="/dashboard"
            className="flex items-center gap-2.5 font-semibold tracking-tight"
          >
            <ShipyardLogo className="h-7 w-7" />
            <span className="text-[15px]">Shipyard</span>
          </Link>
        </div>

        <div className="flex items-center gap-3">
          <Link
            to="/projects/new"
            aria-current={pathname === '/projects/new' ? 'page' : undefined}
            className={buttonVariants({
              variant: pathname === '/projects/new' ? 'secondary' : 'primary',
              size: 'sm',
            })}
          >
            New Project
          </Link>
          {user && (
            <div className="flex items-center gap-2 text-sm">
              {safeHttpUrl(user.avatar_url) ? (
                <img
                  src={safeHttpUrl(user.avatar_url)}
                  alt={user.username}
                  className="h-6 w-6 rounded-full border border-border"
                />
              ) : (
                <div className="flex h-6 w-6 items-center justify-center rounded-full bg-foreground text-xs font-medium uppercase text-panel">
                  {user.username.slice(0, 1)}
                </div>
              )}
              <span className="hidden font-medium text-foreground sm:inline">
                @{user.username}
              </span>
            </div>
          )}
          <Button variant="secondary" size="sm" onClick={handleLogout}>
            Sign out
          </Button>
        </div>
      </header>

      <dialog
        ref={dialogRef}
        id="mobile-nav-dialog"
        aria-label="Navigation"
        className="nav-drawer fixed inset-y-0 left-0 m-0 h-full max-h-none w-72 max-w-[85vw] rounded-none border-0 border-r border-border bg-panel p-4 text-foreground shadow-card"
        onClose={() => setNavOpen(false)}
        onClick={(e) => {
          if (e.target === dialogRef.current) setNavOpen(false);
        }}
      >
        <div className="mb-4 flex items-center justify-between">
          <span className="text-sm font-semibold text-foreground">Navigation</span>
          <Button variant="ghost" size="sm" onClick={() => setNavOpen(false)}>
            Close
          </Button>
        </div>
        <NavContent {...navProps} onNavigate={() => setNavOpen(false)} />
        <p className="mt-6 px-2.5 text-xs text-muted">Shipyard Cloud</p>
      </dialog>

      <div className="flex flex-1">
        <aside className="hidden w-60 shrink-0 flex-col justify-between border-r border-border bg-panel p-4 md:flex">
          <NavContent {...navProps} />
          <p className="px-2.5 text-xs text-muted">Shipyard Cloud</p>
        </aside>

        <main className="min-w-0 flex-1 p-4 sm:p-6 lg:p-8">
          <div className="mx-auto max-w-5xl">
            <Outlet />
          </div>
        </main>
      </div>
    </div>
  );
}
