import { Suspense, lazy, type ComponentType } from 'react';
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

const ROUTE_FALLBACK = (
  <div className="py-12 text-center text-sm text-muted">Loading view...</div>
);

function lazyRoute<K extends string, T extends Record<K, ComponentType>>(
  loader: () => Promise<T>,
  key: K,
) {
  const Component = lazy(() => loader().then((m) => ({ default: m[key] as ComponentType })));
  return function SuspendedRoute() {
    return (
      <Suspense fallback={ROUTE_FALLBACK}>
        <Component />
      </Suspense>
    );
  };
}

const AuthCallbackPage = lazyRoute(() => import('@/pages/auth-callback-page'), 'AuthCallbackPage');
const EvalsPage = lazyRoute(() => import('@/pages/evals-page'), 'EvalsPage');
const FullstackPage = lazyRoute(() => import('@/pages/fullstack-page'), 'FullstackPage');
const DashboardPage = lazyRoute(() => import('@/pages/dashboard-page'), 'DashboardPage');
const NewProjectPage = lazyRoute(() => import('@/pages/new-project-page'), 'NewProjectPage');
const ProjectDeploymentsPage = lazyRoute(
  () => import('@/pages/project-deployments-page'),
  'ProjectDeploymentsPage',
);
const ProjectBuildsPage = lazyRoute(
  () => import('@/pages/project-builds-page'),
  'ProjectBuildsPage',
);
const ProjectLogsPage = lazyRoute(() => import('@/pages/project-logs-page'), 'ProjectLogsPage');
const ProjectEnvPage = lazyRoute(() => import('@/pages/project-env-page'), 'ProjectEnvPage');
const ProjectSettingsPage = lazyRoute(
  () => import('@/pages/project-settings-page'),
  'ProjectSettingsPage',
);
const AdminPage = lazyRoute(() => import('@/pages/admin-page'), 'AdminPage');

const NotFoundView = () => <StatusPage code={404} />;
const ErrorView = ({ reset }: { reset: () => void }) => <StatusPage code={500} onRetry={reset} />;

const rootRoute = createRootRoute({
  component: () => <Outlet />,
  notFoundComponent: NotFoundView,
  errorComponent: ErrorView,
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
  component: AuthCallbackPage,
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
  component: DashboardPage,
});

const evalsRoute = createRoute({
  getParentRoute: () => authLayoutRoute,
  path: '/evals',
  component: EvalsPage,
});

const fullstackRoute = createRoute({
  getParentRoute: () => authLayoutRoute,
  path: '/fullstack',
  component: FullstackPage,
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
  component: AdminPage,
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
  component: NewProjectPage,
});

const projectLayoutRoute = createRoute({
  getParentRoute: () => authLayoutRoute,
  path: '/projects/$projectId',
  component: ProjectLayout,
});

const projectDeploymentsRoute = createRoute({
  getParentRoute: () => projectLayoutRoute,
  path: '/',
  component: ProjectDeploymentsPage,
});

const projectBuildsRoute = createRoute({
  getParentRoute: () => projectLayoutRoute,
  path: '/builds',
  component: ProjectBuildsPage,
});

const projectLogsRoute = createRoute({
  getParentRoute: () => projectLayoutRoute,
  path: '/logs',
  component: ProjectLogsPage,
});

const projectEnvRoute = createRoute({
  getParentRoute: () => projectLayoutRoute,
  path: '/env',
  component: ProjectEnvPage,
});

const projectSettingsRoute = createRoute({
  getParentRoute: () => projectLayoutRoute,
  path: '/settings',
  component: ProjectSettingsPage,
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
  defaultNotFoundComponent: NotFoundView,
  defaultErrorComponent: ErrorView,
  notFoundMode: 'root',
});

declare module '@tanstack/react-router' {
  interface Register {
    router: typeof router;
  }
}
