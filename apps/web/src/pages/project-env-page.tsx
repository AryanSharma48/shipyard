import { useRef, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { useParams } from '@tanstack/react-router';
import { toast } from 'sonner';
import {
  createDraftRow,
  EnvDraftRows,
  mergeDraftRows,
  readDotEnvFile,
  type DraftEnvRow,
} from '@/components/common/env-draft-list';
import { Skeleton } from '@/components/common/skeleton';
import { Alert } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { Input, Select } from '@/components/ui/input';
import { Panel } from '@/components/ui/panel';
import { parseDotEnv, POSIX_ENV_KEY_RE, type ParsedEnvEntry } from '@/lib/env-parser';
import { queryKeys } from '@/lib/queryKeys';
import { cn, formatRelativeTime } from '@/lib/utils';
import { api, type BuildTarget } from '@/services/api';

const ENV_SKELETONS = [1, 2, 3];

export function ProjectEnvPage() {
  const { projectId } = useParams({ strict: false }) as { projectId: string };
  const queryClient = useQueryClient();

  const [environment, setEnvironment] = useState('production');
  const [activeTarget, setActiveTarget] = useState<BuildTarget>('frontend');
  const [lastSavedTarget, setLastSavedTarget] = useState<BuildTarget | null>(null);
  // Existing keys explicitly opened for value replacement: key -> { value, showValue }
  const [replacements, setReplacements] = useState<
    Record<string, { value: string; showValue: boolean }>
  >({});
  // Brand-new unsaved variables
  const [drafts, setDrafts] = useState<DraftEnvRow[]>([]);
  // Inline delete confirmation
  const [confirmDeleteKey, setConfirmDeleteKey] = useState<string | null>(null);
  const [showRedeployPrompt, setShowRedeployPrompt] = useState(false);
  const fileInputRef = useRef<HTMLInputElement>(null);

  const projectQuery = useQuery({
    queryKey: queryKeys.projects.detail(projectId),
    queryFn: () => api.getProject(projectId),
    enabled: Boolean(projectId),
  });
  const projectMode = projectQuery.data?.project_mode;
  const isFullstack = projectMode === 'fullstack';
  const scopedTarget: BuildTarget | undefined = isFullstack ? activeTarget : undefined;
  const effectiveRedeployTarget: BuildTarget | undefined = isFullstack
    ? (lastSavedTarget ?? activeTarget)
    : projectMode === 'static'
      ? 'frontend'
      : undefined;

  const envQuery = useQuery({
    queryKey: queryKeys.envVars.list(projectId, environment, scopedTarget),
    queryFn: () => api.listEnvVars(projectId, environment, scopedTarget),
  });

  const existingVars = envQuery.data?.variables ?? [];

  const upsertMutation = useMutation({
    mutationFn: (variables: Record<string, string>) =>
      api.upsertEnvVars(projectId, {
        environment,
        ...(scopedTarget ? { target: scopedTarget } : {}),
        variables,
      }),
    onSuccess: () => {
      const scopeLabel = scopedTarget ? `${scopedTarget} (${environment})` : environment;
      toast.success(`Saved environment variables for ${scopeLabel}.`);
      setReplacements({});
      setDrafts([]);
      if (scopedTarget) setLastSavedTarget(scopedTarget);
      setShowRedeployPrompt(true);
      queryClient.invalidateQueries({
        queryKey: queryKeys.envVars.list(projectId, environment, scopedTarget),
      });
    },
    onError: (err: Error) => {
      toast.error(err.message || 'Failed to save environment variables.');
    },
  });

  const deleteMutation = useMutation({
    mutationFn: (key: string) => api.deleteEnvVar(projectId, key, environment, scopedTarget),
    onSuccess: (_data, key) => {
      toast.success(`Deleted ${key} from ${environment}.`);
      setConfirmDeleteKey(null);
      if (scopedTarget) setLastSavedTarget(scopedTarget);
      setShowRedeployPrompt(true);
      setReplacements((prev) => {
        const next = { ...prev };
        delete next[key];
        return next;
      });
      queryClient.invalidateQueries({
        queryKey: queryKeys.envVars.list(projectId, environment, scopedTarget),
      });
    },
    onError: (err: Error) => {
      toast.error(err.message || 'Failed to delete environment variable.');
    },
  });

  const redeployMutation = useMutation({
    mutationFn: () =>
      api.triggerProjectBuild(
        projectId,
        effectiveRedeployTarget ? { target: effectiveRedeployTarget } : {},
      ),
    onSuccess: () => {
      const label = isFullstack
        ? `${effectiveRedeployTarget === 'frontend' ? 'Frontend' : 'Backend'} build`
        : 'Redeploy';
      toast.success(`${label} triggered with updated environment variables.`);
      setShowRedeployPrompt(false);
      queryClient.invalidateQueries({
        queryKey: queryKeys.builds.list(projectId),
      });
    },
    onError: (err: Error) => {
      toast.error(err.message || 'Failed to trigger redeploy.');
    },
  });

  const handleTargetChange = (nextTarget: BuildTarget) => {
    if (nextTarget === activeTarget) return;
    setActiveTarget(nextTarget);
    setReplacements({});
    setDrafts([]);
    setConfirmDeleteKey(null);
  };

  const insertBackendUrlPlaceholder = (placeholder: string) => {
    setDrafts((prev) => [...prev, createDraftRow('', placeholder)]);
  };

  const handleEnvironmentChange = (nextEnv: string) => {
    setEnvironment(nextEnv);
    setReplacements({});
    setDrafts([]);
    setConfirmDeleteKey(null);
  };

  const addDraftRow = () => {
    setDrafts((prev) => [...prev, createDraftRow()]);
  };

  const applyParsedEntries = (
    entries: ParsedEnvEntry[],
    skipped: number,
    targetDraftId?: string,
  ) => {
    const existingKeys = new Set(existingVars.map((v) => v.key));
    const nextReplacements: Record<string, { value: string; showValue: boolean }> = {};
    const draftEntries: ParsedEnvEntry[] = [];

    for (const entry of entries) {
      if (existingKeys.has(entry.key)) {
        nextReplacements[entry.key] = { value: entry.value, showValue: false };
      } else {
        draftEntries.push(entry);
      }
    }

    const replacedCount = Object.keys(nextReplacements).length;
    if (replacedCount > 0) {
      setReplacements((prev) => ({ ...prev, ...nextReplacements }));
    }

    const { nextDrafts, addedCount, updatedCount } = mergeDraftRows(
      drafts,
      draftEntries,
      targetDraftId,
    );
    setDrafts(nextDrafts);

    const parts: string[] = [];
    if (addedCount > 0) {
      parts.push(`added ${addedCount} ${addedCount === 1 ? 'variable' : 'variables'}`);
    }
    if (replacedCount > 0) {
      parts.push(`staged ${replacedCount} existing for replacement`);
    }
    if (updatedCount > 0) {
      parts.push(`updated ${updatedCount} ${updatedCount === 1 ? 'draft' : 'drafts'}`);
    }
    const summary = parts.join(', ');
    const skippedNote =
      skipped > 0 ? ` (${skipped} ${skipped === 1 ? 'line' : 'lines'} skipped)` : '';
    if (summary) {
      toast.success(`${summary[0].toUpperCase()}${summary.slice(1)}${skippedNote}.`);
    }
  };

  const handleKeyPaste = (rowId: string, e: React.ClipboardEvent<HTMLInputElement>) => {
    const text = e.clipboardData.getData('text/plain');
    if (!text.includes('=')) return;
    const { entries, skipped } = parseDotEnv(text);
    if (entries.length === 0) return;
    e.preventDefault();
    applyParsedEntries(entries, skipped, rowId);
  };

  const handleFileUpload = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const parsed = await readDotEnvFile(e);
    if (parsed) applyParsedEntries(parsed.entries, parsed.skipped);
  };

  const startReplace = (key: string) => {
    setReplacements((prev) => ({
      ...prev,
      [key]: { value: '', showValue: false },
    }));
  };

  const cancelReplace = (key: string) => {
    setReplacements((prev) => {
      const next = { ...prev };
      delete next[key];
      return next;
    });
  };

  const pendingCount = Object.keys(replacements).length + drafts.length;

  const handleSave = (e: React.FormEvent) => {
    e.preventDefault();
    const payload: Record<string, string> = {};

    for (const [key, entry] of Object.entries(replacements)) {
      payload[key] = entry.value;
    }

    for (const row of drafts) {
      const trimmedKey = row.key.trim();
      if (!trimmedKey) {
        toast.error('Every new variable must have a key.');
        return;
      }
      if (!POSIX_ENV_KEY_RE.test(trimmedKey)) {
        toast.error(
          `Invalid key "${trimmedKey}". Keys must match POSIX format: [A-Za-z_][A-Za-z0-9_]*.`,
        );
        return;
      }
      payload[trimmedKey] = row.value;
    }

    if (Object.keys(payload).length === 0) return;
    upsertMutation.mutate(payload);
  };

  return (
    <form onSubmit={handleSave} className="space-y-4">
      {isFullstack && (
        <div
          className="inline-flex rounded-control border border-border bg-panel p-1"
          role="tablist"
          aria-label="Environment variable target"
        >
          {(['frontend', 'backend'] as const).map((target) => {
            const selected = activeTarget === target;
            return (
              <button
                key={target}
                type="button"
                role="tab"
                aria-selected={selected}
                onClick={() => handleTargetChange(target)}
                className={cn(
                  'rounded px-3 py-1.5 text-xs font-medium transition-colors duration-150',
                  selected
                    ? 'bg-foreground text-panel shadow-sm'
                    : 'text-muted hover:text-foreground',
                )}
              >
                {target === 'frontend' ? 'Frontend (Static Build)' : 'Backend (Container Runtime)'}
              </button>
            );
          })}
        </div>
      )}

      <Panel className="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
        <div className="flex items-center gap-3">
          <div className="text-xs font-medium text-foreground">Environment</div>
          <Select
            value={environment}
            onChange={(e) => handleEnvironmentChange(e.target.value)}
            aria-label="Target environment"
          >
            <option value="production">production</option>
            <option value="staging">staging</option>
          </Select>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <input
            ref={fileInputRef}
            type="file"
            accept=".env,.env.*,text/plain"
            onChange={handleFileUpload}
            aria-label="Import .env file"
            className="hidden"
          />
          {((isFullstack && activeTarget === 'frontend') || projectMode === 'static') && (
            <>
              <Button
                variant="secondary"
                size="sm"
                onClick={() => insertBackendUrlPlaceholder('${SHIPYARD_API_URL}')}
              >
                + Add API URL (/api)
              </Button>
              {isFullstack && (
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => insertBackendUrlPlaceholder('${SHIPYARD_APP_URL}')}
                >
                  + Add App URL (WebSocket)
                </Button>
              )}
            </>
          )}
          <Button
            variant="secondary"
            size="sm"
            onClick={() => fileInputRef.current?.click()}
          >
            Import .env
          </Button>

          <Button variant="secondary" size="sm" onClick={addDraftRow}>
            Add Variable
          </Button>

          <Button
            type="submit"
            variant="primary"
            size="sm"
            disabled={pendingCount === 0 || upsertMutation.isPending}
            aria-busy={upsertMutation.isPending}
          >
            {upsertMutation.isPending
              ? 'Saving...'
              : pendingCount > 0
                ? `Save Changes (${pendingCount})`
                : 'Save Changes'}
          </Button>
        </div>
      </Panel>

      {showRedeployPrompt && (
        <Alert
          variant="info"
          className="flex flex-wrap items-center justify-between gap-3 text-foreground"
        >
          <span>
            {isFullstack
              ? `${effectiveRedeployTarget === 'frontend' ? 'Frontend' : 'Backend'} environment variables updated for `
              : 'Environment variables updated for '}
            <span className="font-mono font-medium">{environment}</span>.{' '}
            {isFullstack && effectiveRedeployTarget === 'frontend'
              ? 'Rebuild the frontend to bake the updated values into your static bundle.'
              : 'Redeploy to apply the new values.'}
          </span>
          <span className="flex items-center gap-2">
            <Button
              variant="primary"
              size="sm"
              onClick={() => redeployMutation.mutate()}
              disabled={redeployMutation.isPending}
              aria-busy={redeployMutation.isPending}
            >
              {redeployMutation.isPending
                ? 'Triggering...'
                : isFullstack
                  ? `Rebuild ${effectiveRedeployTarget === 'frontend' ? 'Frontend' : 'Backend'}`
                  : 'Redeploy'}
            </Button>
            <Button
              variant="ghost"
              size="sm"
              onClick={() => setShowRedeployPrompt(false)}
              aria-label="Dismiss redeploy prompt"
            >
              Dismiss
            </Button>
          </span>
        </Alert>
      )}

      <Alert variant="info">
        Saved values are write-only and always masked (
        <span className="font-mono text-foreground">********</span>) on read. Use{' '}
        <span className="font-medium text-foreground">Replace</span> to overwrite an existing
        secret, paste <span className="font-mono text-foreground">.env</span> lines into a key
        field, or use <span className="font-medium text-foreground">Import .env</span>. Environment
        variable changes take effect on the next deployment.
      </Alert>

      <Panel className="overflow-hidden">
        {envQuery.isLoading ? (
          <div className="space-y-3 p-6">
            {ENV_SKELETONS.map((i) => (
              <Skeleton key={i} className="h-9 w-full" />
            ))}
          </div>
        ) : envQuery.isError ? (
          <div className="p-5">
            <Alert
              variant="danger"
              className="flex flex-col justify-between gap-3 p-4 sm:flex-row sm:items-center"
            >
              <p>Failed to load environment variables.</p>
              <Button variant="secondary" size="sm" onClick={() => envQuery.refetch()}>
                Retry
              </Button>
            </Alert>
          </div>
        ) : existingVars.length === 0 && drafts.length === 0 ? (
          <div className="space-y-2 p-10 text-center">
            <p className="text-sm font-medium text-foreground">
              No variables configured for {environment}
            </p>
            <p className="text-xs text-muted">
              Add runtime secrets or configuration keys that will be injected into your container.
            </p>
          </div>
        ) : (
          <div className="divide-y divide-border">
            {existingVars.map((item) => {
              const replacement = replacements[item.key];
              const isDeleting = confirmDeleteKey === item.key;
              const isBusy = deleteMutation.isPending && deleteMutation.variables === item.key;

              return (
                <div
                  key={item.key}
                  className="flex flex-col justify-between gap-3 px-4 py-3 sm:flex-row sm:items-center"
                >
                  <div className="min-w-0 shrink-0 sm:w-56">
                    <p className="truncate font-mono text-xs font-medium text-foreground">
                      {item.key}
                    </p>
                    <p className="text-[11px] text-muted">
                      Updated {formatRelativeTime(item.updated_at)}
                    </p>
                  </div>

                  <div className="min-w-0 flex-1">
                    {replacement ? (
                      <div className="relative">
                        <Input
                          type={replacement.showValue ? 'text' : 'password'}
                          value={replacement.value}
                          onChange={(e) =>
                            setReplacements((prev) => ({
                              ...prev,
                              [item.key]: { ...prev[item.key], value: e.target.value },
                            }))
                          }
                          placeholder="Enter new value to replace..."
                          autoFocus
                          className="px-2.5 py-1.5 pr-14 font-mono text-xs"
                        />
                        <button
                          type="button"
                          onClick={() =>
                            setReplacements((prev) => ({
                              ...prev,
                              [item.key]: {
                                ...prev[item.key],
                                showValue: !prev[item.key].showValue,
                              },
                            }))
                          }
                          aria-label={replacement.showValue ? 'Hide new value' : 'Show new value'}
                          className="absolute right-2 top-1/2 -translate-y-1/2 text-xs font-medium text-muted hover:text-foreground"
                        >
                          {replacement.showValue ? 'Hide' : 'Show'}
                        </button>
                      </div>
                    ) : (
                      <span className="inline-flex items-center rounded-control border border-border bg-canvas px-2.5 py-1 font-mono text-xs text-muted">
                        {item.value || '(empty)'}
                      </span>
                    )}
                  </div>

                  <div className="flex shrink-0 items-center gap-1.5">
                    {replacement ? (
                      <Button
                        variant="secondary"
                        size="sm"
                        onClick={() => cancelReplace(item.key)}
                      >
                        Cancel
                      </Button>
                    ) : (
                      <Button
                        variant="secondary"
                        size="sm"
                        onClick={() => startReplace(item.key)}
                      >
                        Replace
                      </Button>
                    )}

                    {isDeleting ? (
                      <div className="inline-flex items-center gap-1">
                        <Button
                          variant="danger"
                          size="sm"
                          onClick={() => deleteMutation.mutate(item.key)}
                          disabled={isBusy}
                          aria-busy={isBusy}
                        >
                          Confirm
                        </Button>
                        <Button
                          variant="secondary"
                          size="sm"
                          onClick={() => setConfirmDeleteKey(null)}
                        >
                          Cancel
                        </Button>
                      </div>
                    ) : (
                      <Button
                        variant="secondary-danger"
                        size="sm"
                        onClick={() => setConfirmDeleteKey(item.key)}
                        aria-label={`Delete ${item.key}`}
                      >
                        Delete
                      </Button>
                    )}
                  </div>
                </div>
              );
            })}

            <EnvDraftRows
              rows={drafts}
              onChange={setDrafts}
              onPasteKey={handleKeyPaste}
              keyPlaceholder="NEW_VAR_KEY"
              rowClassName="flex flex-col gap-3 bg-canvas/50 px-4 py-3 sm:flex-row sm:items-start"
              keyWidthClass="sm:w-56"
            />
          </div>
        )}
      </Panel>
    </form>
  );
}
