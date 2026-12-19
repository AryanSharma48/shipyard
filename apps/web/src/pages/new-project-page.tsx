import { useEffect, useRef, useState, type ChangeEvent, type ClipboardEvent, type FormEvent } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link } from '@tanstack/react-router';
import {
  AlertCircle,
  ArrowLeft,
  ArrowRight,
  Check,
  CheckCircle2,
  Copy,
  ExternalLink,
  Eye,
  EyeOff,
  FileText,
  Folder,
  GitBranch,
  GitCommit,
  KeyRound,
  Loader2,
  Lock,
  Plus,
  RefreshCw,
  Rocket,
  Search,
  Sparkles,
  Upload,
  X,
} from 'lucide-react';
import { toast } from 'sonner';
import { StatusBadge } from '@/components/common/status-badge';
import { parseDotEnv, POSIX_ENV_KEY_RE, type ParsedEnvEntry } from '@/lib/env-parser';
import { notifyAndCloseIfGitHubPopup, openGitHubAppPopup } from '@/lib/github-popup';
import { queryKeys } from '@/lib/queryKeys';
import { cn, parseRepoInput, shortSha } from '@/lib/utils';
import {
  api,
  GITHUB_APP_INSTALL_URL,
  type Build,
  type GitHubInstallationRepo,
  type Project,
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
  envError: string | null;
  buildError: string | null;
}

type StepState = 'pending' | 'active' | 'done' | 'failed';

function createDraftRow(key = '', value = ''): DraftEnvRow {
  return { id: `env-${Date.now()}-${Math.random()}`, key, value, showValue: true };
}

function suggestNameFromRepoUrl(url: string): string {
  const cleaned = url.trim().replace(/\/+$/, '').replace(/\.git$/, '');
  const parts = cleaned.split('/');
  return parts[parts.length - 1] || '';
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

function StepTab({
  label,
  subtitle,
  state,
}: {
  label: string;
  subtitle: string;
  state: StepState;
}) {
  return (
    <div
      data-step-state={state}
      className={cn(
        'flex items-center gap-3 rounded-lg border px-3.5 py-3 transition-colors',
        state === 'active' && 'border-foreground bg-panel shadow-[0_1px_2px_rgba(0,0,0,0.05)]',
        state === 'done' && 'border-status-healthy/40 bg-status-healthy/5',
        state === 'failed' && 'border-red-300 bg-red-50/70',
        state === 'pending' && 'border-border bg-canvas/60 opacity-70',
      )}
    >
      <div className="shrink-0">
        {state === 'active' ? (
          <Loader2 className="h-4 w-4 animate-spin text-accent" />
        ) : state === 'done' ? (
          <CheckCircle2 className="h-4 w-4 text-status-healthy" />
        ) : state === 'failed' ? (
          <AlertCircle className="h-4 w-4 text-status-failed" />
        ) : (
          <span className="block h-3.5 w-3.5 rounded-full border-2 border-border" />
        )}
      </div>
      <div className="min-w-0">
        <p className="text-xs font-semibold text-foreground">{label}</p>
        <p className="text-[11px] text-muted truncate">{subtitle}</p>
      </div>
    </div>
  );
}

function FirstDeploymentProgress({ session }: { session: DeploySession }) {
  const { project, build: initialBuild, envError, buildError } = session;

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

  const build = buildQuery.data ?? initialBuild;
  const buildStatus = build?.status.toLowerCase() ?? '';
  const isBuildActive = Boolean(build) && ACTIVE_BUILD_STATUSES.has(buildStatus);
  const isBuildSucceeded = buildStatus === 'succeeded';
  const isBuildFailed = Boolean(buildError) || FAILED_BUILD_STATUSES.has(buildStatus);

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

  const liveUrl = api.appUrl(project.name);
  const elapsed = isBuildActive
    ? formatElapsed(build?.started_at ?? build?.created_at, now)
    : isDeployActive
      ? formatElapsed(linkedDeployment?.started_at ?? linkedDeployment?.created_at ?? build?.finished_at, now)
      : null;

  return (
    <div className="max-w-2xl space-y-6">
      <div>
        <Link
          to="/dashboard"
          className="inline-flex items-center gap-1.5 text-xs text-muted hover:text-foreground mb-3"
        >
          <ArrowLeft className="h-3.5 w-3.5" />
          <span>Back to projects</span>
        </Link>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h1 className="font-sans font-bold text-2xl sm:text-3xl tracking-[-0.03em] text-foreground">
              {project.name}
            </h1>
            <p className="mt-1 text-xs font-mono text-muted">{project.repo_url}</p>
          </div>
          {build && (
            <div className="flex items-center gap-2 text-xs font-mono text-muted">
              <span className="inline-flex items-center gap-1">
                <GitBranch className="h-3.5 w-3.5" />
                {build.branch}
              </span>
              {build.commit_sha && (
                <span className="inline-flex items-center gap-1">
                  <GitCommit className="h-3.5 w-3.5" />
                  {shortSha(build.commit_sha)}
                </span>
              )}
            </div>
          )}
        </div>
      </div>

      {envError && (
        <div className="rounded-lg border border-amber-300 bg-amber-50 px-4 py-3 flex items-start gap-2.5 text-xs text-amber-900">
          <AlertCircle className="h-4 w-4 shrink-0 mt-0.5 text-amber-700" />
          <p className="leading-relaxed">
            Environment variables could not be saved ({envError}). You can add them anytime from{' '}
            <Link
              to="/projects/$projectId/env"
              params={{ projectId: project.id }}
              className="font-medium underline"
            >
              Project Environment Variables
            </Link>
            .
          </p>
        </div>
      )}

      {/* 3-stage deployment tabs */}
      <div className="grid grid-cols-1 sm:grid-cols-3 gap-3" role="status" aria-live="polite">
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

      {/* Stage detail card */}
      {isLive ? (
        <div className="rounded-lg border border-status-healthy/40 bg-panel p-6 shadow-[0_1px_2px_rgba(0,0,0,0.05)] space-y-5">
          <div className="flex items-start gap-3">
            <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-full bg-status-healthy/15 text-status-healthy">
              <Sparkles className="h-5 w-5" />
            </div>
            <div className="min-w-0 space-y-1">
              <h2 className="text-lg font-bold tracking-[-0.02em] text-foreground">
                Your app is live!
              </h2>
              <p className="text-sm text-muted">
                {project.name} has been built, deployed, and passed health checks. You can manage
                deployments, logs, and environment variables from the project dashboard.
              </p>
            </div>
          </div>

          <div className="rounded-md border border-border bg-canvas px-4 py-3 flex flex-col sm:flex-row sm:items-center justify-between gap-3">
            <a
              href={liveUrl}
              target="_blank"
              rel="noreferrer"
              className="font-mono text-sm text-accent hover:underline truncate"
            >
              {liveUrl}
            </a>
            <div className="flex items-center gap-2 shrink-0">
              <button
                type="button"
                onClick={() => {
                  navigator.clipboard.writeText(liveUrl);
                  toast.success('Live URL copied.');
                }}
                className="inline-flex items-center gap-1.5 rounded-md border border-border bg-panel px-3 py-1.5 text-xs font-medium text-foreground hover:border-foreground/40 cursor-pointer"
              >
                <Copy className="h-3.5 w-3.5 text-muted" />
                <span>Copy URL</span>
              </button>
              <a
                href={liveUrl}
                target="_blank"
                rel="noreferrer"
                className="inline-flex items-center gap-1.5 rounded-md bg-accent px-3 py-1.5 text-xs font-medium text-white hover:bg-accent-hover"
              >
                <span>Open App</span>
                <ExternalLink className="h-3.5 w-3.5" />
              </a>
            </div>
          </div>

          <div className="pt-2 border-t border-border flex flex-wrap items-center justify-between gap-3">
            <Link
              to="/projects/$projectId/builds"
              params={{ projectId: project.id }}
              className="inline-flex items-center gap-1.5 text-xs font-medium text-muted hover:text-foreground"
            >
              <FileText className="h-3.5 w-3.5" />
              <span>See Logs</span>
            </Link>
            <Link
              to="/projects/$projectId"
              params={{ projectId: project.id }}
              className="inline-flex items-center gap-1.5 rounded-md bg-foreground px-4 py-2 text-xs font-medium text-canvas hover:opacity-90"
            >
              <span>Continue to Dashboard</span>
              <ArrowRight className="h-3.5 w-3.5" />
            </Link>
          </div>
        </div>
      ) : isBuildFailed || isDeployFailed ? (
        <div className="rounded-lg border border-red-200 bg-panel p-6 space-y-4">
          <div className="flex items-start gap-3">
            <AlertCircle className="h-5 w-5 shrink-0 mt-0.5 text-status-failed" />
            <div className="space-y-1 min-w-0">
              <div className="flex items-center gap-2">
                <h2 className="text-base font-semibold text-foreground">
                  {isBuildFailed ? 'Build failed' : 'Deployment failed'}
                </h2>
                {build && isBuildFailed && <StatusBadge status={build.status} />}
                {linkedDeployment && isDeployFailed && (
                  <StatusBadge status={linkedDeployment.status} />
                )}
              </div>
              <p className="text-xs text-muted leading-relaxed">
                {buildError ||
                  (isBuildFailed ? build?.failure_reason : linkedDeployment?.failure_reason) ||
                  'Check the build logs in the project dashboard for details.'}
              </p>
            </div>
          </div>

          <div className="pt-2 border-t border-border flex flex-wrap items-center justify-end gap-2.5">
            <Link
              to="/projects/$projectId/builds"
              params={{ projectId: project.id }}
              className="inline-flex items-center gap-1.5 rounded-md border border-border bg-canvas px-3.5 py-2 text-xs font-medium text-foreground hover:border-foreground/40"
            >
              <FileText className="h-3.5 w-3.5" />
              <span>See Logs</span>
            </Link>
            <Link
              to="/projects/$projectId"
              params={{ projectId: project.id }}
              className="inline-flex items-center gap-1.5 rounded-md bg-accent px-3.5 py-2 text-xs font-medium text-white hover:bg-accent-hover"
            >
              <span>Go to Dashboard</span>
              <ArrowRight className="h-3.5 w-3.5" />
            </Link>
          </div>
        </div>
      ) : (
        <div className="rounded-lg border border-border bg-panel p-6 shadow-[0_1px_2px_rgba(0,0,0,0.05)] space-y-5">
          <div className="flex items-start justify-between gap-4">
            <div className="flex items-start gap-3 min-w-0">
              <Loader2 className="h-5 w-5 animate-spin text-accent shrink-0 mt-0.5" />
              <div className="space-y-1 min-w-0">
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
                <p className="text-xs text-muted leading-relaxed">
                  {isBuildActive
                    ? 'Building your container image. Your live URL will appear here once the deployment is healthy.'
                    : 'Image built — starting your container and running health checks.'}
                </p>
              </div>
            </div>
            {elapsed && (
              <span className="text-xs font-mono tabular-nums text-muted shrink-0">{elapsed}</span>
            )}
          </div>

          <div className="pt-3 border-t border-border flex flex-wrap items-center justify-between gap-3">
            <Link
              to="/projects/$projectId/builds"
              params={{ projectId: project.id }}
              className="inline-flex items-center gap-1.5 rounded-md border border-border bg-canvas px-3.5 py-2 text-xs font-medium text-foreground hover:border-foreground/40"
            >
              <FileText className="h-3.5 w-3.5" />
              <span>See Logs</span>
            </Link>
            <Link
              to="/projects/$projectId"
              params={{ projectId: project.id }}
              className="inline-flex items-center gap-1.5 text-xs font-medium text-muted hover:text-foreground"
            >
              <span>Go to Dashboard</span>
              <ArrowRight className="h-3.5 w-3.5" />
            </Link>
          </div>
        </div>
      )}
    </div>
  );
}

export function NewProjectPage() {
  const queryClient = useQueryClient();

  const initialRepoUrl = useRef(initialRepoUrlFromSearch());
  const lastInspectedKeyRef = useRef<string | null>(null);
  const inspectRequestIdRef = useRef(0);
  const fileInputRef = useRef<HTMLInputElement>(null);

  const [repoUrl, setRepoUrl] = useState(() => initialRepoUrl.current);
  const [branch, setBranch] = useState('main');
  const [name, setName] = useState(() => suggestNameFromRepoUrl(initialRepoUrl.current));
  const [rootDir, setRootDir] = useState<string>('');
  const [inspection, setInspection] = useState<RepoInspection | null>(null);
  const [inspectError, setInspectError] = useState<string | null>(null);
  const [repoFilter, setRepoFilter] = useState('');
  const [envDrafts, setEnvDrafts] = useState<DraftEnvRow[]>([]);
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
      if (data.branch) {
        setBranch(data.branch);
        const resolvedKey = normalizeInspectKey(data.repo_url, data.branch);
        if (resolvedKey) lastInspectedKeyRef.current = resolvedKey;
      }
      setName((prev) => (prev.trim() ? prev : suggestNameFromRepoUrl(data.repo_url)));
      if (data.suggested_root_dir) {
        setRootDir(data.suggested_root_dir === '.' ? '' : data.suggested_root_dir);
      } else if (data.root_deployable) {
        setRootDir('');
      }
    },
    onError: (err: { response?: { data?: { error?: string } }; message?: string }, vars) => {
      if (vars.requestId !== inspectRequestIdRef.current) return;
      setInspection(null);
      setInspectError(
        err.response?.data?.error ?? err.message ?? 'Failed to inspect repository.',
      );
    },
  });

  const runInspect = (targetRepoUrl: string, targetBranch: string, key: string) => {
    lastInspectedKeyRef.current = key;
    const requestId = ++inspectRequestIdRef.current;
    setInspectError(null);
    inspectMutation.mutate({
      repo_url: targetRepoUrl.trim(),
      branch: targetBranch.trim() || undefined,
      requestId,
    });
  };

  useEffect(() => {
    notifyAndCloseIfGitHubPopup();
  }, []);

  // Auto-inspect whenever a valid GitHub repo URL + branch is entered or prefilled.
  useEffect(() => {
    const key = normalizeInspectKey(repoUrl, branch);
    if (!key) {
      lastInspectedKeyRef.current = null;
      setInspection(null);
      setInspectError(null);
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
    }) => {
      const project = await api.createProject(input.project);
      let envError: string | null = null;
      if (Object.keys(input.envVariables).length > 0) {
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
      let buildError: string | null = null;
      try {
        build = await api.triggerProjectBuild(project.id);
      } catch (err) {
        const apiErr = err as { response?: { data?: { error?: string } }; message?: string };
        buildError = apiErr.response?.data?.error ?? apiErr.message ?? 'Could not queue initial build.';
      }
      return { project, build, envError, buildError };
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
  ) => {
    const draftUpdates = new Map<string, string>();
    const existingKeys = new Set(envDrafts.map((row) => row.key.trim()).filter(Boolean));
    const newEntries: ParsedEnvEntry[] = [];

    for (const entry of entries) {
      if (existingKeys.has(entry.key)) {
        draftUpdates.set(entry.key, entry.value);
      } else {
        newEntries.push(entry);
      }
    }

    const newRows = newEntries.map((entry) => createDraftRow(entry.key, entry.value));
    const nextDrafts = envDrafts.map((row) => {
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

    setEnvDrafts(nextDrafts);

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

  const handleEnvKeyPaste = (rowId: string, e: ClipboardEvent<HTMLInputElement>) => {
    const text = e.clipboardData.getData('text/plain');
    if (!text.includes('=')) return;
    const { entries, skipped } = parseDotEnv(text);
    if (entries.length === 0) return;
    e.preventDefault();
    applyParsedEnvEntries(entries, skipped, rowId);
  };

  const handleEnvFileUpload = async (e: ChangeEvent<HTMLInputElement>) => {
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
      applyParsedEnvEntries(entries, skipped);
    } catch {
      toast.error('Failed to read file.');
    }
  };

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault();
    const trimmedName = name.trim();
    const trimmedRepo = repoUrl.trim();
    if (!trimmedName || !trimmedRepo) {
      toast.error('Project name and repository URL are required.');
      return;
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

    createMutation.mutate({
      project: {
        name: trimmedName,
        repo_url: trimmedRepo,
        default_branch: branch.trim() || 'main',
        root_dir: rootDir.trim() ? rootDir.trim() : null,
      },
      envVariables,
    });
  };

  if (deploySession) {
    return <FirstDeploymentProgress session={deploySession} />;
  }

  const installation = installationQuery.data;
  const filteredRepos = (installation?.repositories ?? []).filter((r) =>
    r.full_name.toLowerCase().includes(repoFilter.trim().toLowerCase()),
  );

  return (
    <div className="max-w-2xl space-y-6">
      <div>
        <Link
          to="/dashboard"
          className="inline-flex items-center gap-1.5 text-xs text-muted hover:text-foreground mb-3"
        >
          <ArrowLeft className="h-3.5 w-3.5" />
          <span>Back to projects</span>
        </Link>
        <h1 className="font-sans font-bold text-2xl sm:text-3xl tracking-[-0.03em] text-foreground">
          New Project
        </h1>
        <p className="mt-1 text-sm text-muted leading-relaxed">
          Select a GitHub repository to auto-detect its directories, add environment variables, and
          start your first deployment.
        </p>
      </div>

      {installation?.installed ? (
        <div className="rounded-lg border border-border bg-panel p-4 space-y-3">
          <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-2">
            <div>
              <p className="text-sm font-medium text-foreground">Import from GitHub</p>
              <p className="text-xs text-muted">
                Pick a repository granted to the Shipyard GitHub App, or paste any URL below.
              </p>
            </div>
            {installation.installation_id != null && (
              <button
                type="button"
                onClick={() =>
                  openGitHubAppPopup(
                    `https://github.com/settings/installations/${installation.installation_id}`,
                    () => queryClient.invalidateQueries({ queryKey: queryKeys.github.installation() }),
                  )
                }
                className="inline-flex items-center gap-1.5 shrink-0 text-xs font-medium text-muted hover:text-foreground cursor-pointer"
              >
                <span>Configure Repo Access</span>
                <ExternalLink className="h-3.5 w-3.5" />
              </button>
            )}
          </div>

          {installation.repositories.length > 5 && (
            <div className="relative">
              <Search className="pointer-events-none absolute left-3 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted" />
              <input
                type="text"
                value={repoFilter}
                onChange={(e) => setRepoFilter(e.target.value)}
                placeholder="Filter repositories..."
                className="w-full rounded-md border border-border bg-canvas pl-8 pr-3 py-1.5 text-xs text-foreground placeholder:text-muted focus:outline-none focus:border-foreground"
              />
            </div>
          )}

          {filteredRepos.length > 0 ? (
            <div className="max-h-56 overflow-y-auto divide-y divide-border rounded-md border border-border bg-canvas">
              {filteredRepos.map((repo) => (
                <button
                  key={repo.full_name}
                  type="button"
                  onClick={() => handleSelectRepo(repo)}
                  className={cn(
                    'w-full flex items-center justify-between gap-3 px-3 py-2 text-left text-xs hover:bg-panel transition-colors cursor-pointer',
                    repoUrl === repo.html_url && 'bg-panel',
                  )}
                >
                  <span className="inline-flex items-center gap-1.5 font-mono text-foreground truncate">
                    {repo.private && <Lock className="h-3 w-3 shrink-0 text-muted" />}
                    <span className="truncate">{repo.full_name}</span>
                  </span>
                  <span className="inline-flex items-center gap-2 shrink-0 text-muted">
                    <span className="font-mono">{repo.default_branch}</span>
                    <span className="rounded border border-border px-1.5 py-0.5 text-[10px]">
                      Import
                    </span>
                  </span>
                </button>
              ))}
            </div>
          ) : (
            <p className="text-xs text-muted">
              {installation.repositories.length === 0
                ? 'No repositories are selected for the GitHub App yet. Click "Configure Repo Access" to grant repositories.'
                : 'No repositories match that filter.'}
            </p>
          )}
        </div>
      ) : (
        GITHUB_APP_INSTALL_URL && (
          <div className="rounded-lg border border-border bg-panel p-4 flex flex-col sm:flex-row sm:items-center justify-between gap-3">
            <div>
              <p className="text-sm font-medium text-foreground">Enable Auto-Deploy on Push</p>
              <p className="mt-0.5 text-xs text-muted">
                Install the Shipyard GitHub App on your repository to automatically redeploy on
                every push to your default branch (and to access private repos).
              </p>
            </div>
            <button
              type="button"
              onClick={() =>
                openGitHubAppPopup(GITHUB_APP_INSTALL_URL, () =>
                  queryClient.invalidateQueries({ queryKey: queryKeys.github.installation() }),
                )
              }
              className="inline-flex items-center gap-1.5 shrink-0 rounded-md border border-border bg-canvas px-3 py-1.5 text-xs font-medium text-foreground hover:border-foreground/40 cursor-pointer"
            >
              <span>Install GitHub App</span>
              <ExternalLink className="h-3.5 w-3.5" />
            </button>
          </div>
        )
      )}

      <form
        onSubmit={handleSubmit}
        className="rounded-lg border border-border bg-panel p-6 shadow-[0_1px_2px_rgba(0,0,0,0.05)] space-y-5"
      >
        {/* Repo URL (auto-inspected) */}
        <div className="space-y-2">
          <label htmlFor="repo-url" className="block text-sm font-medium text-foreground">
            GitHub Repository URL
          </label>
          <input
            id="repo-url"
            type="url"
            required
            placeholder="https://github.com/owner/repo"
            value={repoUrl}
            onChange={(e) => {
              setRepoUrl(e.target.value);
              if (!name.trim()) {
                const guessed = suggestNameFromRepoUrl(e.target.value);
                if (guessed) setName(guessed);
              }
            }}
            className="w-full rounded-md border border-border bg-canvas px-3 py-2 text-sm font-mono text-foreground placeholder:text-muted focus:outline-none focus:border-foreground"
          />

          {inspectMutation.isPending && (
            <div className="flex items-center gap-2 text-xs text-muted">
              <Loader2 className="h-3.5 w-3.5 animate-spin text-accent" />
              <span>Inspecting repository directories...</span>
            </div>
          )}

          {!inspectMutation.isPending && inspectError && (
            <div className="flex items-center justify-between gap-2 rounded-md border border-red-200 bg-red-50 px-3 py-2 text-xs text-red-800">
              <span className="truncate">{inspectError}</span>
              <button
                type="button"
                onClick={() => {
                  const key = normalizeInspectKey(repoUrl, branch);
                  if (key) runInspect(repoUrl, branch, key);
                }}
                className="inline-flex items-center gap-1 font-medium underline shrink-0 cursor-pointer"
              >
                <RefreshCw className="h-3 w-3" />
                <span>Retry</span>
              </button>
            </div>
          )}
        </div>

        {/* Inspection Results */}
        {inspection && (
          <div className="rounded-md border border-border bg-canvas p-4 space-y-3">
            <div className="flex items-center justify-between text-xs">
              <span className="font-semibold text-foreground">Detected Directories</span>
              <span className="font-mono text-muted">branch: {inspection.branch}</span>
            </div>

            <div className="space-y-1.5">
              <button
                type="button"
                onClick={() => setRootDir('')}
                className={cn(
                  'w-full flex items-center justify-between rounded-md border px-3 py-2 text-left text-xs cursor-pointer',
                  rootDir === ''
                    ? 'border-foreground bg-panel text-foreground'
                    : 'border-border bg-panel/60 text-muted hover:text-foreground',
                )}
              >
                <div className="flex items-center gap-2">
                  <Folder className="h-3.5 w-3.5" />
                  <span className="font-mono">/ (repository root)</span>
                </div>
                <div className="flex items-center gap-2">
                  <span className="text-muted">
                    {inspection.root_has_dockerfile
                      ? 'Dockerfile'
                      : inspection.root_deployable
                        ? inspection.root_lockfiles.join(', ') || 'Deployable'
                        : 'Not directly deployable'}
                  </span>
                  {rootDir === '' && <Check className="h-3.5 w-3.5 text-accent" />}
                </div>
              </button>

              {inspection.directories.map((dir) => (
                <button
                  key={dir.path}
                  type="button"
                  onClick={() => setRootDir(dir.path)}
                  className={cn(
                    'w-full flex items-center justify-between rounded-md border px-3 py-2 text-left text-xs cursor-pointer',
                    rootDir === dir.path
                      ? 'border-foreground bg-panel text-foreground'
                      : 'border-border bg-panel/60 text-muted hover:text-foreground',
                  )}
                >
                  <div className="flex items-center gap-2">
                    <Folder className="h-3.5 w-3.5" />
                    <span className="font-mono">/{dir.path}</span>
                  </div>
                  <div className="flex items-center gap-2">
                    <span className="text-muted">
                      {dir.manifests.length > 0
                        ? dir.manifests.join(', ')
                        : (dir.runtime ?? (dir.deployable ? 'Deployable' : 'No manifest'))}
                    </span>
                    {rootDir === dir.path && <Check className="h-3.5 w-3.5 text-accent" />}
                  </div>
                </button>
              ))}
            </div>
          </div>
        )}

        {/* Project Name */}
        <div className="space-y-2">
          <label htmlFor="project-name" className="block text-sm font-medium text-foreground">
            Project Name
          </label>
          <input
            id="project-name"
            type="text"
            required
            placeholder="orders-api"
            value={name}
            onChange={(e) => setName(e.target.value)}
            className="w-full rounded-md border border-border bg-canvas px-3 py-2 text-sm text-foreground placeholder:text-muted focus:outline-none focus:border-foreground"
          />
          <p className="text-xs text-muted">
            Live URL:{' '}
            <code className="font-mono text-foreground">
              {api.appUrl(name.trim() || 'your-project')}
            </code>
          </p>
        </div>

        {/* Branch & Root Dir */}
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
          <div className="space-y-2">
            <label htmlFor="default-branch" className="block text-sm font-medium text-foreground">
              Default Branch
            </label>
            <div className="relative">
              <GitBranch className="h-4 w-4 text-muted absolute left-3 top-2.5" />
              <input
                id="default-branch"
                type="text"
                value={branch}
                onChange={(e) => setBranch(e.target.value)}
                className="w-full rounded-md border border-border bg-canvas pl-9 pr-3 py-2 text-sm font-mono text-foreground focus:outline-none focus:border-foreground"
              />
            </div>
          </div>

          <div className="space-y-2">
            <label htmlFor="root-dir" className="block text-sm font-medium text-foreground">
              Root Directory <span className="text-muted font-normal">(optional)</span>
            </label>
            <input
              id="root-dir"
              type="text"
              placeholder="apps/api"
              value={rootDir}
              onChange={(e) => setRootDir(e.target.value)}
              className="w-full rounded-md border border-border bg-canvas px-3 py-2 text-sm font-mono text-foreground placeholder:text-muted focus:outline-none focus:border-foreground"
            />
          </div>
        </div>

        {/* Environment Variables */}
        <div className="space-y-3 pt-2 border-t border-border">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-1.5">
              <KeyRound className="h-3.5 w-3.5 text-muted" />
              <span className="text-sm font-medium text-foreground">Environment Variables</span>
              <span className="text-xs text-muted">(optional)</span>
            </div>
            <div className="flex items-center gap-2">
              <input
                ref={fileInputRef}
                type="file"
                accept=".env,.env.*,text/plain"
                onChange={handleEnvFileUpload}
                aria-label="Import .env file"
                className="hidden"
              />
              <button
                type="button"
                onClick={() => fileInputRef.current?.click()}
                className="inline-flex items-center gap-1 rounded-md border border-border bg-canvas px-2.5 py-1 text-xs font-medium text-foreground hover:border-foreground/40 cursor-pointer"
              >
                <Upload className="h-3 w-3" />
                <span>Import .env</span>
              </button>
              <button
                type="button"
                onClick={() => setEnvDrafts((prev) => [...prev, createDraftRow()])}
                className="inline-flex items-center gap-1 rounded-md border border-border bg-canvas px-2.5 py-1 text-xs font-medium text-foreground hover:border-foreground/40 cursor-pointer"
              >
                <Plus className="h-3 w-3" />
                <span>Add Variable</span>
              </button>
            </div>
          </div>

          {envDrafts.length === 0 ? (
            <p className="text-xs text-muted">
              Add production secrets or paste <code className="font-mono text-foreground">.env</code>{' '}
              lines before your first build starts.
            </p>
          ) : (
            <div className="space-y-2">
              {envDrafts.map((row) => {
                const keyTrimmed = row.key.trim();
                const keyInvalid = keyTrimmed.length > 0 && !POSIX_ENV_KEY_RE.test(keyTrimmed);
                return (
                  <div key={row.id} className="flex flex-col sm:flex-row sm:items-start gap-2">
                    <div className="sm:w-48 shrink-0 space-y-1">
                      <input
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
                        className="w-full rounded border border-border bg-canvas px-2.5 py-1.5 font-mono text-xs text-foreground placeholder:text-muted focus:outline-none focus:border-foreground"
                      />
                      {keyInvalid && (
                        <p className="text-[11px] text-status-failed">
                          Must match [A-Za-z_][A-Za-z0-9_]*
                        </p>
                      )}
                    </div>

                    <div className="flex-1 min-w-0 relative">
                      <input
                        type={row.showValue ? 'text' : 'password'}
                        value={row.value}
                        onChange={(e) =>
                          setEnvDrafts((prev) =>
                            prev.map((r) => (r.id === row.id ? { ...r, value: e.target.value } : r)),
                          )
                        }
                        placeholder="Value"
                        aria-label="Variable value"
                        className="w-full rounded border border-border bg-canvas px-2.5 py-1.5 pr-8 font-mono text-xs text-foreground placeholder:text-muted focus:outline-none focus:border-foreground"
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
                        className="absolute right-2 top-1/2 -translate-y-1/2 text-muted hover:text-foreground cursor-pointer"
                      >
                        {row.showValue ? (
                          <EyeOff className="h-3.5 w-3.5" />
                        ) : (
                          <Eye className="h-3.5 w-3.5" />
                        )}
                      </button>
                    </div>

                    <button
                      type="button"
                      onClick={() => setEnvDrafts((prev) => prev.filter((r) => r.id !== row.id))}
                      aria-label="Remove variable"
                      className="rounded border border-border bg-canvas p-1.5 text-muted hover:text-foreground cursor-pointer shrink-0 self-start"
                    >
                      <X className="h-3.5 w-3.5" />
                    </button>
                  </div>
                );
              })}
            </div>
          )}
        </div>

        <div className="pt-2 flex items-center justify-end gap-3 border-t border-border">
          <Link
            to="/dashboard"
            className="rounded-md border border-border bg-panel px-4 py-2 text-sm font-medium text-muted hover:text-foreground"
          >
            Cancel
          </Link>
          <button
            type="submit"
            disabled={createMutation.isPending}
            className="inline-flex items-center gap-1.5 rounded-md bg-accent px-4 py-2 text-sm font-medium text-white hover:bg-accent-hover disabled:opacity-50 cursor-pointer"
          >
            <Rocket className="h-4 w-4" />
            <span>{createMutation.isPending ? 'Starting Deployment...' : 'Start Deployment'}</span>
          </button>
        </div>
      </form>
    </div>
  );
}
