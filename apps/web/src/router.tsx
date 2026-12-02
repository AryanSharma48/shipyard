import {
  Outlet,
  createRootRoute,
  createRoute,
  createRouter,
  redirect,
} from '@tanstack/react-router';
import { DashboardLayout } from '@/components/layout/dashboard-layout';
import { ProjectLayout } from '@/components/layout/project-layout';
import { useAuthStore } from '@/lib/store/auth.store';
import { AuthCallbackPage } from '@/pages/auth-callback-page';
import { DashboardPage } from '@/pages/dashboard-page';
import { HomePage } from '@/pages/home-page';
import { LoginPage } from '@/pages/login-page';
import { NewProjectPage } from '@/pages/new-project-page';
import { ProjectDeploymentsPage } from '@/pages/project-deployments-page';
import { ProjectSettingsPage } from '@/pages/project-settings-page';

const rootRoute = createRootRoute({
  component: () => <Outlet />,
});

const indexRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/',
  component: HomePage,
});

const loginRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/login',
  component: LoginPage,
});

const authCallbackRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: '/auth/callback',
  component: AuthCallbackPage,
});

const authLayoutRoute = createRoute({
  getParentRoute: () => rootRoute,
  id: '_auth',
  beforeLoad: () => {
    const { isAuthenticated } = useAuthStore.getState();
    if (!isAuthenticated) {
      throw redirect({ to: '/login' });
    }
  },
  component: DashboardLayout,
});

const dashboardRoute = createRoute({
  getParentRoute: () => authLayoutRoute,
  path: '/dashboard',
  component: DashboardPage,
});

const newProjectRoute = createRoute({
  getParentRoute: () => authLayoutRoute,
  path: '/projects/new',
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

const projectSettingsRoute = createRoute({
  getParentRoute: () => projectLayoutRoute,
  path: '/settings',
  component: ProjectSettingsPage,
});

const routeTree = rootRoute.addChildren([
  indexRoute,
  loginRoute,
  authCallbackRoute,
  authLayoutRoute.addChildren([
    dashboardRoute,
    newProjectRoute,
    projectLayoutRoute.addChildren([projectDeploymentsRoute, projectSettingsRoute]),
  ]),
]);

export const router = createRouter({ routeTree });

declare module '@tanstack/react-router' {
  interface Register {
    router: typeof router;
  }
}
