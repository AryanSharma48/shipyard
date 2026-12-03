import { beforeEach, describe, expect, it } from 'vitest';
import { queryKeys } from '@/lib/queryKeys';
import { useAuthStore } from '@/lib/store/auth.store';
import { formatRelativeTime, shortSha } from '@/lib/utils';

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
    expect(useAuthStore.getState().isDemoMode).toBe(false);
    expect(useAuthStore.getState().accessToken).toBe('jwt-token-123');
    expect(useAuthStore.getState().user?.username).toBe('aryan');

    useAuthStore.getState().clearCredentials();
    expect(useAuthStore.getState().isAuthenticated).toBe(false);
    expect(useAuthStore.getState().accessToken).toBeNull();
    expect(useAuthStore.getState().user).toBeNull();
  });

  it('activates demo mode with demo operator identity', () => {
    useAuthStore.getState().enterDemoMode();
    expect(useAuthStore.getState().isAuthenticated).toBe(true);
    expect(useAuthStore.getState().isDemoMode).toBe(true);
    expect(useAuthStore.getState().user?.username).toBe('shipyard-demo');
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
});
