import { useEffect, useState, type FormEvent } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { useNavigate, useParams } from '@tanstack/react-router';
import { toast } from 'sonner';
import { Skeleton } from '@/components/common/skeleton';
import { Alert } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Panel } from '@/components/ui/panel';
import { openGitHubAppPopup } from '@/lib/github-popup';
import { queryKeys } from '@/lib/queryKeys';
import { cn } from '@/lib/utils';
import {
  api,
  GITHUB_APP_INSTALL_URL,
  type ProjectMode,
  type RepoInspection,
  type UpdateProjectRequest,
} from '@/services/api';

export function ProjectSettingsPage() {
  const { projectId } = useParams({ strict: false }) as { projectId: string };
  const navigate = useNavigate();
  const queryClient = useQueryClient();

  const projectQuery = useQuery({
    queryKey: queryKeys.projects.detail(projectId),
    queryFn: () => api.getProject(projectId),
  });

  const telemetryQuery = useQuery({
    queryKey: queryKeys.telemetry.project(projectId, 24),
    queryFn: () => api.getProjectTelemetry(projectId, 24),
    enabled: Boolean(projectId),
  });

  const usageQuery = useQuery({
    queryKey: queryKeys.telemetry.usage(),
    queryFn: () => api.getUsage(),
  });

  const project = projectQuery.data;
  const [name, setName] = useState('');
  const [nameError, setNameError] = useState<string | null>(null);
  const [defaultBranch, setDefaultBranch] = useState('');
  const [rootDir, setRootDir] = useState('');
  const [projectMode, setProjectMode] = useState<ProjectMode>('backend');
  const [frontendRepoUrl, setFrontendRepoUrl] = useState('');
  const [frontendRootDir, setFrontendRootDir] = useState('');
  const [frontendBuildOutput, setFrontendBuildOutput] = useState('');
  const [backendRootDir, setBackendRootDir] = useState('');
  const [stripApiPrefix, setStripApiPrefix] = useState(false);
  const [edgeCacheEnabled, setEdgeCacheEnabled] = useState(true);
  const [evalGateEnabled, setEvalGateEnabled] = useState(true);
  const [subdomain, setSubdomain] = useState('');
  const [inspection, setInspection] = useState<RepoInspection | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);

  const projectIdVal = project?.id;
  const projectNameVal = project?.name;
  const projectBranchVal = project?.default_branch;
  const projectRootDirVal = project?.root_dir ?? '';
  const projectModeVal: ProjectMode = project?.project_mode ?? 'backend';
  const projectFrontendRepoVal = project?.frontend_repo_url ?? '';
  const projectFrontendRootVal = project?.frontend_root_dir ?? '';
  const projectFrontendOutputVal = project?.frontend_build_output ?? '';
  const projectBackendRootVal = project?.backend_root_dir ?? '';
  const projectStripPrefixVal = project?.strip_api_prefix ?? false;
  const projectEdgeCacheVal = project?.edge_cache_enabled ?? true;
  const projectEvalGateVal = project?.eval_gate_enabled ?? true;
  const projectSubdomainVal = project?.subdomain ?? '';

  useEffect(() => {
    if (projectIdVal) {
      setName(projectNameVal ?? '');
      setNameError(null);
      setDefaultBranch(projectBranchVal ?? '');
      setRootDir(projectRootDirVal);
      setProjectMode(projectModeVal);
      setFrontendRepoUrl(projectFrontendRepoVal);
      setFrontendRootDir(projectFrontendRootVal);
      setFrontendBuildOutput(projectFrontendOutputVal);
      setBackendRootDir(projectBackendRootVal);
      setStripApiPrefix(projectStripPrefixVal);
      setEdgeCacheEnabled(projectEdgeCacheVal);
      setEvalGateEnabled(projectEvalGateVal);
      setSubdomain(projectSubdomainVal);
    }
  }, [
    projectIdVal,
    projectNameVal,
    projectBranchVal,
    projectRootDirVal,
    projectModeVal,
    projectFrontendRepoVal,
    projectFrontendRootVal,
    projectFrontendOutputVal,
    projectBackendRootVal,
    projectStripPrefixVal,
    projectEdgeCacheVal,
    projectEvalGateVal,
    projectSubdomainVal,
  ]);

  const inspectMutation = useMutation({
    mutationFn: api.inspectRepo,
    onSuccess: (data) => {
      setInspection(data);
      toast.success('Repository re-inspected.');
    },
    onError: (err: { response?: { data?: { error?: string } } }) => {
      toast.error(err.response?.data?.error ?? 'Failed to inspect repository.');
    },
  });

  const updateMutation = useMutation({
    mutationFn: (payload: UpdateProjectRequest) => api.updateProject(projectId, payload),
    onSuccess: (updated) => {
      setNameError(null);
      queryClient.setQueryData(queryKeys.projects.detail(projectId), updated);
      queryClient.invalidateQueries({ queryKey: queryKeys.projects.list() });
      toast.success('Project settings saved.');
    },
    onError: (err: { response?: { status?: number; data?: { error?: string } } }) => {
      const msg = err.response?.data?.error ?? 'Failed to save settings.';
      if (err.response?.status === 409) {
        setNameError(msg);
      }
      toast.error(msg);
    },
  });

  const deleteMutation = useMutation({
    mutationFn: () => api.deleteProject(projectId),
    onSuccess: () => {
      queryClient.removeQueries({ queryKey: queryKeys.projects.detail(projectId) });
      queryClient.invalidateQueries({ queryKey: queryKeys.projects.list() });
      toast.success('Project deleted.');
      navigate({ to: '/dashboard', replace: true });
    },
    onError: (err: { response?: { data?: { error?: string } } }) => {
      toast.error(err.response?.data?.error ?? 'Failed to delete project.');
    },
  });

  if (projectQuery.isLoading) {
    return (
      <div className="max-w-2xl space-y-4">
        <Panel className="space-y-4 p-6">
          <Skeleton className="h-5 w-40" />
          <Skeleton className="h-10 w-full" />
          <Skeleton className="h-10 w-full" />
        </Panel>
      </div>
    );
  }

  if (projectQuery.isError || !project) {
    return (
      <Alert
        variant="danger"
        className="flex max-w-2xl flex-col justify-between gap-3 p-4 sm:flex-row sm:items-center"
      >
        <p>Project settings could not be loaded.</p>
        <Button variant="secondary" size="sm" onClick={() => projectQuery.refetch()}>
          Retry
        </Button>
      </Alert>
    );
  }

  const trimmedName = name.trim();
  const previewUrl = api.appUrl(subdomain.trim() || trimmedName || project.name);

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault();
    if (!trimmedName) {
      setNameError('Project name cannot be empty.');
      return;
    }
    const payload: UpdateProjectRequest = {
      name: trimmedName !== project.name ? trimmedName : undefined,
      default_branch: defaultBranch.trim() || project.default_branch,
      root_dir: rootDir.trim() ? rootDir.trim() : null,
    };
    const nextFeRepo = frontendRepoUrl.trim() || null;
    if (nextFeRepo !== (project.frontend_repo_url ?? null)) {
      payload.frontend_repo_url = nextFeRepo;
    }
    const nextFeRoot = frontendRootDir.trim() || null;
    if (nextFeRoot !== (project.frontend_root_dir ?? null)) {
      payload.frontend_root_dir = nextFeRoot;
    }
    const nextFeOut = frontendBuildOutput.trim() || null;
    if (nextFeOut !== (project.frontend_build_output ?? null)) {
      payload.frontend_build_output = nextFeOut;
    }
    const nextBeRoot = backendRootDir.trim() || null;
    if (nextBeRoot !== (project.backend_root_dir ?? null)) {
      payload.backend_root_dir = nextBeRoot;
    }
    if (stripApiPrefix !== (project.strip_api_prefix ?? false)) {
      payload.strip_api_prefix = stripApiPrefix;
    }
    if (edgeCacheEnabled !== (project.edge_cache_enabled ?? true)) {
      payload.edge_cache_enabled = edgeCacheEnabled;
    }
    if (evalGateEnabled !== (project.eval_gate_enabled ?? true)) {
      payload.eval_gate_enabled = evalGateEnabled;
    }
    const nextSub = subdomain.trim().toLowerCase() || null;
    if (nextSub !== (project.subdomain ?? null)) {
      payload.subdomain = nextSub;
    }
    updateMutation.mutate(payload);
  };

  const appConnected = project.github_installation_id != null;

  return (
    <div className="max-w-2xl space-y-6">
      <form onSubmit={handleSubmit}>
        <Panel className="space-y-5 p-6">
          <div>
            <h2 className="text-base font-semibold text-foreground">Project Configuration</h2>
            <p className="mt-1 text-xs text-muted">
              Rename your project (updates your live URL) or change the branch and monorepo root
              directory.
            </p>
          </div>

          <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
            <div className="space-y-1.5">
              <label htmlFor="settings-name" className="block text-sm font-medium text-foreground">
                Project Name
              </label>
              <Input
                id="settings-name"
                type="text"
                value={name}
                aria-invalid={nameError ? true : undefined}
                onChange={(e) => {
                  setName(e.target.value);
                  if (nameError) setNameError(null);
                }}
                className={nameError ? 'border-status-failed focus-visible:ring-status-failed' : ''}
              />
              {nameError ? (
                <p className="text-xs text-status-failed" role="alert">
                  {nameError}
                </p>
              ) : (
                <p className="truncate font-mono text-[11px] text-muted" title={previewUrl}>
                  Live URL: {previewUrl}
                </p>
              )}
            </div>
            <div className="space-y-1.5">
              <label
                htmlFor="settings-repo"
                className="block text-sm font-medium text-muted"
              >
                Repository (read-only)
              </label>
              <Input
                id="settings-repo"
                type="text"
                disabled
                value={project.repo_url}
                className="font-mono"
              />
            </div>
          </div>

          <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
            <div className="space-y-1.5">
              <label
                htmlFor="settings-branch"
                className="block text-sm font-medium text-foreground"
              >
                Default Branch
              </label>
              <Input
                id="settings-branch"
                type="text"
                value={defaultBranch}
                onChange={(e) => setDefaultBranch(e.target.value)}
                className="font-mono"
              />
            </div>

            {projectMode !== 'fullstack' && (
              <div className="space-y-1.5">
                <label
                  htmlFor="settings-root-dir"
                  className="block text-sm font-medium text-foreground"
                >
                  Root Directory
                </label>
                <div className="flex gap-2">
                  <Input
                    id="settings-root-dir"
                    type="text"
                    placeholder="(repository root)"
                    value={rootDir}
                    onChange={(e) => setRootDir(e.target.value)}
                    className="flex-1 font-mono"
                  />
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={inspectMutation.isPending}
                    aria-busy={inspectMutation.isPending}
                    onClick={() =>
                      inspectMutation.mutate({
                        repo_url: project.repo_url,
                        branch: defaultBranch.trim() || undefined,
                      })
                    }
                  >
                    {inspectMutation.isPending ? 'Inspecting…' : 'Inspect'}
                  </Button>
                </div>
              </div>
            )}
          </div>

          {projectMode !== 'fullstack' && inspection && (
            <div className="space-y-1.5 rounded-control border border-border bg-canvas p-3">
              <button
                type="button"
                aria-pressed={rootDir === ''}
                onClick={() => setRootDir('')}
                className={cn(
                  'flex w-full items-center justify-between rounded-control border px-2.5 py-1.5 text-xs',
                  rootDir === ''
                    ? 'border-border-strong bg-panel'
                    : 'border-border bg-panel/60 text-muted',
                )}
              >
                <span className="font-mono">/ (root)</span>
                {rootDir === '' && <span className="font-medium text-accent">Selected</span>}
              </button>
              {inspection.directories.map((dir) => (
                <button
                  key={dir.path}
                  type="button"
                  aria-pressed={rootDir === dir.path}
                  onClick={() => setRootDir(dir.path)}
                  className={cn(
                    'flex w-full items-center justify-between rounded-control border px-2.5 py-1.5 text-xs',
                    rootDir === dir.path
                      ? 'border-border-strong bg-panel'
                      : 'border-border bg-panel/60 text-muted',
                  )}
                >
                  <span className="font-mono">/{dir.path}</span>
                  <span className="flex items-center gap-2">
                    <span className="text-muted">
                      {dir.manifests.length > 0
                        ? dir.manifests.join(', ')
                        : (dir.runtime ?? (dir.deployable ? 'Deployable' : 'No manifest'))}
                    </span>
                    {rootDir === dir.path && (
                      <span className="font-medium text-accent">Selected</span>
                    )}
                  </span>
                </button>
              ))}
            </div>
          )}

          <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
            <div className="space-y-1.5">
              <label htmlFor="settings-mode" className="block text-sm font-medium text-muted">
                Project Mode (locked)
              </label>
              <Input
                id="settings-mode"
                type="text"
                disabled
                value={
                  projectMode === 'static'
                    ? 'Static Frontend'
                    : projectMode === 'fullstack'
                      ? 'Full-Stack'
                      : 'Backend Server'
                }
              />
              <p className="text-[11px] text-muted">
                Project mode cannot be changed after creation.
              </p>
            </div>
            <div className="space-y-1.5">
              <label
                htmlFor="settings-subdomain"
                className="block text-sm font-medium text-foreground"
              >
                Custom Subdomain
              </label>
              <Input
                id="settings-subdomain"
                type="text"
                placeholder="(uses project name)"
                value={subdomain}
                onChange={(e) => setSubdomain(e.target.value.toLowerCase())}
                className="font-mono"
              />
            </div>
          </div>

          {projectMode === 'static' && (
            <div className="space-y-1.5">
              <label
                htmlFor="settings-frontend-output"
                className="block text-sm font-medium text-foreground"
              >
                Build Output Directory <span className="font-normal text-muted">(optional)</span>
              </label>
              <Input
                id="settings-frontend-output"
                type="text"
                placeholder="dist (auto-detected)"
                value={frontendBuildOutput}
                onChange={(e) => setFrontendBuildOutput(e.target.value)}
                className="font-mono"
              />
            </div>
          )}

          {projectMode === 'fullstack' && (
            <div className="space-y-4 rounded-control border border-border bg-canvas p-4">
              <p className="text-xs font-semibold text-foreground">Full-Stack Configuration</p>
              <div className="space-y-1.5">
                <label
                  htmlFor="settings-frontend-repo"
                  className="block text-xs font-medium text-foreground"
                >
                  Frontend Repository URL
                </label>
                <Input
                  id="settings-frontend-repo"
                  type="url"
                  placeholder="Leave blank for monorepo"
                  value={frontendRepoUrl}
                  onChange={(e) => setFrontendRepoUrl(e.target.value)}
                  className="font-mono text-xs"
                />
              </div>
              <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                <div className="space-y-1.5">
                  <label
                    htmlFor="settings-frontend-root"
                    className="block text-xs font-medium text-foreground"
                  >
                    Frontend Root Directory
                  </label>
                  <Input
                    id="settings-frontend-root"
                    type="text"
                    placeholder="apps/web"
                    value={frontendRootDir}
                    onChange={(e) => setFrontendRootDir(e.target.value)}
                    className="font-mono text-xs"
                  />
                </div>
                <div className="space-y-1.5">
                  <label
                    htmlFor="settings-backend-root"
                    className="block text-xs font-medium text-foreground"
                  >
                    Backend Root Directory
                  </label>
                  <Input
                    id="settings-backend-root"
                    type="text"
                    placeholder="apps/api"
                    value={backendRootDir}
                    onChange={(e) => setBackendRootDir(e.target.value)}
                    className="font-mono text-xs"
                  />
                </div>
              </div>
              <div className="space-y-1.5">
                <label
                  htmlFor="settings-frontend-output"
                  className="block text-xs font-medium text-foreground"
                >
                  Build Output Directory
                </label>
                <Input
                  id="settings-frontend-output"
                  type="text"
                  placeholder="dist (auto-detected)"
                  value={frontendBuildOutput}
                  onChange={(e) => setFrontendBuildOutput(e.target.value)}
                  className="font-mono text-xs"
                />
              </div>
            </div>
          )}

          {(projectMode === 'backend' || projectMode === 'fullstack') && (
            <div className="space-y-3 rounded-control border border-border bg-canvas p-4">
              <label className="flex cursor-pointer items-start gap-2.5 text-xs text-foreground">
                <input
                  type="checkbox"
                  checked={edgeCacheEnabled}
                  onChange={(e) => setEdgeCacheEnabled(e.target.checked)}
                  className="mt-0.5 h-4 w-4 rounded border-border-strong accent-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent focus-visible:ring-offset-2 focus-visible:ring-offset-canvas"
                />
                <span>
                  <span className="block font-semibold text-foreground">
                    Cache GET API responses
                  </span>
                  <span className="block text-muted">
                    On by default to make responses faster and reduce overall limit consumption.
                    Uncheck to turn off.
                  </span>
                </span>
              </label>

              {edgeCacheEnabled && (
                <Alert variant="warning" role="note">
                  Caching is on by default for GET /api/* routes. It can cause old or shared data
                  in responses for private or live routes. Return{' '}
                  <code className="font-mono">Cache-Control: private, no-store</code> on those
                  routes, or turn this off.
                </Alert>
              )}

              {projectMode === 'fullstack' && (
                <label className="flex cursor-pointer items-start gap-2.5 text-xs text-foreground">
                  <input
                    type="checkbox"
                    checked={stripApiPrefix}
                    onChange={(e) => setStripApiPrefix(e.target.checked)}
                    className="mt-0.5 h-4 w-4 rounded border-border-strong accent-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent focus-visible:ring-offset-2 focus-visible:ring-offset-canvas"
                  />
                  <span>
                    <span className="block font-medium text-foreground">
                      Strip /api prefix when forwarding to backend
                    </span>
                    <span className="block text-muted">
                      Leave off if your backend routes already start with{' '}
                      <code className="font-mono">/api</code>.
                    </span>
                  </span>
                </label>
              )}

              <label className="flex cursor-pointer items-start gap-2.5 text-xs text-foreground">
                <input
                  type="checkbox"
                  checked={evalGateEnabled}
                  onChange={(e) => setEvalGateEnabled(e.target.checked)}
                  className="mt-0.5 h-4 w-4 rounded border-border-strong accent-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent focus-visible:ring-offset-2 focus-visible:ring-offset-canvas"
                />
                <span>
                  <span className="block font-medium text-foreground">
                    Gate deployments with shipyard.eval.json
                  </span>
                  <span className="block text-muted">
                    Run your eval suite after /health passes and block the traffic flip when cases
                    fail. Turn off to deploy without evals.
                  </span>
                </span>
              </label>
            </div>
          )}

          <div className="flex justify-end border-t border-border pt-4">
            <Button
              type="submit"
              variant="primary"
              size="md"
              disabled={updateMutation.isPending}
              aria-busy={updateMutation.isPending}
            >
              {updateMutation.isPending ? 'Saving...' : 'Save Changes'}
            </Button>
          </div>
        </Panel>
      </form>

      <Panel className="flex flex-col justify-between gap-4 p-6 sm:flex-row sm:items-center">
        <div>
          <div className="flex items-center gap-2">
            <h3 className="text-sm font-semibold text-foreground">Auto-Deploy on Push</h3>
            <span className="inline-flex items-center gap-1.5 rounded-full border border-border-strong bg-panel px-2.5 py-0.5 text-xs font-medium text-foreground">
              <span
                className={cn(
                  'h-1.5 w-1.5 shrink-0 rounded-full',
                  appConnected ? 'bg-status-healthy' : 'bg-status-queued',
                )}
              />
              {appConnected ? 'GitHub App Connected' : 'Not Connected'}
            </span>
          </div>
          <p className="mt-1 text-xs text-muted">
            {appConnected ? (
              <>
                Pushes to{' '}
                <span className="font-mono text-foreground">{project.default_branch}</span>{' '}
                automatically trigger a build and deployment.
              </>
            ) : (
              <>
                Install the Shipyard GitHub App on this repository so pushes to{' '}
                <span className="font-mono text-foreground">{project.default_branch}</span>{' '}
                automatically redeploy without clicking Trigger Deploy.
              </>
            )}
          </p>
        </div>
        {GITHUB_APP_INSTALL_URL && (
          <Button
            variant="secondary"
            size="sm"
            className="shrink-0"
            onClick={() =>
              openGitHubAppPopup(
                appConnected
                  ? `https://github.com/settings/installations/${project.github_installation_id}`
                  : GITHUB_APP_INSTALL_URL,
                () => {
                  queryClient.invalidateQueries({ queryKey: queryKeys.github.installation() });
                  queryClient.invalidateQueries({ queryKey: queryKeys.projects.detail(projectId) });
                },
              )
            }
          >
            {appConnected ? 'Manage GitHub App' : 'Install GitHub App'}
          </Button>
        )}
      </Panel>

      <Panel className="space-y-5 p-6">
        <div className="flex flex-col justify-between gap-2 sm:flex-row sm:items-center">
          <div>
            <h3 className="text-sm font-semibold text-foreground">Telemetry &amp; Compute Usage</h3>
            <p className="mt-1 text-xs text-muted">
              Edge traffic over the last 24 hours and your monthly compute hours.
            </p>
          </div>
          {project.project_mode === 'static' && (
            <span className="inline-flex w-fit items-center rounded-full border border-border-strong bg-panel px-2.5 py-0.5 text-xs font-medium text-foreground">
              Uncapped (Static)
            </span>
          )}
        </div>

        <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
          <div className="rounded-md border border-border bg-background p-3">
            <p className="text-[11px] uppercase tracking-wider text-muted">Requests (24h)</p>
            <p className="mt-1 font-mono text-lg font-semibold tabular-nums text-foreground">
              {telemetryQuery.data ? telemetryQuery.data.summary.request_count.toLocaleString() : '—'}
            </p>
          </div>
          <div className="rounded-md border border-border bg-background p-3">
            <p className="text-[11px] uppercase tracking-wider text-muted">Error Rate</p>
            <p className="mt-1 font-mono text-lg font-semibold tabular-nums text-foreground">
              {telemetryQuery.data ? `${telemetryQuery.data.summary.error_rate.toFixed(1)}%` : '—'}
            </p>
          </div>
          <div className="rounded-md border border-border bg-background p-3">
            <p className="text-[11px] uppercase tracking-wider text-muted">Avg Latency</p>
            <p className="mt-1 font-mono text-lg font-semibold tabular-nums text-foreground">
              {telemetryQuery.data
                ? `${Math.round(telemetryQuery.data.summary.avg_latency_ms)} ms`
                : '—'}
            </p>
          </div>
          <div className="rounded-md border border-border bg-background p-3">
            <p className="text-[11px] uppercase tracking-wider text-muted">Cache Hit Rate</p>
            <p className="mt-1 font-mono text-lg font-semibold tabular-nums text-foreground">
              {telemetryQuery.data ? `${telemetryQuery.data.summary.cache_hit_rate.toFixed(1)}%` : '—'}
            </p>
          </div>
        </div>

        <div className="border-t border-border pt-4">
          {project.project_mode === 'static' ? (
            <p className="text-xs text-muted">
              Static projects are served from Cloudflare R2 and stay live 24/7 without counting
              toward your monthly compute cap.
            </p>
          ) : usageQuery.data ? (
            <div className="space-y-2">
              <div className="flex flex-wrap items-end justify-between gap-2">
                <div>
                  <p className="text-[11px] uppercase tracking-wider text-muted">
                    Monthly Compute Hours
                  </p>
                  <p className="mt-0.5 font-mono text-xl font-semibold tabular-nums text-foreground">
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
                <span className="font-mono text-xs tabular-nums text-muted">
                  {usageQuery.data.wake_count} wake{usageQuery.data.wake_count === 1 ? '' : 's'} ·{' '}
                  {usageQuery.data.active_tasks} active
                </span>
              </div>
              {usageQuery.data.usage_percent !== null && (
                <div className="h-1.5 w-full overflow-hidden rounded-full bg-border">
                  <div
                    className="h-full rounded-full bg-foreground transition-all"
                    style={{ width: `${Math.min(100, Math.max(0, usageQuery.data.usage_percent))}%` }}
                  />
                </div>
              )}
            </div>
          ) : (
            <p className="text-xs text-muted">Loading monthly compute usage...</p>
          )}
        </div>
      </Panel>

      <Panel className="flex flex-col justify-between gap-4 border-danger-border p-6 sm:flex-row sm:items-center">
        <div>
          <h3 className="text-sm font-semibold text-foreground">Danger Zone</h3>
          <p className="mt-1 text-xs text-muted">
            Permanently delete <span className="font-mono text-foreground">{project.name}</span>{' '}
            and its build, deployment, and environment history.
          </p>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          {confirmDelete ? (
            <>
              <Button variant="secondary" size="sm" onClick={() => setConfirmDelete(false)}>
                Cancel
              </Button>
              <Button
                variant="danger"
                size="sm"
                disabled={deleteMutation.isPending}
                aria-busy={deleteMutation.isPending}
                onClick={() => deleteMutation.mutate()}
              >
                {deleteMutation.isPending ? 'Deleting...' : 'Confirm Delete'}
              </Button>
            </>
          ) : (
            <Button variant="secondary-danger" size="sm" onClick={() => setConfirmDelete(true)}>
              Delete Project
            </Button>
          )}
        </div>
      </Panel>
    </div>
  );
}
