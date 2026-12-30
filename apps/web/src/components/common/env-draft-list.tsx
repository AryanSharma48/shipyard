import type { ChangeEvent, ClipboardEvent } from 'react';
import { toast } from 'sonner';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { parseDotEnv, POSIX_ENV_KEY_RE, type ParsedEnvEntry } from '@/lib/env-parser';

export const MAX_ENV_FILE_BYTES = 1_000_000;

export interface DraftEnvRow {
  id: string;
  key: string;
  value: string;
  showValue: boolean;
}

export function createDraftRow(key = '', value = ''): DraftEnvRow {
  return { id: `env-${Date.now()}-${Math.random()}`, key, value, showValue: true };
}

export function mergeDraftRows(
  currentRows: DraftEnvRow[],
  entries: ParsedEnvEntry[],
  targetDraftId?: string,
): { nextDrafts: DraftEnvRow[]; addedCount: number; updatedCount: number } {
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
    const idx = nextDrafts.findIndex((row) => row.id === targetDraftId);
    const target = idx >= 0 ? nextDrafts[idx] : undefined;
    if (target && !target.key.trim() && !target.value) {
      nextDrafts.splice(idx, 1, ...newRows);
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

  return { nextDrafts, addedCount: newRows.length, updatedCount: draftUpdates.size };
}

export async function readDotEnvFile(
  e: ChangeEvent<HTMLInputElement>,
): Promise<{ entries: ParsedEnvEntry[]; skipped: number } | null> {
  const file = e.target.files?.[0];
  e.target.value = '';
  if (!file) return null;
  if (file.size > MAX_ENV_FILE_BYTES) {
    toast.error('File is too large. Maximum supported size is 1 MB.');
    return null;
  }
  try {
    const parsed = parseDotEnv(await file.text());
    if (parsed.entries.length === 0) {
      toast.error('No valid environment variables found in file.');
      return null;
    }
    return parsed;
  } catch {
    toast.error('Failed to read file.');
    return null;
  }
}

export function validateDraftEnvRows(
  rows: DraftEnvRow[],
  label = 'environment',
): Record<string, string> | null {
  const out: Record<string, string> = {};
  for (const row of rows) {
    const trimmedKey = row.key.trim();
    if (!trimmedKey && !row.value) continue;
    if (!trimmedKey) {
      toast.error(`Every ${label} variable must have a key.`);
      return null;
    }
    if (!POSIX_ENV_KEY_RE.test(trimmedKey)) {
      toast.error(
        `Invalid ${label === 'environment' ? '' : `${label} `}key "${trimmedKey}". Keys must match POSIX format: [A-Za-z_][A-Za-z0-9_]*.`,
      );
      return null;
    }
    out[trimmedKey] = row.value;
  }
  return out;
}

export function EnvDraftRows({
  rows,
  onChange,
  onPasteKey,
  keyPlaceholder = 'KEY',
  keyAriaLabel = 'Variable key',
  valueAriaLabel = 'Variable value',
  removeAriaLabel = 'Remove variable',
  rowClassName = 'flex flex-col gap-2 sm:flex-row sm:items-start',
  keyWidthClass = 'sm:w-48',
}: {
  rows: DraftEnvRow[];
  onChange: (updater: (prev: DraftEnvRow[]) => DraftEnvRow[]) => void;
  onPasteKey: (rowId: string, e: ClipboardEvent<HTMLInputElement>) => void;
  keyPlaceholder?: string;
  keyAriaLabel?: string;
  valueAriaLabel?: string;
  removeAriaLabel?: string;
  rowClassName?: string;
  keyWidthClass?: string;
}) {
  const patchRow = (id: string, patch: Partial<DraftEnvRow>) =>
    onChange((prev) => prev.map((r) => (r.id === id ? { ...r, ...patch } : r)));

  return (
    <>
      {rows.map((row) => {
        const keyTrimmed = row.key.trim();
        const keyInvalid = keyTrimmed.length > 0 && !POSIX_ENV_KEY_RE.test(keyTrimmed);
        return (
          <div key={row.id} className={rowClassName}>
            <div className={`shrink-0 space-y-1 ${keyWidthClass}`}>
              <Input
                type="text"
                value={row.key}
                onChange={(e) => patchRow(row.id, { key: e.target.value.toUpperCase() })}
                onPaste={(e) => onPasteKey(row.id, e)}
                placeholder={keyPlaceholder}
                aria-label={keyAriaLabel}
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
                onChange={(e) => patchRow(row.id, { value: e.target.value })}
                placeholder="Value"
                aria-label={valueAriaLabel}
                className="px-2.5 py-1.5 pr-14 font-mono text-xs"
              />
              <button
                type="button"
                onClick={() => patchRow(row.id, { showValue: !row.showValue })}
                aria-label={row.showValue ? 'Hide value' : 'Show value'}
                className="absolute right-2 top-1/2 -translate-y-1/2 text-xs font-medium text-muted hover:text-foreground"
              >
                {row.showValue ? 'Hide' : 'Show'}
              </button>
            </div>

            <Button
              variant="secondary"
              size="sm"
              aria-label={removeAriaLabel}
              className="shrink-0 self-start"
              onClick={() => onChange((prev) => prev.filter((r) => r.id !== row.id))}
            >
              Remove
            </Button>
          </div>
        );
      })}
    </>
  );
}
