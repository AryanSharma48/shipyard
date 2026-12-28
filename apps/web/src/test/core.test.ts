import { beforeEach, describe, expect, it } from 'vitest';
import { queryKeys } from '@/lib/queryKeys';
import { hasValidSession, isTokenValid, useAuthStore } from '@/lib/store/auth.store';
import {
  formatRelativeTime,
  parseRepoInput,
  safeHttpUrl,
  safeRedirectPath,
  shortSha,
} from '@/lib/utils';
import { formatDuration } from '@/pages/project-builds-page';
import { api, formatAppUrl } from '@/services/api';

describe('auth store', () => {
  beforeEach(() => {
    useAuthStore.getState().clearCredentials();
  });

  it('sets credentials and clears state cleanly on logout', () => {
    useAuthStore.getState().setCredentials('jwt-token-123', {
      github_id: 42,
      username: 'aryan',
      avatar_url: null,
      email: 'aryan@example.com',
    });

    expect(useAuthStore.getState().isAuthenticated).toBe(true);
    expect(useAuthStore.getState().accessToken).toBe('jwt-token-123');
    expect(useAuthStore.getState().user?.username).toBe('aryan');

    useAuthStore.getState().clearCredentials();
    expect(useAuthStore.getState().isAuthenticated).toBe(false);
    expect(useAuthStore.getState().accessToken).toBeNull();
    expect(useAuthStore.getState().user).toBeNull();
  });

  it('validates JWT expiration and clears expired or malformed sessions', () => {
    const makeJwt = (payload: Record<string, unknown>) => {
      const header = btoa(JSON.stringify({ alg: 'HS256', typ: 'JWT' }));
      const body = btoa(JSON.stringify(payload));
      return `${header}.${body}.sig`;
    };
    const user = { github_id: 42, username: 'aryan', avatar_url: null, email: null };

    expect(hasValidSession()).toBe(false);

    const futureJwt = makeJwt({ exp: Math.floor(Date.now() / 1000) + 3600 });
    expect(isTokenValid(futureJwt)).toBe(true);
    useAuthStore.getState().setCredentials(futureJwt, user);
    expect(hasValidSession()).toBe(true);

    const expiredJwt = makeJwt({ exp: Math.floor(Date.now() / 1000) - 60 });
    expect(isTokenValid(expiredJwt)).toBe(false);
    useAuthStore.getState().setCredentials(expiredJwt, user);
    expect(hasValidSession()).toBe(false);
    expect(useAuthStore.getState().isAuthenticated).toBe(false);
    expect(useAuthStore.getState().accessToken).toBeNull();

    useAuthStore.getState().setCredentials('not-a-jwt', user);
    expect(hasValidSession()).toBe(false);
    expect(useAuthStore.getState().accessToken).toBeNull();
  });
});

describe('api.appUrl', () => {
  it('slugifies project names consistently with the backend proxy', () => {
    expect(api.appUrl('My Cool API')).toContain('my-cool-api');
  });

  it('formats subdomain URLs when an app domain is configured', () => {
    expect(formatAppUrl('My Cool API', 'shipyardcloud.site')).toBe(
      'https://my-cool-api.shipyardcloud.site/',
    );
  });

  it('prefers custom subdomain over project name when given a project object', () => {
    expect(
      formatAppUrl({ name: 'My Cool App', subdomain: 'custom-site' }, 'shipyardcloud.site'),
    ).toBe('https://custom-site.shipyardcloud.site/');
    expect(formatAppUrl({ name: 'My Cool App', subdomain: null }, 'shipyardcloud.site')).toBe(
      'https://my-cool-app.shipyardcloud.site/',
    );
  });

  it('encodes the fallback when a project name has no alphanumeric characters', () => {
    expect(formatAppUrl('///..', '')).toMatch(/\/apps\/%2F%2F%2F\.\.\/$/);
  });
});

describe('URL and repo validation helpers', () => {
  it('accepts only same-origin relative redirect paths', () => {
    expect(safeRedirectPath('/projects/123?tab=logs#top', 'https://app.example')).toBe(
      '/projects/123?tab=logs#top',
    );
    expect(safeRedirectPath('//evil.example', 'https://app.example')).toBeNull();
    expect(safeRedirectPath('/\\evil.example', 'https://app.example')).toBeNull();
    expect(safeRedirectPath('https://evil.example', 'https://app.example')).toBeNull();
    expect(safeRedirectPath('javascript:alert(1)', 'https://app.example')).toBeNull();
    expect(safeRedirectPath(null, 'https://app.example')).toBeNull();
  });

  it('allows only http and https URLs', () => {
    expect(safeHttpUrl('https://github.com/org/repo')).toBe('https://github.com/org/repo');
    expect(safeHttpUrl('http://localhost:3000')).toBe('http://localhost:3000/');
    expect(safeHttpUrl('javascript:alert(1)')).toBeUndefined();
    expect(safeHttpUrl('data:text/html,hi')).toBeUndefined();
    expect(safeHttpUrl('')).toBeUndefined();
  });

  it('parses only valid GitHub repository inputs', () => {
    expect(parseRepoInput('https://github.com/owner/repo.git')).toEqual({
      owner: 'owner',
      repo: 'repo',
    });
    expect(parseRepoInput('owner/repo')).toEqual({ owner: 'owner', repo: 'repo' });
    expect(parseRepoInput('https://evil.example/owner/repo')).toBeNull();
    expect(parseRepoInput('http://169.254.169.254/latest/meta-data')).toBeNull();
  });
});

describe('queryKeys and utils', () => {
  it('builds stable hierarchical query keys', () => {
    expect(queryKeys.projects.detail('p1')).toEqual(['shipyard', 'projects', 'p1']);
    expect(queryKeys.builds.logs('b1')).toEqual(['shipyard', 'builds', 'b1', 'logs']);
    expect(queryKeys.runtimeLogs.list('p1', 'staging')).toEqual([
      'shipyard',
      'runtime-logs',
      'p1',
      'staging',
    ]);
    expect(queryKeys.envVars.list('p1', 'production')).toEqual([
      'shipyard',
      'env',
      'p1',
      'production',
    ]);
  });

  it('formats shortSha and relative timestamps', () => {
    expect(shortSha('a94f21c8e3b04d1f')).toBe('a94f21c');
    const twoMinsAgo = new Date(Date.now() - 125_000).toISOString();
    expect(formatRelativeTime(twoMinsAgo)).toBe('2m ago');
  });

  it('formats live build durations in minutes and seconds past 1 minute', () => {
    const start = '2026-01-01T00:00:00.000Z';
    const startMs = new Date(start).getTime();
    expect(formatDuration(start, startMs - 3_000)).toBe('0s');
    expect(formatDuration(start, startMs + 58_000)).toBe('58s');
    expect(formatDuration(start, startMs + 60_000)).toBe('1m 0s');
    expect(formatDuration(start, startMs + 125_000)).toBe('2m 5s');
    expect(formatDuration(start, startMs + 3_912_000)).toBe('65m 12s');
  });
});
