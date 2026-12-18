import { useRef, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { useParams } from '@tanstack/react-router';
import {
  Check,
  Eye,
  EyeOff,
  Info,
  KeyRound,
  Pencil,
  Plus,
  Rocket,
  Save,
  Trash2,
  Upload,
  X,
} from 'lucide-react';
import { toast } from 'sonner';
import { Skeleton } from '@/components/common/skeleton';
import { parseDotEnv, POSIX_ENV_KEY_RE, type ParsedEnvEntry } from '@/lib/env-parser';
import { queryKeys } from '@/lib/queryKeys';
import { formatRelativeTime } from '@/lib/utils';
import { api } from '@/services/api';

const ENV_SKELETONS = [1, 2, 3];
const MAX_ENV_FILE_BYTES = 1_000_000;

function createDraftRow(key = '', value = ''): DraftRow {
  return { id: `draft-${Date.now()}-${Math.random()}`, key, value, showValue: true };
}

interface DraftRow {
  id: string;
  key: string;
  value: string;
  showValue: boolean;
}

export function ProjectEnvPage() {
  const { projectId } = useParams({ strict: false }) as { projectId: string };
  const queryClient = useQueryClient();

  const [environment, setEnvironment] = useState('production');
  // Existing keys explicitly opened for value replacement: key -> { value, showValue }
  const [replacements, setReplacements] = useState<
    Record<string, { value: string; showValue: boolean }>
  >({});
  // Brand-new unsaved variables
  const [drafts, setDrafts] = useState<DraftRow[]>([]);
  // Inline delete confirmation
  const [confirmDeleteKey, setConfirmDeleteKey] = useState<string | null>(null);
  const [showRedeployPrompt, setShowRedeployPrompt] = useState(false);
  const fileInputRef = useRef<HTMLInputElement>(null);

  const envQuery = useQuery({
    queryKey: queryKeys.envVars.list(projectId, environment),
    queryFn: () => api.listEnvVars(projectId, environment),
  });

  const existingVars = envQuery.data?.variables ?? [];

  const upsertMutation = useMutation({
    mutationFn: (variables: Record<string, string>) =>
      api.upsertEnvVars(projectId, { environment, variables }),
    onSuccess: () => {
      toast.success(`Saved environment variables for ${environment}.`);
      setReplacements({});
      setDrafts([]);
      setShowRedeployPrompt(true);
      queryClient.invalidateQueries({
        queryKey: queryKeys.envVars.list(projectId, environment),
      });
    },
    onError: (err: Error) => {
      toast.error(err.message || 'Failed to save environment variables.');
    },
  });

  const deleteMutation = useMutation({
    mutationFn: (key: string) => api.deleteEnvVar(projectId, key, environment),
    onSuccess: (_data, key) => {
      toast.success(`Deleted ${key} from ${environment}.`);
      setConfirmDeleteKey(null);
      setShowRedeployPrompt(true);
      setReplacements((prev) => {
        const next = { ...prev };
        delete next[key];
        return next;
      });
      queryClient.invalidateQueries({
        queryKey: queryKeys.envVars.list(projectId, environment),
      });
    },
    onError: (err: Error) => {
      toast.error(err.message || 'Failed to delete environment variable.');
    },
  });

  const redeployMutation = useMutation({
    mutationFn: () => api.triggerProjectBuild(projectId, {}),
    onSuccess: () => {
      toast.success('Redeploy triggered with updated environment variables.');
      setShowRedeployPrompt(false);
      queryClient.invalidateQueries({
        queryKey: queryKeys.builds.list(projectId),
      });
    },
    onError: (err: Error) => {
      toast.error(err.message || 'Failed to trigger redeploy.');
    },
  });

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
    const draftUpdates = new Map<string, string>();
    const existingDraftKeys = new Set(drafts.map((row) => row.key.trim()).filter(Boolean));
    const newEntries: ParsedEnvEntry[] = [];

    for (const entry of entries) {
      if (existingKeys.has(entry.key)) {
        nextReplacements[entry.key] = { value: entry.value, showValue: false };
      } else if (existingDraftKeys.has(entry.key)) {
        draftUpdates.set(entry.key, entry.value);
      } else {
        newEntries.push(entry);
      }
    }

    const replacedCount = Object.keys(nextReplacements).length;
    if (replacedCount > 0) {
      setReplacements((prev) => ({ ...prev, ...nextReplacements }));
    }

    const newRows = newEntries.map((entry) => createDraftRow(entry.key, entry.value));
    const nextDrafts = drafts.map((row) => {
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

    setDrafts(nextDrafts);

    const parts: string[] = [];
    if (newRows.length > 0) {
      parts.push(`added ${newRows.length} ${newRows.length === 1 ? 'variable' : 'variables'}`);
    }
    if (replacedCount > 0) {
      parts.push(`staged ${replacedCount} existing for replacement`);
    }
    if (draftUpdates.size > 0) {
      parts.push(`updated ${draftUpdates.size} ${draftUpdates.size === 1 ? 'draft' : 'drafts'}`);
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
      applyParsedEntries(entries, skipped);
    } catch {
      toast.error('Failed to read file.');
    }
  };

  const updateDraft = (id: string, patch: Partial<DraftRow>) => {
    setDrafts((prev) => prev.map((row) => (row.id === id ? { ...row, ...patch } : row)));
  };

  const removeDraft = (id: string) => {
    setDrafts((prev) => prev.filter((row) => row.id !== id));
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
      {/* Scope & actions bar */}
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-border bg-panel px-4 py-3">
        <div className="flex items-center gap-3">
          <div className="flex items-center gap-1.5 text-xs font-medium text-foreground">
            <KeyRound className="h-3.5 w-3.5 text-muted" />
            <span>Environment</span>
          </div>
          <select
            value={environment}
            onChange={(e) => handleEnvironmentChange(e.target.value)}
            aria-label="Target environment"
            className="rounded border border-border bg-canvas px-2.5 py-1 text-xs font-medium text-foreground focus:outline-none focus:border-foreground/40"
          >
            <option value="production">production</option>
            <option value="staging">staging</option>
          </select>
        </div>

        <div className="flex items-center gap-2">
          <input
            ref={fileInputRef}
            type="file"
            accept=".env,.env.*,text/plain"
            onChange={handleFileUpload}
            aria-label="Import .env file"
            className="hidden"
          />
          <button
            type="button"
            onClick={() => fileInputRef.current?.click()}
            className="inline-flex items-center gap-1.5 rounded-md border border-border bg-panel px-3 py-1.5 text-xs font-medium text-foreground hover:border-foreground/30 cursor-pointer"
          >
            <Upload className="h-3.5 w-3.5" />
            <span>Import .env</span>
          </button>

          <button
            type="button"
            onClick={addDraftRow}
            className="inline-flex items-center gap-1.5 rounded-md border border-border bg-panel px-3 py-1.5 text-xs font-medium text-foreground hover:border-foreground/30 cursor-pointer"
          >
            <Plus className="h-3.5 w-3.5" />
            <span>Add Variable</span>
          </button>

          <button
            type="submit"
            disabled={pendingCount === 0 || upsertMutation.isPending}
            className="inline-flex items-center gap-1.5 rounded-md bg-accent px-3 py-1.5 text-xs font-medium text-white hover:opacity-90 disabled:opacity-40 cursor-pointer"
          >
            <Save className="h-3.5 w-3.5" />
            <span>
              {upsertMutation.isPending
                ? 'Saving...'
                : pendingCount > 0
                  ? `Save Changes (${pendingCount})`
                  : 'Save Changes'}
            </span>
          </button>
        </div>
      </div>

      {/* Redeploy prompt after env changes */}
      {showRedeployPrompt && (
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-accent/40 bg-accent/10 px-4 py-3 text-xs">
          <div className="flex items-center gap-2 text-foreground">
            <Rocket className="h-4 w-4 shrink-0 text-accent" />
            <span>
              Environment variables updated for <span className="font-mono font-medium">{environment}</span>.
              Redeploy to apply the new values.
            </span>
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => redeployMutation.mutate()}
              disabled={redeployMutation.isPending}
              className="inline-flex items-center gap-1.5 rounded-md bg-accent px-3 py-1.5 text-xs font-medium text-white hover:opacity-90 disabled:opacity-40 cursor-pointer"
            >
              <Rocket className="h-3.5 w-3.5" />
              <span>{redeployMutation.isPending ? 'Triggering...' : 'Redeploy'}</span>
            </button>
            <button
              type="button"
              onClick={() => setShowRedeployPrompt(false)}
              aria-label="Dismiss redeploy prompt"
              className="rounded border border-border bg-panel p-1.5 text-muted hover:text-foreground cursor-pointer"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
        </div>
      )}

      {/* Info banner */}
      <div className="flex items-start gap-2.5 rounded-lg border border-border bg-panel px-4 py-3 text-xs text-muted">
        <Info className="h-4 w-4 shrink-0 mt-0.5 text-foreground" />
        <p className="leading-relaxed">
          Saved values are write-only and always masked (<span className="font-mono text-foreground">********</span>)
          on read. Use <span className="font-medium text-foreground">Replace</span> to overwrite an existing
          secret, paste <span className="font-mono text-foreground">.env</span> lines into a key field, or use{' '}
          <span className="font-medium text-foreground">Import .env</span>. Environment variable changes take effect
          on the next deployment.
        </p>
      </div>

      {/* Variables table */}
      <div className="rounded-lg border border-border bg-panel overflow-hidden">
        {envQuery.isLoading ? (
          <div className="p-6 space-y-3">
            {ENV_SKELETONS.map((i) => (
              <Skeleton key={i} className="h-9 w-full" />
            ))}
          </div>
        ) : envQuery.isError ? (
          <div className="p-6 text-sm text-status-failed">
            Failed to load environment variables.
          </div>
        ) : existingVars.length === 0 && drafts.length === 0 ? (
          <div className="p-10 text-center space-y-2">
            <p className="text-sm font-medium text-foreground">
              No variables configured for {environment}
            </p>
            <p className="text-xs text-muted">
              Add runtime secrets or configuration keys that will be injected into your ECS Fargate container.
            </p>
          </div>
        ) : (
          <div className="divide-y divide-border">
            {/* Existing masked rows */}
            {existingVars.map((item) => {
              const replacement = replacements[item.key];
              const isDeleting = confirmDeleteKey === item.key;

              return (
                <div
                  key={item.key}
                  className="flex flex-col sm:flex-row sm:items-center justify-between gap-3 px-4 py-3"
                >
                  <div className="min-w-0 sm:w-56 shrink-0">
                    <p className="font-mono text-xs font-medium text-foreground truncate">
                      {item.key}
                    </p>
                    <p className="text-[11px] text-muted">
                      Updated {formatRelativeTime(item.updated_at)}
                    </p>
                  </div>

                  <div className="flex-1 min-w-0">
                    {replacement ? (
                      <div className="relative">
                        <input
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
                          className="w-full rounded border border-accent bg-canvas px-2.5 py-1.5 pr-8 font-mono text-xs text-foreground placeholder:text-muted focus:outline-none"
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
                          className="absolute right-2 top-1/2 -translate-y-1/2 text-muted hover:text-foreground cursor-pointer"
                        >
                          {replacement.showValue ? (
                            <EyeOff className="h-3.5 w-3.5" />
                          ) : (
                            <Eye className="h-3.5 w-3.5" />
                          )}
                        </button>
                      </div>
                    ) : (
                      <span className="inline-flex items-center rounded bg-canvas px-2.5 py-1 font-mono text-xs text-muted border border-border">
                        {item.value || '(empty)'}
                      </span>
                    )}
                  </div>

                  <div className="flex items-center gap-1.5 shrink-0">
                    {replacement ? (
                      <button
                        type="button"
                        onClick={() => cancelReplace(item.key)}
                        className="inline-flex items-center gap-1 rounded border border-border px-2.5 py-1 text-xs text-muted hover:text-foreground cursor-pointer"
                      >
                        <X className="h-3.5 w-3.5" />
                        <span>Cancel</span>
                      </button>
                    ) : (
                      <button
                        type="button"
                        onClick={() => startReplace(item.key)}
                        className="inline-flex items-center gap-1 rounded border border-border bg-panel px-2.5 py-1 text-xs font-medium text-foreground hover:border-foreground/30 cursor-pointer"
                      >
                        <Pencil className="h-3 w-3 text-muted" />
                        <span>Replace</span>
                      </button>
                    )}

                    {isDeleting ? (
                      <div className="inline-flex items-center gap-1">
                        <button
                          type="button"
                          onClick={() => deleteMutation.mutate(item.key)}
                          disabled={deleteMutation.isPending}
                          className="inline-flex items-center gap-1 rounded bg-status-failed px-2 py-1 text-xs font-medium text-white hover:opacity-90 cursor-pointer"
                        >
                          <Check className="h-3 w-3" />
                          <span>Confirm</span>
                        </button>
                        <button
                          type="button"
                          onClick={() => setConfirmDeleteKey(null)}
                          className="rounded border border-border px-2 py-1 text-xs text-muted hover:text-foreground cursor-pointer"
                        >
                          Cancel
                        </button>
                      </div>
                    ) : (
                        <button
                        type="button"
                        onClick={() => setConfirmDeleteKey(item.key)}
                        title={`Delete ${item.key}`}
                        className="rounded border border-border p-1.5 text-muted hover:border-status-failed/40 hover:text-status-failed cursor-pointer"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    )}
                  </div>
                </div>
              );
            })}

            {/* New unsaved draft rows */}
            {drafts.map((row) => {
              const keyTrimmed = row.key.trim();
              const keyInvalid = keyTrimmed.length > 0 && !POSIX_ENV_KEY_RE.test(keyTrimmed);
              return (
                <div
                  key={row.id}
                  className="flex flex-col sm:flex-row sm:items-start gap-3 px-4 py-3 bg-canvas/50"
                >
                  <div className="sm:w-56 shrink-0 space-y-1">
                    <input
                      type="text"
                      value={row.key}
                      onChange={(e) => updateDraft(row.id, { key: e.target.value.toUpperCase() })}
                      onPaste={(e) => handleKeyPaste(row.id, e)}
                      placeholder="NEW_VAR_KEY"
                      aria-label="Variable key"
                      className="w-full rounded border border-border bg-panel px-2.5 py-1.5 font-mono text-xs text-foreground placeholder:text-muted focus:outline-none focus:border-foreground/40"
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
                      onChange={(e) => updateDraft(row.id, { value: e.target.value })}
                      placeholder="Value"
                      aria-label="Variable value"
                      className="w-full rounded border border-border bg-panel px-2.5 py-1.5 pr-8 font-mono text-xs text-foreground placeholder:text-muted focus:outline-none focus:border-foreground/40"
                    />
                    <button
                      type="button"
                      onClick={() => updateDraft(row.id, { showValue: !row.showValue })}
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
                    onClick={() => removeDraft(row.id)}
                    title="Remove draft row"
                    className="rounded border border-border bg-panel p-1.5 text-muted hover:text-foreground cursor-pointer shrink-0"
                  >
                    <X className="h-3.5 w-3.5" />
                  </button>
                </div>
              );
            })}
          </div>
        )}
      </div>
    </form>
  );
}
