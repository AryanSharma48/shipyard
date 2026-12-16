import { clsx, type ClassValue } from 'clsx';
import { twMerge } from 'tailwind-merge';

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs));
}

export function formatRelativeTime(iso: string): string {
  const diffMs = Date.now() - new Date(iso).getTime();
  const secs = Math.max(0, Math.floor(diffMs / 1000));
  if (secs < 60) return `${secs}s ago`;
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins}m ago`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return `${hrs}h ago`;
  const days = Math.floor(hrs / 24);
  return `${days}d ago`;
}

export function shortSha(sha: string): string {
  return sha.slice(0, 7);
}

export interface ParsedRepo {
  owner: string;
  repo: string;
}

/**
 * Parses the same repository shapes the backend accepts in `parse_github_owner_repo`:
 * `https://github.com/owner/repo`, `git@github.com:owner/repo`, or bare `owner/repo`.
 */
export function parseRepoInput(raw: string): ParsedRepo | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;

  let candidate = trimmed.replace(/\/+$/, '').replace(/\.git$/i, '');
  const prefixes = ['https://github.com/', 'http://github.com/', 'git@github.com:'];
  const matched = prefixes.find((prefix) => candidate.toLowerCase().startsWith(prefix));

  if (matched) {
    candidate = candidate.slice(matched.length);
  } else if (candidate.includes('://') || candidate.includes(':')) {
    return null;
  }

  const segments = candidate.split('/').filter(Boolean);
  if (segments.length !== 2) return null;

  const [owner, repo] = segments;
  const isValidSegment = (value: string) =>
    value !== '.' && value !== '..' && /^[A-Za-z0-9._-]+$/.test(value);

  if (!isValidSegment(owner) || !isValidSegment(repo)) return null;

  return { owner, repo };
}

/** Returns a safe same-origin path (+ search/hash), rejecting protocol-relative or backslash URLs. */
export function safeRedirectPath(raw: string | null | undefined, origin?: string): string | null {
  const trimmed = raw?.trim();
  if (!trimmed || !trimmed.startsWith('/') || trimmed.startsWith('//') || trimmed.includes('\\')) {
    return null;
  }
  const baseOrigin = origin ?? (typeof window !== 'undefined' ? window.location.origin : 'https://localhost');
  try {
    const parsed = new URL(trimmed, baseOrigin);
    if (parsed.origin !== baseOrigin) return null;
    return `${parsed.pathname}${parsed.search}${parsed.hash}`;
  } catch {
    return null;
  }
}

/** Allows only http: and https: URLs before binding external values to href/src. */
export function safeHttpUrl(raw: string | null | undefined): string | undefined {
  const trimmed = raw?.trim();
  if (!trimmed) return undefined;
  try {
    const parsed = new URL(trimmed);
    return parsed.protocol === 'https:' || parsed.protocol === 'http:' ? parsed.href : undefined;
  } catch {
    return undefined;
  }
}
