import {
  useEffect,
  useRef,
  useState,
  type ChangeEvent,
  type ClipboardEvent,
  type FormEvent,
} from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link } from '@tanstack/react-router';
import { toast } from 'sonner';
import { StatusBadge } from '@/components/common/status-badge';
import { Alert } from '@/components/ui/alert';
import { Button, buttonVariants } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { PageHeader } from '@/components/ui/page-header';
import { Panel } from '@/components/ui/panel';
import { parseDotEnv, POSIX_ENV_KEY_RE, type ParsedEnvEntry } from '@/lib/env-parser';
import { EVAL_CONFIG_FILENAME, MINIMAL_EVAL_CONFIG_TEMPLATE } from '@/lib/eval-template';
import { notifyAndCloseIfGitHubPopup, openGitHubAppPopup } from '@/lib/github-popup';
import { queryKeys } from '@/lib/queryKeys';
import { cn, parseRepoInput, shortSha } from '@/lib/utils';
import {
  api,
  createManualBuildBatchId,
  GITHUB_APP_INSTALL_URL,
  isMonorepoFullstack,
  type Build,
  type GitHubInstallationRepo,
  type Project,
  type ProjectMode,
  type RepoInspection,
} from '@/services/api';

const ACTIVE_BUILD_STATUSES = new Set(['queued', 'building']);
const FAILED_BUILD_STATUSES = new Set(['failed', 'cancelled']);
const ACTIVE_DEPLOY_STATUSES = new Set([
  'queued',
  'deploying',
  'verifying',
  'rolling_back',
  'rollingback',
]);
const FAILED_DEPLOY_STATUSES = new Set(['failed', 'rolled_back', 'rolledback']);
const MAX_ENV_FILE_BYTES = 1_000_000;
const AUTO_INSPECT_DEBOUNCE_MS = 450;

interface DraftEnvRow {
  id: string;
  key: string;
  value: string;
  showValue: boolean;
}

interface DeploySession {
  project: Project;
  build: Build | null;
  frontendBuild?: Build | null;
  envError: string | null;
  buildError: string | null;
}

function suggestFullstackDirs(inspection: RepoInspection | null): {
  frontendDir: string;
  backendDir: string;
} {
  const deployable = inspection?.directories.filter((d) => d.deployable) ?? [];
  const frontendCandidate =
    deployable.find((d) => d.is_static === true) ??
    deployable.find(
      (d) => d.runtime === 'node' && /(^|\/)(frontend|web|client|ui|site)$/i.test(d.path),
    ) ??
    (deployable.filter((d) => d.runtime === 'node').length === 1 &&
    deployable.some((d) => d.runtime !== 'node')
      ? deployable.find((d) => d.runtime === 'node')
      : undefined);

  const backendCandidate =
    deployable.find((d) => d.path !== frontendCandidate?.path && d.is_static === false) ??
    deployable.find(
      (d) =>
        d.path !== frontendCandidate?.path &&
        (d.runtime !== 'node' || /(^|\/)(backend|api|server)$/i.test(d.path)),
    );

  return {
    frontendDir: frontendCandidate?.path ?? '',
    backendDir: backendCandidate?.path ?? '',
  };
}

type StepState = 'pending' | 'active' | 'done' | 'failed';

function createDraftRow(key = '', value = ''): DraftEnvRow {
  return { id: `env-${Date.now()}-${Math.random()}`, key, value, showValue: true };
}

function suggestNameFromRepoUrl(url: string): string {
  const cleaned = url.trim().replace(/\/+$/, '').replace(/\.git$/, '');
  const parts = cleaned.split('/');
  return (parts[parts.length - 1] || '').toLowerCase();
}

function initialRepoUrlFromSearch(): string {
  const raw = new URLSearchParams(window.location.search).get('repo_url')?.trim() ?? '';
  const parsed = parseRepoInput(raw);
  return parsed ? `https://github.com/${parsed.owner}/${parsed.repo}` : '';
}

function normalizeInspectKey(repoUrl: string, branch: string): string | null {
  const parsed = parseRepoInput(repoUrl);
  if (!parsed) return null;
  return `${parsed.owner.toLowerCase()}/${parsed.repo.toLowerCase()}@${branch.trim()}`;
}

function formatElapsed(startIso?: string | null, nowMs?: number): string | null {
  if (!startIso || nowMs == null) return null;
  const diffSec = Math.max(0, Math.floor((nowMs - new Date(startIso).getTime()) / 1000));
  if (diffSec < 60) return `${diffSec}s`;
  const mins = Math.floor(diffSec / 60);
  const secs = diffSec % 60;
  return `${mins}m ${secs}s`;
}

function evalPassRateLabel(rate?: number | null): string | null {
  if (typeof rate !== 'number' || Number.isNaN(rate)) return null;
  return `${Math.round(rate * 100)}%`;
}

function StepTab({
  label,
  subtitle,
  state,
}: {
  label: string;
  subtitle: string;
  state: StepState;
}) {
  const stateLabel =
    state === 'active' ? 'In progress' : state === 'done' ? 'Done' : state === 'failed' ? 'Failed' : 'Pending';

  return (
    <div
      data-step-state={state}
      className={cn(
        'rounded-card border px-3.5 py-3 transition-colors duration-150',
        state === 'active' && 'border-border-strong bg-panel shadow-card',
        state === 'done' && 'border-success-border bg-success-surface',
        state === 'failed' && 'border-danger-border bg-danger-surface',
        state === 'pending' && 'border-border bg-canvas/60 opacity-70',
      )}
    >
      <div className="flex items-center justify-between gap-2">
        <p className="text-xs font-semibold text-foreground">{label}</p>
        <span className="text-[11px] font-medium text-muted">{stateLabel}</span>
      </div>
      <p className="mt-0.5 truncate text-[11px] text-muted">{subtitle}</p>
    </div>
  );
}

function FirstDeploymentProgress({ session }: { session: DeploySession }) {
  const { project, build: initialBuild, frontendBuild: initialFeBuild, envError, buildError } =
    session;
  const trackSeparateFrontend = Boolean(
    initialFeBuild && (!initialBuild || initialFeBuild.id !== initialBuild.id),
  );

  const buildQuery = useQuery({
    queryKey: initialBuild ? queryKeys.builds.detail(initialBuild.id) : ['shipyard', 'builds', 'none'],
    queryFn: () => api.getBuild(initialBuild!.id),
    enabled: Boolean(initialBuild),
    initialData: initialBuild ?? undefined,
    refetchInterval: (query) => {
      const status = query.state.data?.status.toLowerCase() ?? '';
      return ACTIVE_BUILD_STATUSES.has(status) ? 3000 : false;
    },
  });

  const feBuildQuery = useQuery({
    queryKey:
      trackSeparateFrontend && initialFeBuild
        ? queryKeys.builds.detail(initialFeBuild.id)
        : ['shipyard', 'builds', 'fe-none'],
    queryFn: () => api.getBuild(initialFeBuild!.id),
    enabled: trackSeparateFrontend,
    initialData: trackSeparateFrontend ? (initialFeBuild ?? undefined) : undefined,
    refetchInterval: (query) => {
      const status = query.state.data?.status.toLowerCase() ?? '';
      return ACTIVE_BUILD_STATUSES.has(status) ? 3000 : false;
    },
  });

  const build = buildQuery.data ?? initialBuild;
  const feBuild = trackSeparateFrontend ? (feBuildQuery.data ?? initialFeBuild) : null;
  const primaryStatus = build?.status.toLowerCase() ?? '';
  const feStatus = feBuild?.status.toLowerCase() ?? '';
  const buildStatus =
    primaryStatus === 'building' || feStatus === 'building' ? 'building' : primaryStatus;
  const isBuildActive =
    (Boolean(build) && ACTIVE_BUILD_STATUSES.has(primaryStatus)) ||
    (Boolean(feBuild) && ACTIVE_BUILD_STATUSES.has(feStatus));
  const isBuildSucceeded =
    primaryStatus === 'succeeded' && (!feBuild || feStatus === 'succeeded');
  const isBuildFailed =
    Boolean(buildError) ||
    FAILED_BUILD_STATUSES.has(primaryStatus) ||
    (Boolean(feBuild) && FAILED_BUILD_STATUSES.has(feStatus));
  const failedBuildRecord =
    feBuild && FAILED_BUILD_STATUSES.has(feStatus) ? feBuild : build;

  const deploymentsQuery = useQuery({
    queryKey: queryKeys.deployments.list(project.id),
    queryFn: () => api.listProjectDeployments(project.id),
    enabled: isBuildSucceeded,
    refetchInterval: (query) => {
      const list = query.state.data ?? [];
      const linked = list.find((d) => build && d.build_id === build.id) ?? list[0];
      if (!linked) return 3000;
      return ACTIVE_DEPLOY_STATUSES.has(linked.status.toLowerCase()) ? 3000 : false;
    },
  });

  const deployments = deploymentsQuery.data ?? [];
  const linkedDeployment = build
    ? (deployments.find((d) => d.build_id === build.id) ?? deployments[0])
    : deployments[0];
  const deployStatus = linkedDeployment?.status.toLowerCase() ?? '';

  const isLive = isBuildSucceeded && deployStatus === 'healthy';
  const isDeployFailed = isBuildSucceeded && FAILED_DEPLOY_STATUSES.has(deployStatus);
  const isDeployActive = isBuildSucceeded && !isLive && !isDeployFailed;
  const isInProgress = isBuildActive || isDeployActive;

  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!isInProgress) return;
    setNow(Date.now());
    const id = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [isInProgress]);

  const buildingState: StepState = isBuildFailed
    ? 'failed'
    : isBuildSucceeded
      ? 'done'
      : 'active';
  const deployingState: StepState = isDeployFailed
    ? 'failed'
    : isLive
      ? 'done'
      : isDeployActive
        ? 'active'
        : 'pending';
  const liveState: StepState = isLive ? 'done' : 'pending';

  const liveUrl = api.appUrl(project);
  const elapsed = isBuildActive
    ? formatElapsed(build?.started_at ?? build?.created_at, now)
    : isDeployActive
      ? formatElapsed(
          linkedDeployment?.started_at ?? linkedDeployment?.created_at ?? build?.finished_at,
          now,
        )
      : null;

  return (
    <div className="max-w-2xl space-y-6">
      <div>
        <Link
          to="/dashboard"
          className="mb-3 inline-flex items-center text-xs text-muted hover:text-foreground"
        >
          Back to projects
        </Link>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h1 className="font-serif text-3xl font-medium tracking-[-0.02em] text-foreground sm:text-4xl">
              {project.name}
            </h1>
            <p className="mt-1 font-mono text-xs text-muted">{project.repo_url}</p>
          </div>
          {build && (
            <div className="flex items-center gap-3 font-mono text-xs text-muted">
              <span>{build.branch}</span>
              {build.commit_sha && <span>{shortSha(build.commit_sha)}</span>}
            </div>
          )}
        </div>
      </div>

      {envError && (
        <Alert variant="warning">
          Environment variables could not be saved ({envError}). You can add them anytime from{' '}
          <Link
            to="/projects/$projectId/env"
            params={{ projectId: project.id }}
            className="font-medium underline"
          >
            Project Environment Variables
          </Link>
          .
        </Alert>
      )}

      <div className="grid grid-cols-1 gap-3 sm:grid-cols-3" role="status" aria-live="polite">
        <StepTab
          label="Building"
          subtitle={
            buildingState === 'done'
              ? 'Image ready'
              : buildingState === 'failed'
                ? 'Build failed'
                : buildStatus === 'building'
                  ? 'Compiling & packing'
                  : 'Queued'
          }
          state={buildingState}
        />
        <StepTab
          label="Deploying"
          subtitle={
            deployingState === 'done'
              ? 'Container healthy'
              : deployingState === 'failed'
                ? 'Deploy failed'
                : deployingState === 'active'
                  ? deployStatus === 'verifying'
                    ? 'Verifying health'
                    : 'Starting container'
                  : 'Waiting for build'
          }
          state={deployingState}
        />
        <StepTab
          label="Live"
          subtitle={liveState === 'done' ? 'Ready to visit' : 'Pending deploy'}
          state={liveState}
        />
      </div>

      {isLive ? (
        <Panel className="space-y-5 border-success-border p-6">
          <div className="space-y-1">
            <h2 className="font-serif text-2xl font-medium tracking-[-0.02em] text-foreground">
              Your app is live!
            </h2>
            <p className="text-sm text-muted">
              {project.name} has been built, deployed, and passed health checks. You can manage
              deployments, logs, and environment variables from the project dashboard.
            </p>
            {linkedDeployment?.eval_status && (
              <div className="flex flex-wrap items-center gap-2 text-xs text-muted">
                <StatusBadge status={linkedDeployment.eval_status} />
                {evalPassRateLabel(linkedDeployment.eval_pass_rate) && (
                  <span>Eval pass rate {evalPassRateLabel(linkedDeployment.eval_pass_rate)}</span>
                )}
              </div>
            )}
          </div>

          <div className="flex flex-col justify-between gap-3 rounded-control border border-border bg-canvas px-4 py-3 sm:flex-row sm:items-center">
            <a
              href={liveUrl}
              target="_blank"
              rel="noreferrer"
              className="truncate font-mono text-sm text-accent underline-offset-2 hover:underline"
            >
              {liveUrl}
            </a>
            <div className="flex shrink-0 items-center gap-2">
              <Button
                variant="secondary"
                size="sm"
                onClick={() => {
                  navigator.clipboard.writeText(liveUrl);
                  toast.success('Live URL copied.');
                }}
              >
                Copy URL
              </Button>
              <a
                href={liveUrl}
                target="_blank"
                rel="noreferrer"
                className={buttonVariants({ variant: 'secondary', size: 'sm' })}
              >
                Open App
              </a>
            </div>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-3 border-t border-border pt-4">
            <Link
              to="/projects/$projectId/builds"
              params={{ projectId: project.id }}
              className={buttonVariants({ variant: 'secondary', size: 'sm' })}
            >
              See Logs
            </Link>
            <Link
              to="/projects/$projectId"
              params={{ projectId: project.id }}
              className={buttonVariants({ variant: 'primary', size: 'sm' })}
            >
              Continue to Dashboard
            </Link>
          </div>
        </Panel>
      ) : isBuildFailed || isDeployFailed ? (
        <Panel className="space-y-4 border-danger-border p-6">
          <div className="space-y-1">
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="text-base font-semibold text-foreground">
                {isBuildFailed ? 'Build failed' : 'Deployment failed'}
              </h2>
              {failedBuildRecord && isBuildFailed && (
                <StatusBadge status={failedBuildRecord.status} />
              )}
              {linkedDeployment && isDeployFailed && (
                <StatusBadge status={linkedDeployment.status} />
              )}
              {linkedDeployment?.eval_status && isDeployFailed && (
                <StatusBadge status={linkedDeployment.eval_status} />
              )}
            </div>
            <p className="text-xs leading-relaxed text-muted">
              {buildError ||
                (isBuildFailed
                  ? failedBuildRecord?.failure_reason
                  : linkedDeployment?.failure_reason) ||
                'Check the build logs in the project dashboard for details.'}
            </p>
            {linkedDeployment?.eval_status && evalPassRateLabel(linkedDeployment.eval_pass_rate) && (
              <p className="text-xs font-medium text-muted">
                Eval pass rate: {evalPassRateLabel(linkedDeployment.eval_pass_rate)}
              </p>
            )}
          </div>

          <div className="flex flex-wrap items-center justify-end gap-2.5 border-t border-border pt-4">
            <Link
              to="/projects/$projectId/builds"
              params={{ projectId: project.id }}
              className={buttonVariants({ variant: 'secondary', size: 'sm' })}
            >
              See Logs
            </Link>
            <Link
              to="/projects/$projectId"
              params={{ projectId: project.id }}
              className={buttonVariants({ variant: 'primary', size: 'sm' })}
            >
              Go to Dashboard
            </Link>
          </div>
        </Panel>
      ) : (
        <Panel className="space-y-5 p-6">
          <div className="flex items-start justify-between gap-4">
            <div className="min-w-0 space-y-1">
              <div className="flex flex-wrap items-center gap-2">
                <h2 className="text-base font-semibold text-foreground">
                  {isBuildActive
                    ? buildStatus === 'building'
                      ? 'Building your application...'
                      : 'Build queued...'
                    : deployStatus === 'verifying'
                      ? 'Verifying deployment health...'
                      : 'Deploying your application...'}
                </h2>
                {isBuildActive && build && <StatusBadge status={build.status} />}
                {isDeployActive && linkedDeployment && (
                  <StatusBadge status={linkedDeployment.status} />
                )}
              </div>
              <p className="text-xs leading-relaxed text-muted">
                {isBuildActive
                  ? 'Building your container image. Your live URL will appear here once the deployment is healthy.'
                  : 'Image built — starting your container and running health checks.'}
              </p>
            </div>
            {elapsed && (
              <span className="shrink-0 font-mono text-xs tabular-nums text-muted">{elapsed}</span>
            )}
          </div>

          <div className="flex flex-wrap items-center justify-between gap-3 border-t border-border pt-3">
            <Link
              to="/projects/$projectId/builds"
              params={{ projectId: project.id }}
              className={buttonVariants({ variant: 'secondary', size: 'sm' })}
            >
              See Logs
            </Link>
            <Link
              to="/projects/$projectId"
              params={{ projectId: project.id }}
              className="text-xs font-medium text-muted hover:text-foreground"
            >
              Go to Dashboard
            </Link>
          </div>
        </Panel>
      )}
    </div>
  );
}

export function NewProjectPage() {
  const queryClient = useQueryClient();

  const initialRepoUrl = useRef(initialRepoUrlFromSearch());
  const evalsFromLink = useRef(
    (() => {
      const raw = new URLSearchParams(window.location.search).get('evals');
      return raw === '1' || raw === 'true';
    })(),
  ).current;
  const fullstackFromLink = useRef(
    new URLSearchParams(window.location.search).get('mode') === 'fullstack',
  ).current;
  const lastInspectedKeyRef = useRef<string | null>(null);
  const inspectRequestIdRef = useRef(0);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const evalsSectionRef = useRef<HTMLElement>(null);
  const feFileInputRef = useRef<HTMLInputElement>(null);
  const evalsScrolledRef = useRef(false);

  const [repoUrl, setRepoUrl] = useState(() => initialRepoUrl.current);
  const [branch, setBranch] = useState('main');
  const [name, setName] = useState(() => suggestNameFromRepoUrl(initialRepoUrl.current));
  const [rootDir, setRootDir] = useState<string>('');
  const [appLayout, setAppLayout] = useState<'single' | 'fullstack'>(() =>
    fullstackFromLink ? 'fullstack' : 'single',
  );
  const [fallbackRuntime, setFallbackRuntime] = useState<'static' | 'backend' | null>(null);
  const [frontendRepoUrl, setFrontendRepoUrl] = useState('');
  const [frontendRootDir, setFrontendRootDir] = useState('');
  const [frontendBuildOutput, setFrontendBuildOutput] = useState('');
  const [backendRootDir, setBackendRootDir] = useState('');
  const [stripApiPrefix, setStripApiPrefix] = useState(false);
  const [edgeCacheEnabled, setEdgeCacheEnabled] = useState(true);
  const [evalsEnabled, setEvalsEnabled] = useState(evalsFromLink);
  const [subdomain, setSubdomain] = useState('');
  const [inspection, setInspection] = useState<RepoInspection | null>(null);
  const [inspectError, setInspectError] = useState<string | null>(null);
  const [inspectErrorStatus, setInspectErrorStatus] = useState<number | null>(null);
  const [repoFilter, setRepoFilter] = useState('');
  const [useManualUrl, setUseManualUrl] = useState(() => Boolean(initialRepoUrl.current));
  const [envDrafts, setEnvDrafts] = useState<DraftEnvRow[]>([]);
  const [frontendEnvDrafts, setFrontendEnvDrafts] = useState<DraftEnvRow[]>([]);
  const [deploySession, setDeploySession] = useState<DeploySession | null>(null);

  const installationQuery = useQuery({
    queryKey: queryKeys.github.installation(),
    queryFn: api.getGithubInstallation,
    staleTime: 60_000,
  });

  const inspectMutation = useMutation({
    mutationFn: async (input: { repo_url: string; branch?: string; requestId: number }) => {
      const data = await api.inspectRepo({
        repo_url: input.repo_url,
        branch: input.branch,
      });
      return { data, requestId: input.requestId };
    },
    onSuccess: ({ data, requestId }) => {
      if (requestId !== inspectRequestIdRef.current) return;
      setInspection(data);
      setInspectError(null);
      setInspectErrorStatus(null);
      setFallbackRuntime(null);
      if (data.branch) {
        setBranch(data.branch);
        const resolvedKey = normalizeInspectKey(data.repo_url, data.branch);
        if (resolvedKey) lastInspectedKeyRef.current = resolvedKey;
      }
      setName((prev) => (prev.trim() ? prev : suggestNameFromRepoUrl(data.repo_url)));
      if (data.has_eval_config) {
        setEvalsEnabled(true);
      }
      if (data.suggested_root_dir) {
        setRootDir(data.suggested_root_dir === '.' ? '' : data.suggested_root_dir);
      } else if (data.root_deployable) {
        setRootDir('');
      }
      const suggestedFs = suggestFullstackDirs(data);
      if (suggestedFs.frontendDir) {
        setFrontendRootDir((prev) => (prev.trim() ? prev : suggestedFs.frontendDir));
      }
      if (suggestedFs.backendDir) {
        setBackendRootDir((prev) => (prev.trim() ? prev : suggestedFs.backendDir));
      }
    },
    onError: (
      err: { response?: { status?: number; data?: { error?: string } }; message?: string },
      vars,
    ) => {
      if (vars.requestId !== inspectRequestIdRef.current) return;
      const status = err.response?.status ?? null;
      setInspection(null);
      setInspectErrorStatus(status);
      if (status !== null && status >= 400 && status < 500 && status !== 429) {
        setFallbackRuntime(null);
      }
      setInspectError(
        err.response?.data?.error ?? err.message ?? 'Failed to inspect repository.',
      );
    },
  });

  const runInspect = (targetRepoUrl: string, targetBranch: string, key: string) => {
    lastInspectedKeyRef.current = key;
    const requestId = ++inspectRequestIdRef.current;
    setInspectError(null);
    setInspectErrorStatus(null);
    inspectMutation.mutate({
      repo_url: targetRepoUrl.trim(),
      branch: targetBranch.trim() || undefined,
      requestId,
    });
  };

  useEffect(() => {
    notifyAndCloseIfGitHubPopup();
  }, []);

  useEffect(() => {
    if (!evalsFromLink || evalsScrolledRef.current) return;
    const el = evalsSectionRef.current;
    if (!el) return;
    evalsScrolledRef.current = true;
    if (typeof el.scrollIntoView !== 'function') return;
    const reduceMotion =
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    el.scrollIntoView({ behavior: reduceMotion ? 'auto' : 'smooth', block: 'center' });
  });

  // Auto-inspect whenever a valid GitHub repo URL + branch is entered or prefilled.
  useEffect(() => {
    const key = normalizeInspectKey(repoUrl, branch);
    if (!key) {
      lastInspectedKeyRef.current = null;
      setInspection(null);
      setInspectError(null);
      setInspectErrorStatus(null);
      return;
    }
    if (key === lastInspectedKeyRef.current) return;

    const delay =
      repoUrl === initialRepoUrl.current && !inspection ? 0 : AUTO_INSPECT_DEBOUNCE_MS;
    const timer = window.setTimeout(() => {
      runInspect(repoUrl, branch, key);
    }, delay);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoUrl, branch]);

  const createMutation = useMutation({
    mutationFn: async (input: {
      project: Parameters<typeof api.createProject>[0];
      envVariables: Record<string, string>;
      frontendEnvVariables: Record<string, string>;
    }) => {
      const project = await api.createProject(input.project);
      let envError: string | null = null;
      const isFullstackProj = project.project_mode === 'fullstack';
      if (isFullstackProj) {
        try {
          if (Object.keys(input.frontendEnvVariables).length > 0) {
            await api.upsertEnvVars(project.id, {
              environment: 'production',
              target: 'frontend',
              variables: input.frontendEnvVariables,
            });
          }
          if (Object.keys(input.envVariables).length > 0) {
            await api.upsertEnvVars(project.id, {
              environment: 'production',
              target: 'backend',
              variables: input.envVariables,
            });
          }
        } catch (err) {
          const apiErr = err as { response?: { data?: { error?: string } }; message?: string };
          envError =
            apiErr.response?.data?.error ?? apiErr.message ?? 'Could not save environment variables.';
        }
      } else if (Object.keys(input.envVariables).length > 0) {
        try {
          await api.upsertEnvVars(project.id, {
            environment: 'production',
            variables: input.envVariables,
          });
        } catch (err) {
          const apiErr = err as { response?: { data?: { error?: string } }; message?: string };
          envError =
            apiErr.response?.data?.error ?? apiErr.message ?? 'Could not save environment variables.';
        }
      }

      let build: Build | null = null;
      let frontendBuild: Build | null = null;
      let buildError: string | null = null;
      const mode = project.project_mode ?? 'backend';
      try {
        if (mode === 'fullstack') {
          const deliveryId = isMonorepoFullstack(project)
            ? createManualBuildBatchId()
            : undefined;
          const [feRes, beRes] = await Promise.allSettled([
            api.triggerProjectBuild(project.id, {
              target: 'frontend',
              ...(deliveryId ? { delivery_id: deliveryId } : {}),
            }),
            api.triggerProjectBuild(project.id, {
              target: 'backend',
              ...(deliveryId ? { delivery_id: deliveryId } : {}),
            }),
          ]);
          const feBuild = feRes.status === 'fulfilled' ? feRes.value : null;
          const beBuild = beRes.status === 'fulfilled' ? beRes.value : null;
          frontendBuild = feBuild;
          build = beBuild ?? feBuild;
          const errors: string[] = [];
          if (feRes.status === 'rejected') {
            errors.push(`frontend: ${(feRes.reason as { message?: string })?.message ?? 'failed'}`);
          }
          if (beRes.status === 'rejected') {
            errors.push(`backend: ${(beRes.reason as { message?: string })?.message ?? 'failed'}`);
          }
          if (errors.length > 0) {
            buildError = `Could not queue ${errors.join('; ')}.`;
          }
        } else {
          build = await api.triggerProjectBuild(project.id, {
            target: mode === 'static' ? 'frontend' : 'backend',
          });
        }
      } catch (err) {
        const apiErr = err as { response?: { data?: { error?: string } }; message?: string };
        buildError = apiErr.response?.data?.error ?? apiErr.message ?? 'Could not queue initial build.';
      }
      return { project, build, frontendBuild, envError, buildError };
    },
    onSuccess: (result) => {
      queryClient.invalidateQueries({ queryKey: queryKeys.projects.list() });
      queryClient.invalidateQueries({ queryKey: queryKeys.builds.list(result.project.id) });
      queryClient.invalidateQueries({ queryKey: queryKeys.deployments.list(result.project.id) });
      if (result.buildError) {
        toast.warning(
          `Project "${result.project.name}" created, but initial deploy failed to start: ${result.buildError}`,
        );
      } else if (result.envError) {
        toast.warning(`Project created, but env vars failed to save: ${result.envError}`);
      } else {
        toast.success(`Deployment started for "${result.project.name}".`);
      }
      setDeploySession(result);
    },
    onError: (err: { response?: { data?: { error?: string } } }) => {
      toast.error(err.response?.data?.error ?? 'Failed to create project.');
    },
  });

  const handleSelectRepo = (repo: GitHubInstallationRepo) => {
    const nextBranch = repo.default_branch || 'main';
    setRepoUrl(repo.html_url);
    setBranch(nextBranch);
    setName(suggestNameFromRepoUrl(repo.html_url));
    setRootDir('');
    setFrontendRootDir('');
    setBackendRootDir('');
    setFallbackRuntime(null);
    setInspection(null);
    const key = normalizeInspectKey(repo.html_url, nextBranch);
    if (key) {
      runInspect(repo.html_url, nextBranch, key);
    }
  };

  const applyParsedEnvEntries = (
    entries: ParsedEnvEntry[],
    skipped: number,
    targetDraftId?: string,
    scope: 'default' | 'frontend' = 'default',
  ) => {
    const currentRows = scope === 'frontend' ? frontendEnvDrafts : envDrafts;
    const setRows = scope === 'frontend' ? setFrontendEnvDrafts : setEnvDrafts;
    const draftUpdates = new Map<string, string>();
    const existingKeys = new Set(currentRows.map((row) => row.key.trim()).filter(Boolean));
    const newEntries: ParsedEnvEntry[] = [];

    for (const entry of entries) {
      if (existingKeys.has(entry.key)) {
        draftUpdates.set(entry.key, entry.value);
      } else {
        newEntries.push(entry);
      }
    }

    const newRows = newEntries.map((entry) => createDraftRow(entry.key, entry.value));
    const nextDrafts = currentRows.map((row) => {
      const updated = draftUpdates.get(row.key.trim());
      return updated !== undefined ? { ...row, value: updated } : row;
    });

    if (targetDraftId) {
      const targetIdx = nextDrafts.findIndex((row) => row.id === targetDraftId);
      const targetRow = targetIdx >= 0 ? nextDrafts[targetIdx] : undefined;
      if (targetRow && !targetRow.key.trim() && !targetRow.value) {
        nextDrafts.splice(targetIdx, 1, ...newRows);
      } else if (newRows.length > 0) {
        nextDrafts.push(...newRows);
      }
    } else if (
      nextDrafts.length === 1 &&
      !nextDrafts[0].key.trim() &&
      !nextDrafts[0].value &&
      newRows.length > 0
    ) {
      nextDrafts.splice(0, 1, ...newRows);
    } else if (newRows.length > 0) {
      nextDrafts.push(...newRows);
    }

    setRows(nextDrafts);

    const parts: string[] = [];
    if (newRows.length > 0) {
      parts.push(`added ${newRows.length} ${newRows.length === 1 ? 'variable' : 'variables'}`);
    }
    if (draftUpdates.size > 0) {
      parts.push(`updated ${draftUpdates.size} ${draftUpdates.size === 1 ? 'variable' : 'variables'}`);
    }
    const summary = parts.join(', ');
    const skippedNote =
      skipped > 0 ? ` (${skipped} ${skipped === 1 ? 'line' : 'lines'} skipped)` : '';
    if (summary) {
      toast.success(`${summary[0].toUpperCase()}${summary.slice(1)}${skippedNote}.`);
    }
  };

  const handleEnvKeyPaste = (
    rowId: string,
    e: ClipboardEvent<HTMLInputElement>,
    scope: 'default' | 'frontend' = 'default',
  ) => {
    const text = e.clipboardData.getData('text/plain');
    if (!text.includes('=')) return;
    const { entries, skipped } = parseDotEnv(text);
    if (entries.length === 0) return;
    e.preventDefault();
    applyParsedEnvEntries(entries, skipped, rowId, scope);
  };

  const handleCopyEvalTemplate = async () => {
    try {
      await navigator.clipboard.writeText(MINIMAL_EVAL_CONFIG_TEMPLATE);
      toast.success(`Copied ${EVAL_CONFIG_FILENAME} template.`);
    } catch {
      toast.error('Could not copy the template.');
    }
  };

  const handleEnvFileUpload = async (
    e: ChangeEvent<HTMLInputElement>,
    scope: 'default' | 'frontend' = 'default',
  ) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    if (!file) return;
    if (file.size > MAX_ENV_FILE_BYTES) {
      toast.error('File is too large. Maximum supported size is 1 MB.');
      return;
    }
    try {
      const text = await file.text();
      const { entries, skipped } = parseDotEnv(text);
      if (entries.length === 0) {
        toast.error('No valid environment variables found in file.');
        return;
      }
      applyParsedEnvEntries(entries, skipped, undefined, scope);
    } catch {
      toast.error('Failed to read file.');
    }
  };

  const normalizedRootDir = rootDir
    .trim()
    .replace(/^\.\/+/, '')
    .replace(/^\/+|\/+$/g, '');
  const isRootSelected = normalizedRootDir === '' || normalizedRootDir === '.';
  const selectedInspectedDir =
    !inspection || isRootSelected
      ? undefined
      : inspection.directories.find((d) => d.path === normalizedRootDir);
  const selectedRootDeployable = !inspection
    ? true
    : isRootSelected
      ? inspection.root_deployable
      : Boolean(selectedInspectedDir?.deployable);
  const selectedRootUndeployable =
    appLayout === 'single' && Boolean(inspection) && !selectedRootDeployable;
  const hasDeployableSubdirs = Boolean(inspection?.directories.some((d) => d.deployable));

  const inspectedRuntime = !inspection
    ? null
    : isRootSelected
      ? (inspection.root_runtime ?? (inspection.root_has_dockerfile ? 'dockerfile' : null))
      : (selectedInspectedDir?.runtime ?? null);
  const inspectedIsStatic = !inspection
    ? null
    : isRootSelected
      ? (inspection.root_is_static ?? null)
      : (selectedInspectedDir?.is_static ?? null);
  const inspectedBuildOutput = !inspection
    ? null
    : isRootSelected
      ? (inspection.root_build_output_dir ?? null)
      : (selectedInspectedDir?.build_output_dir ?? null);
  const inspectedAmbiguous = !inspection
    ? false
    : isRootSelected
      ? Boolean(inspection.root_runtime_ambiguous)
      : Boolean(selectedInspectedDir?.runtime_ambiguous);

  const isHardInspectError =
    Boolean(inspectError) &&
    inspectErrorStatus !== null &&
    inspectErrorStatus >= 400 &&
    inspectErrorStatus < 500 &&
    inspectErrorStatus !== 429;
  const isRetryableInspectError = Boolean(inspectError) && !isHardInspectError;

  const needsFallbackRuntime =
    appLayout === 'single' && (isRetryableInspectError || inspectedAmbiguous);
  const missingFallbackRuntime = needsFallbackRuntime && fallbackRuntime == null;

  const projectMode: ProjectMode =
    appLayout === 'fullstack'
      ? 'fullstack'
      : needsFallbackRuntime
        ? fallbackRuntime === 'static'
          ? 'static'
          : 'backend'
        : inspectedIsStatic === true
          ? 'static'
          : 'backend';

  const normalizedFrontendDir = frontendRootDir
    .trim()
    .replace(/^\.\/+/, '')
    .replace(/^\/+|\/+$/g, '');
  const fullstackFrontendIsNonStatic =
    appLayout === 'fullstack' &&
    !frontendRepoUrl.trim() &&
    Boolean(inspection) &&
    (normalizedFrontendDir === '' || normalizedFrontendDir === '.'
      ? inspection?.root_is_static === false
      : inspection?.directories.find((d) => d.path === normalizedFrontendDir)?.is_static === false);

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (selectedRootUndeployable || isHardInspectError) return;
    if (missingFallbackRuntime) {
      toast.error('Select Static site or Server app to continue.');
      return;
    }
    const trimmedName = name.trim();
    const trimmedRepo = repoUrl.trim();
    if (!trimmedName || !trimmedRepo) {
      toast.error('Project name and repository URL are required.');
      return;
    }

    const frontendEnvVariables: Record<string, string> = {};
    if (projectMode === 'fullstack') {
      for (const row of frontendEnvDrafts) {
        const trimmedKey = row.key.trim();
        if (!trimmedKey && !row.value) continue;
        if (!trimmedKey) {
          toast.error('Every frontend environment variable must have a key.');
          return;
        }
        if (!POSIX_ENV_KEY_RE.test(trimmedKey)) {
          toast.error(
            `Invalid frontend key "${trimmedKey}". Keys must match POSIX format: [A-Za-z_][A-Za-z0-9_]*.`,
          );
          return;
        }
        frontendEnvVariables[trimmedKey] = row.value;
      }
    }

    const envVariables: Record<string, string> = {};
    for (const row of envDrafts) {
      const trimmedKey = row.key.trim();
      if (!trimmedKey && !row.value) continue;
      if (!trimmedKey) {
        toast.error('Every environment variable must have a key.');
        return;
      }
      if (!POSIX_ENV_KEY_RE.test(trimmedKey)) {
        toast.error(
          `Invalid key "${trimmedKey}". Keys must match POSIX format: [A-Za-z_][A-Za-z0-9_]*.`,
        );
        return;
      }
      envVariables[trimmedKey] = row.value;
    }

    let resolvedMode: ProjectMode = projectMode;
    if (appLayout === 'single' && !inspection && !needsFallbackRuntime) {
      try {
        const fresh = await api.inspectRepo({
          repo_url: trimmedRepo,
          branch: branch.trim() || undefined,
        });
        setInspection(fresh);
        if (fresh.has_eval_config) {
          setEvalsEnabled(true);
        }
        const rootSel = normalizedRootDir === '' || normalizedRootDir === '.';
        const dirMatch = rootSel
          ? undefined
          : fresh.directories.find((d) => d.path === normalizedRootDir);
        const deployable = rootSel ? fresh.root_deployable : Boolean(dirMatch?.deployable);
        if (!deployable) {
          toast.error('The selected root directory is not directly deployable.');
          return;
        }
        const ambig = rootSel
          ? Boolean(fresh.root_runtime_ambiguous)
          : Boolean(dirMatch?.runtime_ambiguous);
        if (ambig) {
          toast.error('Could not auto-detect hosting type. Select Static site or Server app below.');
          return;
        }
        const isStatic = rootSel ? fresh.root_is_static === true : dirMatch?.is_static === true;
        resolvedMode = isStatic ? 'static' : 'backend';
      } catch (err) {
        const apiErr = err as {
          response?: { status?: number; data?: { error?: string } };
          message?: string;
        };
        const status = apiErr.response?.status ?? null;
        const message =
          apiErr.response?.data?.error ?? apiErr.message ?? 'Failed to inspect repository.';
        setInspectErrorStatus(status);
        setInspectError(message);
        if (status !== null && status >= 400 && status < 500 && status !== 429) {
          setFallbackRuntime(null);
          toast.error(message);
        } else {
          toast.error('Could not auto-detect hosting type. Select Static site or Server app below.');
        }
        return;
      }
    }

    const includesBackend = resolvedMode === 'backend' || resolvedMode === 'fullstack';
    const includesFrontend = resolvedMode === 'static' || resolvedMode === 'fullstack';

    createMutation.mutate({
      project: {
        name: trimmedName,
        repo_url: trimmedRepo,
        default_branch: branch.trim() || 'main',
        root_dir: resolvedMode === 'fullstack' ? null : rootDir.trim() ? rootDir.trim() : null,
        project_mode: resolvedMode,
        ...(resolvedMode === 'fullstack' && frontendRepoUrl.trim()
          ? { frontend_repo_url: frontendRepoUrl.trim() }
          : {}),
        ...(resolvedMode === 'fullstack' && frontendRootDir.trim()
          ? { frontend_root_dir: frontendRootDir.trim() }
          : {}),
        ...(includesFrontend && frontendBuildOutput.trim()
          ? { frontend_build_output: frontendBuildOutput.trim() }
          : {}),
        ...(resolvedMode === 'fullstack' && backendRootDir.trim()
          ? { backend_root_dir: backendRootDir.trim() }
          : {}),
        ...(resolvedMode === 'fullstack' ? { strip_api_prefix: stripApiPrefix } : {}),
        ...(includesBackend
          ? { edge_cache_enabled: edgeCacheEnabled, eval_gate_enabled: evalsEnabled }
          : {}),
        ...(subdomain.trim() ? { subdomain: subdomain.trim() } : {}),
      },
      envVariables,
      frontendEnvVariables,
    });
  };

  if (deploySession) {
    return <FirstDeploymentProgress session={deploySession} />;
  }

  const installation = installationQuery.data;
  const showRepoPicker = Boolean(installation?.installed) && !useManualUrl;
  const filteredRepos = (installation?.repositories ?? []).filter((r) =>
    r.full_name.toLowerCase().includes(repoFilter.trim().toLowerCase()),
  );
  const includesBackend = projectMode === 'backend' || projectMode === 'fullstack';
  const parsedRepo = parseRepoInput(repoUrl);
  const livePreviewUrl = api.appUrl(subdomain.trim() || name.trim() || 'your-project');
  const liveDisplayUrl = livePreviewUrl.replace(/^https?:\/\//i, '').replace(/\/+$/, '');
  const activeVarCount =
    envDrafts.filter((r) => r.key.trim().length > 0).length +
    (projectMode === 'fullstack'
      ? frontendEnvDrafts.filter((r) => r.key.trim().length > 0).length
      : 0);
  const modeSummaryLabel =
    projectMode === 'static'
      ? 'Static frontend'
      : projectMode === 'fullstack'
        ? 'Full-stack app'
        : 'Backend server';
  const runtimeSummaryLabel =
    projectMode === 'static'
      ? 'Static'
      : projectMode === 'fullstack'
        ? 'Static + Server'
        : 'Server';

  return (
    <div className="space-y-6">
      <div>
        <Link
          to="/dashboard"
          className="mb-2 inline-flex items-center text-xs font-medium text-accent hover:underline"
        >
          Back to projects
        </Link>
        <PageHeader
          title="New project"
          description="Pick a repository, check the settings, and start your first deployment."
        />
      </div>

      <form
        onSubmit={handleSubmit}
        className="grid grid-cols-1 items-start gap-6 lg:grid-cols-[minmax(0,1fr)_17.5rem]"
      >
        <Panel className="divide-y divide-border">
          {/* 1. Repository */}
          <section className="space-y-4 p-6">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h2 className="text-base font-semibold text-foreground">1. Repository</h2>
              {installation?.installed && installation.installation_id != null ? (
                <button
                  type="button"
                  onClick={() =>
                    openGitHubAppPopup(
                      `https://github.com/settings/installations/${installation.installation_id}`,
                      () =>
                        queryClient.invalidateQueries({ queryKey: queryKeys.github.installation() }),
                    )
                  }
                  className="text-xs font-medium text-accent hover:underline"
                >
                  Configure repo access
                </button>
              ) : (
                GITHUB_APP_INSTALL_URL && (
                  <button
                    type="button"
                    onClick={() =>
                      openGitHubAppPopup(GITHUB_APP_INSTALL_URL, () =>
                        queryClient.invalidateQueries({ queryKey: queryKeys.github.installation() }),
                      )
                    }
                    className="text-xs font-medium text-accent hover:underline"
                  >
                    Install GitHub App
                  </button>
                )
              )}
            </div>

            {showRepoPicker ? (
              <div className="space-y-3">
                <div className="flex flex-col gap-2 sm:flex-row sm:items-center">
                  <Input
                    type="text"
                    value={repoFilter}
                    onChange={(e) => setRepoFilter(e.target.value)}
                    placeholder="Filter repositories..."
                    aria-label="Filter repositories"
                    className="flex-1 text-xs"
                  />
                  <Button
                    variant="secondary"
                    size="md"
                    className="shrink-0 text-xs"
                    onClick={() => setUseManualUrl(true)}
                  >
                    Paste a URL instead
                  </Button>
                </div>

                {filteredRepos.length > 0 ? (
                  <div className="max-h-[7.5rem] divide-y divide-border overflow-y-auto rounded-control border border-border bg-panel">
                    {filteredRepos.map((repo) => {
                      const selected = repoUrl === repo.html_url;
                      return (
                        <button
                          key={repo.full_name}
                          type="button"
                          aria-pressed={selected}
                          onClick={() => handleSelectRepo(repo)}
                          className={cn(
                            'flex h-10 w-full items-center justify-between gap-3 px-3.5 text-left text-xs transition-colors duration-150',
                            selected ? 'bg-accent/[0.08]' : 'bg-panel hover:bg-canvas',
                          )}
                        >
                          <span className="inline-flex min-w-0 items-center gap-2.5 truncate font-mono text-foreground">
                            <span
                              aria-hidden="true"
                              className={cn(
                                'h-4 w-4 shrink-0 rounded-full bg-panel transition-colors duration-150',
                                selected
                                  ? 'border-[5px] border-accent'
                                  : 'border border-border-strong',
                              )}
                            />
                            <span className="truncate">{repo.full_name}</span>
                          </span>
                          <span className="inline-flex shrink-0 items-center gap-3 text-muted">
                            <span>{repo.private ? 'Private' : 'Public'}</span>
                            <span className="font-mono">{repo.default_branch}</span>
                          </span>
                        </button>
                      );
                    })}
                  </div>
                ) : (
                  <p className="text-xs text-muted">
                    {installation?.repositories.length === 0
                      ? 'No repositories are selected for the GitHub App yet. Click "Configure repo access" to grant repositories.'
                      : 'No repositories match that filter.'}
                  </p>
                )}
              </div>
            ) : (
              <div className="space-y-2">
                <label htmlFor="repo-url" className="block text-xs font-medium text-foreground">
                  {appLayout === 'fullstack' ? 'Backend Repository URL' : 'GitHub Repository URL'}
                </label>
                <div className="flex flex-col gap-2 sm:flex-row sm:items-center">
                  <Input
                    id="repo-url"
                    type="url"
                    required
                    placeholder="https://github.com/owner/repo"
                    value={repoUrl}
                    onChange={(e) => {
                      setRepoUrl(e.target.value);
                      setFallbackRuntime(null);
                      if (!name.trim()) {
                        const guessed = suggestNameFromRepoUrl(e.target.value);
                        if (guessed) setName(guessed);
                      }
                    }}
                    className="flex-1 font-mono"
                  />
                  {installation?.installed && (
                    <Button
                      variant="secondary"
                      size="md"
                      className="shrink-0 text-xs"
                      onClick={() => setUseManualUrl(false)}
                    >
                      Choose from GitHub
                    </Button>
                  )}
                </div>
              </div>
            )}

            {inspectMutation.isPending && (
              <p className="text-xs text-muted">Inspecting repository directories...</p>
            )}

            {!inspectMutation.isPending && inspectError && (
              <Alert
                variant="danger"
                className="flex items-center justify-between gap-2 px-3 py-2"
              >
                <span className="truncate">{inspectError}</span>
                <Button
                  variant="secondary"
                  size="sm"
                  className="shrink-0"
                  onClick={() => {
                    const key = normalizeInspectKey(repoUrl, branch);
                    if (key) runInspect(repoUrl, branch, key);
                  }}
                >
                  Retry
                </Button>
              </Alert>
            )}

            {inspection && appLayout === 'single' && (
              <div className="space-y-3 rounded-control border border-border bg-canvas p-4">
                <div className="flex items-center justify-between text-xs">
                  <span className="font-semibold text-foreground">Detected Directories</span>
                  <span className="font-mono text-muted">branch: {inspection.branch}</span>
                </div>

                <div className="space-y-1.5">
                  <button
                    type="button"
                    aria-pressed={rootDir === ''}
                    onClick={() => {
                      setRootDir('');
                      setFallbackRuntime(null);
                    }}
                    className={cn(
                      'flex w-full items-center justify-between rounded-control border px-3 py-2 text-left text-xs transition-colors duration-150',
                      rootDir === ''
                        ? 'border-border-strong bg-panel text-foreground'
                        : 'border-border bg-panel/60 text-muted hover:text-foreground',
                    )}
                  >
                    <span className="font-mono">/ (repository root)</span>
                    <span className="flex items-center gap-2">
                      <span className="text-muted">
                        {inspection.root_has_dockerfile
                          ? 'Dockerfile'
                          : inspection.root_deployable
                            ? inspection.root_lockfiles.join(', ') || 'Deployable'
                            : 'Not directly deployable'}
                      </span>
                      {rootDir === '' && <span className="font-medium text-accent">Selected</span>}
                    </span>
                  </button>

                  {inspection.directories.map((dir) => (
                    <button
                      key={dir.path}
                      type="button"
                      aria-pressed={rootDir === dir.path}
                      onClick={() => {
                        setRootDir(dir.path);
                        setFallbackRuntime(null);
                      }}
                      className={cn(
                        'flex w-full items-center justify-between rounded-control border px-3 py-2 text-left text-xs transition-colors duration-150',
                        rootDir === dir.path
                          ? 'border-border-strong bg-panel text-foreground'
                          : 'border-border bg-panel/60 text-muted hover:text-foreground',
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

                {selectedRootUndeployable && (
                  <Alert variant="warning">
                    {hasDeployableSubdirs
                      ? 'The selected root directory is not directly deployable (no Dockerfile, package.json, requirements.txt, or pyproject.toml found). Select one of the deployable directories above to continue.'
                      : 'No deployable directory was detected in this repository. Add a Dockerfile, package.json, requirements.txt, or pyproject.toml to deploy.'}
                  </Alert>
                )}
              </div>
            )}
          </section>

          {/* 2. Project type */}
          <section className="space-y-3 p-6">
            <div className="space-y-1">
              <h2 className="text-base font-semibold text-foreground">2. Project type</h2>
              <p className="text-xs text-muted">
                Choose carefully. Project mode cannot be changed after the project is created.
              </p>
            </div>

            <div
              className="grid grid-cols-1 gap-3 sm:grid-cols-2"
              role="radiogroup"
              aria-label="Project type"
            >
              {(
                [
                  {
                    value: 'single' as const,
                    title: 'Single app',
                    detail: 'Auto-detects static site or server app',
                  },
                  {
                    value: 'fullstack' as const,
                    title: 'Full-stack app',
                    detail: 'Frontend and backend on one URL',
                  },
                ]
              ).map((option) => {
                const selected = appLayout === option.value;
                return (
                  <button
                    key={option.value}
                    type="button"
                    role="radio"
                    aria-checked={selected}
                    onClick={() => {
                      setAppLayout(option.value);
                      setFallbackRuntime(null);
                      if (option.value === 'fullstack' && inspection) {
                        const suggestedFs = suggestFullstackDirs(inspection);
                        if (suggestedFs.frontendDir && !frontendRootDir.trim()) {
                          setFrontendRootDir(suggestedFs.frontendDir);
                        }
                        if (suggestedFs.backendDir && !backendRootDir.trim()) {
                          setBackendRootDir(suggestedFs.backendDir);
                        }
                      }
                    }}
                    className={cn(
                      'rounded-control border px-3.5 py-3 text-left transition-colors duration-150 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent focus-visible:ring-offset-2 focus-visible:ring-offset-panel',
                      selected
                        ? 'border-accent bg-accent/[0.08] text-foreground'
                        : 'border-border bg-panel text-muted hover:border-border-strong hover:text-foreground',
                    )}
                  >
                    <p className="text-xs font-semibold text-foreground">{option.title}</p>
                    <p className="mt-0.5 text-[11px] text-muted">{option.detail}</p>
                  </button>
                );
              })}
            </div>

            {appLayout === 'single' &&
              inspection &&
              !needsFallbackRuntime &&
              !selectedRootUndeployable && (
                <p className="text-xs text-muted">
                  Auto-detected:{' '}
                  <span className="font-medium text-foreground">
                    {projectMode === 'static'
                      ? `Static site${inspectedBuildOutput ? ` (${inspectedBuildOutput})` : ''}`
                      : `Server app (${
                          inspectedRuntime === 'python'
                            ? 'Python'
                            : inspectedRuntime === 'dockerfile'
                              ? 'Docker'
                              : 'Node'
                        })`}
                  </span>
                </p>
              )}

            {needsFallbackRuntime && (
              <div className="space-y-2 rounded-control border border-warning-border bg-warning-surface p-3">
                <p className="text-xs font-medium text-warning-ink">
                  Could not auto-detect hosting type. Select how this app should run:
                </p>
                <div
                  className="grid grid-cols-1 gap-2 sm:grid-cols-2"
                  role="radiogroup"
                  aria-label="Fallback hosting"
                >
                  {(
                    [
                      {
                        value: 'static' as const,
                        label: 'Static site',
                        detail: 'HTML, CSS, and JS build output',
                      },
                      {
                        value: 'backend' as const,
                        label: 'Server app',
                        detail: 'Python, Node, or Docker server',
                      },
                    ]
                  ).map((opt) => {
                    const active = fallbackRuntime === opt.value;
                    return (
                      <button
                        key={opt.value}
                        type="button"
                        role="radio"
                        aria-checked={active}
                        onClick={() => setFallbackRuntime(opt.value)}
                        className={cn(
                          'rounded-control border px-3 py-2 text-left transition-colors duration-150 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent',
                          active
                            ? 'border-accent bg-panel text-foreground shadow-card'
                            : 'border-border-strong bg-panel/80 text-muted hover:text-foreground',
                        )}
                      >
                        <span className="block text-xs font-semibold text-foreground">
                          {opt.label}
                        </span>
                        <span className="mt-0.5 block text-[11px] text-muted">{opt.detail}</span>
                      </button>
                    );
                  })}
                </div>
              </div>
            )}
          </section>

          {/* 3. Settings */}
          <section className="space-y-4 p-6">
            <h2 className="text-base font-semibold text-foreground">3. Settings</h2>

            <div className="grid grid-cols-1 gap-4 sm:grid-cols-3">
              <div className="space-y-1.5">
                <label htmlFor="project-name" className="block text-xs font-medium text-foreground">
                  Project name
                </label>
                <Input
                  id="project-name"
                  type="text"
                  required
                  placeholder="la-crosta"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                />
              </div>

              <div className="space-y-1.5">
                <label
                  htmlFor="custom-subdomain"
                  className="block text-xs font-medium text-foreground"
                >
                  Custom subdomain <span className="font-normal text-muted">(optional)</span>
                </label>
                <Input
                  id="custom-subdomain"
                  type="text"
                  placeholder="my-app"
                  value={subdomain}
                  onChange={(e) => setSubdomain(e.target.value.toLowerCase())}
                  className="font-mono"
                />
              </div>

              <div className="space-y-1.5">
                <label
                  htmlFor="default-branch"
                  className="block text-xs font-medium text-foreground"
                >
                  Default branch
                </label>
                <Input
                  id="default-branch"
                  type="text"
                  value={branch}
                  onChange={(e) => {
                    setBranch(e.target.value);
                    setFallbackRuntime(null);
                  }}
                  className="font-mono"
                />
              </div>
            </div>

            {projectMode === 'backend' && (
              <div className="grid grid-cols-1 gap-4 sm:grid-cols-3">
                <div className="space-y-1.5">
                  <label htmlFor="root-dir" className="block text-xs font-medium text-foreground">
                    Root directory <span className="font-normal text-muted">(optional)</span>
                  </label>
                  <Input
                    id="root-dir"
                    type="text"
                    placeholder="apps/api"
                    value={rootDir}
                    onChange={(e) => {
                      setRootDir(e.target.value);
                      setFallbackRuntime(null);
                    }}
                    className="font-mono"
                  />
                </div>
              </div>
            )}

            {projectMode === 'static' && (
              <div className="grid grid-cols-1 gap-4 sm:grid-cols-3">
                <div className="space-y-1.5">
                  <label htmlFor="root-dir" className="block text-xs font-medium text-foreground">
                    Root directory <span className="font-normal text-muted">(optional)</span>
                  </label>
                  <Input
                    id="root-dir"
                    type="text"
                    placeholder="apps/web"
                    value={rootDir}
                    onChange={(e) => {
                      setRootDir(e.target.value);
                      setFallbackRuntime(null);
                    }}
                    className="font-mono"
                  />
                </div>
                <div className="space-y-1.5">
                  <label
                    htmlFor="frontend-build-output"
                    className="block text-xs font-medium text-foreground"
                  >
                    Build output directory <span className="font-normal text-muted">(optional)</span>
                  </label>
                  <Input
                    id="frontend-build-output"
                    type="text"
                    placeholder={inspectedBuildOutput ?? 'dist'}
                    value={frontendBuildOutput}
                    onChange={(e) => setFrontendBuildOutput(e.target.value)}
                    className="font-mono"
                  />
                </div>
              </div>
            )}

            {projectMode === 'fullstack' && (
              <div className="space-y-4">
                <div className="space-y-1.5">
                  <label
                    htmlFor="frontend-repo-url"
                    className="block text-xs font-medium text-foreground"
                  >
                    Frontend repository URL{' '}
                    <span className="font-normal text-muted">(optional for monorepo)</span>
                  </label>
                  <Input
                    id="frontend-repo-url"
                    type="url"
                    placeholder="Leave blank to use the same monorepo"
                    value={frontendRepoUrl}
                    onChange={(e) => setFrontendRepoUrl(e.target.value)}
                    className="font-mono text-xs"
                  />
                </div>
                <div className="grid grid-cols-1 gap-4 sm:grid-cols-3">
                  <div className="space-y-1.5">
                    <label
                      htmlFor="frontend-root-dir"
                      className="block text-xs font-medium text-foreground"
                    >
                      Frontend root directory{' '}
                      <span className="font-normal text-muted">(optional)</span>
                    </label>
                    <Input
                      id="frontend-root-dir"
                      type="text"
                      placeholder="apps/web"
                      value={frontendRootDir}
                      onChange={(e) => setFrontendRootDir(e.target.value)}
                      className="font-mono"
                    />
                    {!frontendRepoUrl.trim() &&
                      Boolean(inspection?.directories.some((d) => d.deployable)) && (
                        <div className="flex flex-wrap gap-1 pt-0.5">
                          {inspection!.directories
                            .filter((d) => d.deployable)
                            .map((dir) => (
                              <button
                                key={`fe-${dir.path}`}
                                type="button"
                                onClick={() => setFrontendRootDir(dir.path)}
                                className={cn(
                                  'rounded border px-2 py-0.5 font-mono text-[11px] transition-colors',
                                  normalizedFrontendDir === dir.path
                                    ? 'border-accent bg-accent/[0.08] font-medium text-foreground'
                                    : 'border-border bg-canvas text-muted hover:text-foreground',
                                )}
                              >
                                /{dir.path}
                              </button>
                            ))}
                        </div>
                      )}
                  </div>
                  <div className="space-y-1.5">
                    <label
                      htmlFor="backend-root-dir"
                      className="block text-xs font-medium text-foreground"
                    >
                      Backend root directory{' '}
                      <span className="font-normal text-muted">(optional)</span>
                    </label>
                    <Input
                      id="backend-root-dir"
                      type="text"
                      placeholder="apps/api"
                      value={backendRootDir}
                      onChange={(e) => setBackendRootDir(e.target.value)}
                      className="font-mono"
                    />
                    {Boolean(inspection?.directories.some((d) => d.deployable)) && (
                      <div className="flex flex-wrap gap-1 pt-0.5">
                        {inspection!.directories
                          .filter((d) => d.deployable)
                          .map((dir) => {
                            const normalizedBackendDir = backendRootDir
                              .trim()
                              .replace(/^\.\/+/, '')
                              .replace(/^\/+|\/+$/g, '');
                            return (
                              <button
                                key={`be-${dir.path}`}
                                type="button"
                                onClick={() => setBackendRootDir(dir.path)}
                                className={cn(
                                  'rounded border px-2 py-0.5 font-mono text-[11px] transition-colors',
                                  normalizedBackendDir === dir.path
                                    ? 'border-accent bg-accent/[0.08] font-medium text-foreground'
                                    : 'border-border bg-canvas text-muted hover:text-foreground',
                                )}
                              >
                                /{dir.path}
                              </button>
                            );
                          })}
                      </div>
                    )}
                  </div>
                  <div className="space-y-1.5">
                    <label
                      htmlFor="frontend-build-output"
                      className="block text-xs font-medium text-foreground"
                    >
                      Build output directory{' '}
                      <span className="font-normal text-muted">(optional)</span>
                    </label>
                    <Input
                      id="frontend-build-output"
                      type="text"
                      placeholder="dist"
                      value={frontendBuildOutput}
                      onChange={(e) => setFrontendBuildOutput(e.target.value)}
                      className="font-mono"
                    />
                  </div>
                </div>
                {fullstackFrontendIsNonStatic && (
                  <Alert variant="warning" role="note">
                    This frontend directory looks like a server app rather than a static site.
                    Full-stack frontends must output static HTML, CSS, and JS files, or deploy a
                    server-rendered app using Single app.
                  </Alert>
                )}
              </div>
            )}
          </section>

          {/* 4. API routing (backend & fullstack only) */}
          {includesBackend && (
            <section className="space-y-3 p-6">
              <h2 className="text-base font-semibold text-foreground">4. API routing</h2>

              <label className="flex cursor-pointer items-start gap-2.5 text-xs text-foreground">
                <input
                  type="checkbox"
                  checked={edgeCacheEnabled}
                  onChange={(e) => setEdgeCacheEnabled(e.target.checked)}
                  className="mt-0.5 h-4 w-4 rounded border-border-strong accent-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent focus-visible:ring-offset-2 focus-visible:ring-offset-panel"
                />
                <span>
                  <span className="block font-semibold text-foreground">
                    Cache GET API responses
                  </span>
                  <span className="mt-0.5 block text-muted">
                    On by default to make responses faster and reduce overall limit consumption.
                    Uncheck to turn off.
                  </span>
                </span>
              </label>

              {edgeCacheEnabled && (
                <div className="sm:pl-6">
                  <Alert variant="warning" role="note">
                    Caching is on by default for GET /api/* routes. It can cause old or shared data
                    in responses for private or live routes. Return{' '}
                    <code className="font-mono">Cache-Control: private, no-store</code> on those
                    routes, or turn this off.
                  </Alert>
                </div>
              )}

              {projectMode === 'fullstack' && (
                <label className="flex cursor-pointer items-start gap-2.5 text-xs text-foreground">
                  <input
                    type="checkbox"
                    checked={stripApiPrefix}
                    onChange={(e) => setStripApiPrefix(e.target.checked)}
                    className="mt-0.5 h-4 w-4 rounded border-border-strong accent-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent focus-visible:ring-offset-2 focus-visible:ring-offset-panel"
                  />
                  <span>
                    <span className="block font-semibold text-foreground">
                      Strip /api prefix when forwarding to backend
                    </span>
                    <span className="mt-0.5 block text-muted">
                      Turn on if your backend routes are mounted at root (for example{' '}
                      <code className="font-mono">/health</code> instead of{' '}
                      <code className="font-mono">/api/health</code>).
                    </span>
                  </span>
                </label>
              )}
            </section>
          )}

          {/* 5. Eval-gated rollouts (backend & fullstack only) */}
          {includesBackend && (
            <section
              ref={evalsSectionRef}
              id="eval-gate"
              data-eval-highlighted={evalsFromLink ? 'true' : undefined}
              className={cn('space-y-3 p-6', evalsFromLink && 'bg-accent/[0.04]')}
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <h2 className="text-base font-semibold text-foreground">
                  5. Eval-gated rollouts
                </h2>
                {evalsFromLink && (
                  <span className="inline-flex items-center rounded-full border border-accent bg-panel px-2.5 py-0.5 text-[11px] font-medium text-accent">
                    Highlighted
                  </span>
                )}
              </div>

              <div
                className={cn(
                  'space-y-3 rounded-control border p-4',
                  evalsFromLink ? 'border-accent bg-panel' : 'border-border bg-canvas',
                )}
              >
                <label className="flex cursor-pointer items-start gap-2.5 text-xs text-foreground">
                  <input
                    id="evals-enabled"
                    type="checkbox"
                    checked={evalsEnabled}
                    onChange={(e) => setEvalsEnabled(e.target.checked)}
                    className="mt-0.5 h-4 w-4 rounded border-border-strong accent-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent focus-visible:ring-offset-2 focus-visible:ring-offset-panel"
                  />
                  <span>
                    <span className="block font-semibold text-foreground">
                      Verify releases with{' '}
                      <code className="font-mono">{EVAL_CONFIG_FILENAME}</code> before flipping
                      traffic
                    </span>
                    <span className="mt-0.5 block text-muted">
                      Shipyard runs LLM-as-a-judge rubrics and RAG groundedness checks against the
                      candidate container after /health passes, using the BYOK API key env var named
                      in <code className="font-mono">judge.api_key_env</code>. Failing evals skip
                      the traffic flip and roll back automatically.
                    </span>
                  </span>
                </label>

                {evalsEnabled && inspection?.has_eval_config && (
                  <Alert variant="success" role="status">
                    Found {inspection.eval_config_path || EVAL_CONFIG_FILENAME} — Shipyard will run
                    your eval suite before every traffic flip.
                  </Alert>
                )}

                {evalsEnabled && !inspection?.has_eval_config && (
                  <div className="space-y-2 rounded-control border border-border bg-panel p-3">
                    <p className="text-xs font-medium text-foreground">
                      Add <code className="font-mono">{EVAL_CONFIG_FILENAME}</code> to your
                      repository to enable the gate.
                    </p>
                    <pre className="overflow-x-auto rounded-control border border-border bg-canvas p-3 font-mono text-[11px] leading-relaxed text-foreground">
                      <code>{MINIMAL_EVAL_CONFIG_TEMPLATE}</code>
                    </pre>
                    <div className="flex flex-wrap items-center gap-2">
                      <Button
                        type="button"
                        variant="secondary"
                        size="sm"
                        onClick={handleCopyEvalTemplate}
                      >
                        Copy JSON
                      </Button>
                      <Link
                        to="/evals"
                        className="text-xs font-medium text-accent hover:underline"
                      >
                        How to configure evals
                      </Link>
                    </div>
                  </div>
                )}
              </div>
            </section>
          )}

          {/* 6. Environment variables (5. when evals section is hidden) */}
          <section className="space-y-5 p-6">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h2 className="text-base font-semibold text-foreground">
                {includesBackend ? '6.' : '4.'} Environment variables
              </h2>
              {projectMode !== 'fullstack' && (
                <div className="flex flex-wrap items-center gap-2">
                  <input
                    ref={fileInputRef}
                    type="file"
                    accept=".env,.env.*,text/plain"
                    onChange={(e) => handleEnvFileUpload(e, 'default')}
                    aria-label="Import .env file"
                    className="hidden"
                  />
                  {projectMode === 'static' && (
                    <Button
                      variant="secondary"
                      size="sm"
                      onClick={() =>
                        setEnvDrafts((prev) => [...prev, createDraftRow('', '${SHIPYARD_APP_URL}')])
                      }
                    >
                      + Add App URL
                    </Button>
                  )}
                  <Button
                    variant="secondary"
                    size="sm"
                    onClick={() => fileInputRef.current?.click()}
                  >
                    Import .env
                  </Button>
                  <Button
                    variant="secondary"
                    size="sm"
                    onClick={() => setEnvDrafts((prev) => [...prev, createDraftRow()])}
                  >
                    Add variable
                  </Button>
                </div>
              )}
            </div>

            {projectMode === 'fullstack' && (
              <div className="space-y-3 rounded-control border border-border bg-canvas p-4">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div>
                    <p className="text-xs font-semibold text-foreground">
                      Frontend Environment Variables
                    </p>
                    <p className="text-[11px] text-muted">
                      Baked into your static UI build. Use the quick buttons to auto-wire your
                      backend URL without hardcoding domains.
                    </p>
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5">
                    <input
                      ref={feFileInputRef}
                      type="file"
                      accept=".env,.env.*,text/plain"
                      onChange={(e) => handleEnvFileUpload(e, 'frontend')}
                      aria-label="Import frontend .env file"
                      className="hidden"
                    />
                    <Button
                      variant="secondary"
                      size="sm"
                      onClick={() =>
                        setFrontendEnvDrafts((prev) => [
                          ...prev,
                          createDraftRow('', '${SHIPYARD_API_URL}'),
                        ])
                      }
                    >
                      + Add API URL (/api)
                    </Button>
                    <Button
                      variant="secondary"
                      size="sm"
                      onClick={() =>
                        setFrontendEnvDrafts((prev) => [
                          ...prev,
                          createDraftRow('', '${SHIPYARD_APP_URL}'),
                        ])
                      }
                    >
                      + Add App URL (WebSocket)
                    </Button>
                    <Button
                      variant="secondary"
                      size="sm"
                      onClick={() => feFileInputRef.current?.click()}
                    >
                      Import .env
                    </Button>
                    <Button
                      variant="secondary"
                      size="sm"
                      onClick={() => setFrontendEnvDrafts((prev) => [...prev, createDraftRow()])}
                    >
                      Add frontend variable
                    </Button>
                  </div>
                </div>

                {frontendEnvDrafts.length === 0 ? (
                  <p className="text-xs text-muted">
                    No frontend build variables added yet (for example{' '}
                    <code className="font-mono text-foreground">VITE_BACKEND_URL</code> or{' '}
                    <code className="font-mono text-foreground">VITE_FIREBASE_API_KEY</code>).
                  </p>
                ) : (
                  <div className="space-y-2">
                    {frontendEnvDrafts.map((row) => {
                      const keyTrimmed = row.key.trim();
                      const keyInvalid = keyTrimmed.length > 0 && !POSIX_ENV_KEY_RE.test(keyTrimmed);
                      return (
                        <div
                          key={row.id}
                          className="flex flex-col gap-2 sm:flex-row sm:items-start"
                        >
                          <div className="shrink-0 space-y-1 sm:w-48">
                            <Input
                              type="text"
                              value={row.key}
                              onChange={(e) =>
                                setFrontendEnvDrafts((prev) =>
                                  prev.map((r) =>
                                    r.id === row.id
                                      ? { ...r, key: e.target.value.toUpperCase() }
                                      : r,
                                  ),
                                )
                              }
                              onPaste={(e) => handleEnvKeyPaste(row.id, e, 'frontend')}
                              placeholder="VITE_API_URL"
                              aria-label="Frontend variable key"
                              autoFocus={!row.key && Boolean(row.value)}
                              className="px-2.5 py-1.5 font-mono text-xs"
                            />
                            {keyInvalid && (
                              <p className="text-[11px] text-status-failed">
                                Must match [A-Za-z_][A-Za-z0-9_]*
                              </p>
                            )}
                          </div>

                          <div className="relative min-w-0 flex-1">
                            <Input
                              type={row.showValue ? 'text' : 'password'}
                              value={row.value}
                              onChange={(e) =>
                                setFrontendEnvDrafts((prev) =>
                                  prev.map((r) =>
                                    r.id === row.id ? { ...r, value: e.target.value } : r,
                                  ),
                                )
                              }
                              placeholder="Value"
                              aria-label="Frontend variable value"
                              className="px-2.5 py-1.5 pr-14 font-mono text-xs"
                            />
                            <button
                              type="button"
                              onClick={() =>
                                setFrontendEnvDrafts((prev) =>
                                  prev.map((r) =>
                                    r.id === row.id ? { ...r, showValue: !r.showValue } : r,
                                  ),
                                )
                              }
                              aria-label={row.showValue ? 'Hide value' : 'Show value'}
                              className="absolute right-2 top-1/2 -translate-y-1/2 text-xs font-medium text-muted hover:text-foreground"
                            >
                              {row.showValue ? 'Hide' : 'Show'}
                            </button>
                          </div>

                          <Button
                            variant="secondary"
                            size="sm"
                            aria-label="Remove frontend variable"
                            className="shrink-0 self-start"
                            onClick={() =>
                              setFrontendEnvDrafts((prev) => prev.filter((r) => r.id !== row.id))
                            }
                          >
                            Remove
                          </Button>
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            )}

            <div
              className={cn(
                'space-y-3',
                projectMode === 'fullstack' && 'rounded-control border border-border bg-canvas p-4',
              )}
            >
              {projectMode === 'fullstack' && (
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div>
                    <p className="text-xs font-semibold text-foreground">
                      Backend Environment Variables
                    </p>
                    <p className="text-[11px] text-muted">
                      Injected solely into your backend container at runtime (never exposed to the
                      frontend build).
                    </p>
                  </div>
                  <div className="flex items-center gap-1.5">
                    <input
                      ref={fileInputRef}
                      type="file"
                      accept=".env,.env.*,text/plain"
                      onChange={(e) => handleEnvFileUpload(e, 'default')}
                      aria-label="Import .env file"
                      className="hidden"
                    />
                    <Button
                      variant="secondary"
                      size="sm"
                      onClick={() => fileInputRef.current?.click()}
                    >
                      Import .env
                    </Button>
                    <Button
                      variant="secondary"
                      size="sm"
                      onClick={() => setEnvDrafts((prev) => [...prev, createDraftRow()])}
                    >
                      Add backend variable
                    </Button>
                  </div>
                </div>
              )}

              {envDrafts.length === 0 ? (
                <p className="text-xs text-muted">
                  Optional. Add production secrets or paste{' '}
                  <code className="font-mono text-foreground">.env</code> lines before your first
                  build starts.
                </p>
              ) : (
              <div className="space-y-2">
                {envDrafts.map((row) => {
                  const keyTrimmed = row.key.trim();
                  const keyInvalid = keyTrimmed.length > 0 && !POSIX_ENV_KEY_RE.test(keyTrimmed);
                  return (
                    <div key={row.id} className="flex flex-col gap-2 sm:flex-row sm:items-start">
                      <div className="shrink-0 space-y-1 sm:w-48">
                        <Input
                          type="text"
                          value={row.key}
                          onChange={(e) =>
                            setEnvDrafts((prev) =>
                              prev.map((r) =>
                                r.id === row.id ? { ...r, key: e.target.value.toUpperCase() } : r,
                              ),
                            )
                          }
                          onPaste={(e) => handleEnvKeyPaste(row.id, e)}
                          placeholder="KEY"
                          aria-label="Variable key"
                          className="px-2.5 py-1.5 font-mono text-xs"
                        />
                        {keyInvalid && (
                          <p className="text-[11px] text-status-failed">
                            Must match [A-Za-z_][A-Za-z0-9_]*
                          </p>
                        )}
                      </div>

                      <div className="relative min-w-0 flex-1">
                        <Input
                          type={row.showValue ? 'text' : 'password'}
                          value={row.value}
                          onChange={(e) =>
                            setEnvDrafts((prev) =>
                              prev.map((r) =>
                                r.id === row.id ? { ...r, value: e.target.value } : r,
                              ),
                            )
                          }
                          placeholder="Value"
                          aria-label="Variable value"
                          className="px-2.5 py-1.5 pr-14 font-mono text-xs"
                        />
                        <button
                          type="button"
                          onClick={() =>
                            setEnvDrafts((prev) =>
                              prev.map((r) =>
                                r.id === row.id ? { ...r, showValue: !r.showValue } : r,
                              ),
                            )
                          }
                          aria-label={row.showValue ? 'Hide value' : 'Show value'}
                          className="absolute right-2 top-1/2 -translate-y-1/2 text-xs font-medium text-muted hover:text-foreground"
                        >
                          {row.showValue ? 'Hide' : 'Show'}
                        </button>
                      </div>

                      <Button
                        variant="secondary"
                        size="sm"
                        aria-label="Remove variable"
                        className="shrink-0 self-start"
                        onClick={() => setEnvDrafts((prev) => prev.filter((r) => r.id !== row.id))}
                      >
                        Remove
                      </Button>
                    </div>
                  );
                })}
              </div>
            )}
            </div>
          </section>
        </Panel>

        {/* Sticky summary card */}
        <aside className="lg:sticky lg:top-20">
          <div className="overflow-hidden rounded-card border border-border bg-panel shadow-card">
            <div className="bg-foreground px-4 py-4 text-panel">
              <p className="text-[11px] text-panel/70">Your app will be live at</p>
              <a
                href={livePreviewUrl}
                target="_blank"
                rel="noreferrer"
                title={liveDisplayUrl}
                className="mt-1 inline-flex max-w-full items-center gap-1.5 font-mono text-xs font-medium leading-snug text-panel underline-offset-2 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent"
              >
                <span className="truncate">{liveDisplayUrl}</span>
                <svg
                  aria-hidden="true"
                  viewBox="0 0 16 16"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="1.75"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  className="h-3.5 w-3.5 shrink-0 opacity-80"
                >
                  <path d="M4.5 11.5L11.5 4.5M6 4.5h5.5V10" />
                </svg>
              </a>
            </div>

            <dl className="divide-y divide-border px-4 text-xs">
              <div className="flex items-center justify-between gap-3 py-2.5">
                <dt className="text-muted">Repository</dt>
                <dd className="truncate font-medium text-foreground">
                  {parsedRepo ? `${parsedRepo.owner}/${parsedRepo.repo}` : 'Not selected'}
                </dd>
              </div>
              <div className="flex items-center justify-between gap-3 py-2.5">
                <dt className="text-muted">Branch</dt>
                <dd className="font-mono font-medium text-foreground">{branch.trim() || 'main'}</dd>
              </div>
              <div className="flex items-center justify-between gap-3 py-2.5">
                <dt className="text-muted">Type</dt>
                <dd className="font-medium text-foreground">{modeSummaryLabel}</dd>
              </div>
              <div className="flex items-center justify-between gap-3 py-2.5">
                <dt className="text-muted">Hosting</dt>
                <dd className="font-medium text-foreground">{runtimeSummaryLabel}</dd>
              </div>
              <div className="flex items-center justify-between gap-3 py-2.5">
                <dt className="text-muted">Variables</dt>
                <dd className="font-mono font-medium tabular-nums text-foreground">
                  {activeVarCount}
                </dd>
              </div>
              {includesBackend && (
                <div className="flex items-center justify-between gap-3 py-2.5">
                  <dt className="text-muted">Edge caching</dt>
                  <dd className="font-medium text-foreground">
                    {edgeCacheEnabled ? 'On' : 'Off'}
                  </dd>
                </div>
              )}
              {includesBackend && (
                <div className="flex items-center justify-between gap-3 py-2.5">
                  <dt className="text-muted">Eval gate</dt>
                  <dd className="font-medium text-foreground">
                    {!evalsEnabled
                      ? 'Off'
                      : inspection?.has_eval_config
                        ? 'Detected'
                        : 'Waiting for file'}
                  </dd>
                </div>
              )}
            </dl>

            <div className="space-y-2 border-t border-border p-4">
              <Button
                type="submit"
                variant="primary"
                size="md"
                className="w-full"
                disabled={
                  createMutation.isPending ||
                  selectedRootUndeployable ||
                  missingFallbackRuntime ||
                  isHardInspectError
                }
                aria-busy={createMutation.isPending}
              >
                {createMutation.isPending ? 'Starting Deployment...' : 'Start deployment'}
              </Button>
              <Link
                to="/dashboard"
                className={buttonVariants({
                  variant: 'secondary',
                  size: 'md',
                  className: 'w-full',
                })}
              >
                Cancel
              </Link>
            </div>
          </div>
        </aside>
      </form>
    </div>
  );
}
