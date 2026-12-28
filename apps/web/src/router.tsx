import { Suspense, lazy } from 'react';
import {
  Outlet,
  createRootRoute,
  createRoute,
  createRouter,
  redirect,
} from '@tanstack/react-router';
import { DashboardLayout } from '@/components/layout/dashboard-layout';
import { ProjectLayout } from '@/components/layout/project-layout';
import { hasValidSession, useAuthStore } from '@/lib/store/auth.store';
import { StatusPage } from '@/components/common/status-page';
import { HomePage } from '@/pages/home-page';
import { LoginPage } from '@/pages/login-page';
import { NotFoundPage } from '@/pages/not-found-page';

// Route-level code splitting (vercel-react-best-practices: bundle-dynamic-imports)
const AuthCallbackPage = lazy(() =>
  import('@/pages/auth-callback-page').then((m) => ({ default: m.AuthCallbackPage })),
);
const EvalsPage = lazy(() =>
  import('@/pages/evals-page').then((m) => ({ default: m.EvalsPage })),
);
const FullstackPage = lazy(() =>
  import('@/pages/fullstack-page').then((m) => ({ default: m.FullstackPage })),
);
const DashboardPage = lazy(() =>
  import('@/pages/dashboard-page').then((m) => ({ default: m.DashboardPage })),
);
const NewProjectPage = lazy(() =>
  import('@/pages/new-project-page').then((m) => ({ default: m.NewProjectPage })),
);
const ProjectDeploymentsPage = lazy(() =>
  import('@/pages/project-deployments-page').then((m) => ({
    default: m.ProjectDeploymentsPage,
  })),
);
const ProjectBuildsPage = lazy(() =>
  import('@/pages/project-builds-page').then((m) => ({ default: m.ProjectBuildsPage })),
);
const ProjectLogsPage = lazy(() =>
  import('@/pages/project-logs-page').then((m) => ({ default: m.ProjectLogsPage })),
);
const ProjectEnvPage = lazy(() =>
  import('@/pages/project-env-page').then((m) => ({ default: m.ProjectEnvPage })),
);
const ProjectSettingsPage = lazy(() =>
  import('@/pages/project-settings-page').then((m) => ({ default: m.ProjectSettingsPage })),
);
const AdminPage = lazy(() =>
  import('@/pages/admin-page').then((m) => ({ default: m.AdminPage })),
);

const ROUTE_FALLBACK = (
  <div className="py-12 text-center text-sm text-muted">Loading view...</div>
);

function withSuspense(Component: React.ComponentType) {
  return function SuspendedRoute() {
    return (
      <Suspense fallback={ROUTE_FALLBACK}>
        <Component />
      </Suspense>
    );
  };
}

const rootRoute = createRootRoute({
  component: () => <Outlet />,
  notFoundComponent: NotFoundPage,
  errorComponent: ({ reset }) => <StatusPage code={500} onRetry={reset} />,
});

const isMaintenanceMode = () => import.meta.env.VITE_MAINTENANCE_MODE === 'true';

const indexRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/',
  beforeLoad: () => {
    if (!isMaintenanceMode() && hasValidSession()) {
      throw redirect({ to: '/dashboard', replace: true });
    }
  },
  component: HomePage,
});

const loginRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/login',
  beforeLoad: () => {
    if (isMaintenanceMode()) {
      throw redirect({ to: '/503', replace: true });
    }
  },
  validateSearch: (
    search: Record<string, unknown>,
  ): { repo_url?: string; redirect?: string; error?: string } => ({
    ...(typeof search.repo_url === 'string' ? { repo_url: search.repo_url } : {}),
    ...(typeof search.redirect === 'string' ? { redirect: search.redirect } : {}),
    ...(typeof search.error === 'string' ? { error: search.error } : {}),
  }),
  component: LoginPage,
});

const authCallbackRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/auth/callback',
  beforeLoad: () => {
    if (isMaintenanceMode()) {
      throw redirect({ to: '/503', replace: true });
    }
  },
  component: withSuspense(AuthCallbackPage),
});

const authLayoutRoute = createRoute({
  getParentRoute: () => rootRoute,
  id: '_auth',
  beforeLoad: ({ location }) => {
    if (isMaintenanceMode()) {
      throw redirect({ to: '/503', replace: true });
    }
    if (!hasValidSession()) {
      const search = new URLSearchParams(location.searchStr);
      const repoUrl = search.get('repo_url')?.trim();
      throw redirect({
        to: '/login',
        search: repoUrl ? { repo_url: repoUrl } : { redirect: location.href },
      });
    }
  },
  component: DashboardLayout,
});

const dashboardRoute = createRoute({
  getParentRoute: () => authLayoutRoute,
  path: '/dashboard',
  component: withSuspense(DashboardPage),
});

const evalsRoute = createRoute({
  getParentRoute: () => authLayoutRoute,
  path: '/evals',
  component: withSuspense(EvalsPage),
});

const fullstackRoute = createRoute({
  getParentRoute: () => authLayoutRoute,
  path: '/fullstack',
  component: withSuspense(FullstackPage),
});

const adminRoute = createRoute({
  getParentRoute: () => authLayoutRoute,
  path: '/admin',
  beforeLoad: () => {
    const user = useAuthStore.getState().user;
    if (user && user.is_admin === false) {
      throw redirect({ to: '/403', replace: true });
    }
  },
  component: withSuspense(AdminPage),
});

const newProjectRoute = createRoute({
  getParentRoute: () => authLayoutRoute,
  path: '/projects/new',
  validateSearch: (
    search: Record<string, unknown>,
  ): { repo_url?: string; evals?: boolean; mode?: 'fullstack' } => ({
    ...(typeof search.repo_url === 'string' ? { repo_url: search.repo_url } : {}),
    ...(search.evals === '1' || search.evals === 'true' || search.evals === true
      ? { evals: true }
      : {}),
    ...(search.mode === 'fullstack' ? { mode: 'fullstack' as const } : {}),
  }),
  component: withSuspense(NewProjectPage),
});

const projectLayoutRoute = createRoute({
  getParentRoute: () => authLayoutRoute,
  path: '/projects/$projectId',
  component: ProjectLayout,
});

const projectDeploymentsRoute = createRoute({
  getParentRoute: () => projectLayoutRoute,
  path: '/',
  component: withSuspense(ProjectDeploymentsPage),
});

const projectBuildsRoute = createRoute({
  getParentRoute: () => projectLayoutRoute,
  path: '/builds',
  component: withSuspense(ProjectBuildsPage),
});

const projectLogsRoute = createRoute({
  getParentRoute: () => projectLayoutRoute,
  path: '/logs',
  component: withSuspense(ProjectLogsPage),
});

const projectEnvRoute = createRoute({
  getParentRoute: () => projectLayoutRoute,
  path: '/env',
  component: withSuspense(ProjectEnvPage),
});

const projectSettingsRoute = createRoute({
  getParentRoute: () => projectLayoutRoute,
  path: '/settings',
  component: withSuspense(ProjectSettingsPage),
});

const forbiddenRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/403',
  validateSearch: (
    search: Record<string, unknown>,
  ): {
    reason?: 'not_allowed';
    user?: string;
    request_token?: string;
    status?: 'pending';
  } => ({
    ...(search.reason === 'not_allowed' ? { reason: 'not_allowed' as const } : {}),
    ...(typeof search.user === 'string' && search.user.trim() ? { user: search.user.trim() } : {}),
    ...(typeof search.request_token === 'string' && search.request_token.trim()
      ? { request_token: search.request_token.trim() }
      : {}),
    ...(search.status === 'pending' ? { status: 'pending' as const } : {}),
  }),
  component: function ForbiddenRouteComponent() {
    const { reason, user, request_token, status } = forbiddenRoute.useSearch();
    return (
      <StatusPage
        code={403}
        reason={reason}
        username={user}
        requestToken={request_token}
        requestStatus={status}
      />
    );
  },
});

const serverErrorRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/500',
  component: () => <StatusPage code={500} />,
});

const unavailableRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/503',
  component: () => <StatusPage code={503} />,
});

const routeTree = rootRoute.addChildren([
  indexRoute,
  loginRoute,
  authCallbackRoute,
  forbiddenRoute,
  serverErrorRoute,
  unavailableRoute,
  authLayoutRoute.addChildren([
    dashboardRoute,
    fullstackRoute,
    evalsRoute,
    adminRoute,
    newProjectRoute,
    projectLayoutRoute.addChildren([
      projectDeploymentsRoute,
      projectBuildsRoute,
      projectLogsRoute,
      projectEnvRoute,
      projectSettingsRoute,
    ]),
  ]),
]);

export const router = createRouter({
  routeTree,
  defaultNotFoundComponent: NotFoundPage,
  defaultErrorComponent: ({ reset }) => <StatusPage code={500} onRetry={reset} />,
  notFoundMode: 'root',
});

declare module '@tanstack/react-router' {
  interface Register {
    router: typeof router;
  }
}
