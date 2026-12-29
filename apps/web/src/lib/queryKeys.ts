export const queryKeys = {
  all: ['shipyard'] as const,
  health: () => ['shipyard', 'health'] as const,
  auth: {
    me: () => ['shipyard', 'auth', 'me'] as const,
  },
  github: {
    installation: () => ['shipyard', 'github', 'installation'] as const,
  },
  projects: {
    all: ['shipyard', 'projects'] as const,
    list: () => ['shipyard', 'projects', 'list'] as const,
    detail: (id: string) => ['shipyard', 'projects', id] as const,
  },
  deployments: {
    list: (projectId: string) => ['shipyard', 'deployments', projectId, 'list'] as const,
    detail: (id: string) => ['shipyard', 'deployments', id] as const,
  },
  builds: {
    list: (projectId: string) => ['shipyard', 'builds', projectId, 'list'] as const,
    detail: (id: string) => ['shipyard', 'builds', id] as const,
    logs: (id: string) => ['shipyard', 'builds', id, 'logs'] as const,
  },
  runtimeLogs: {
    list: (projectId: string, environment = 'production') =>
      ['shipyard', 'runtime-logs', projectId, environment] as const,
  },
  envVars: {
    list: (projectId: string, environment: string, target?: string) =>
      target
        ? (['shipyard', 'env', projectId, environment, target] as const)
        : (['shipyard', 'env', projectId, environment] as const),
  },
  telemetry: {
    project: (projectId: string, hours = 24) =>
      ['shipyard', 'telemetry', projectId, hours] as const,
    usage: () => ['shipyard', 'usage'] as const,
  },
  admin: {
    accessRequests: () => ['shipyard', 'admin', 'access-requests'] as const,
  },
};
