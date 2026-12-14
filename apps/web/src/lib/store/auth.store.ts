import { create } from 'zustand';
import { persist } from 'zustand/middleware';

export interface GithubUser {
  github_id: number;
  username: string;
  avatar_url: string | null;
  email: string | null;
  is_admin?: boolean;
}

export function isTokenValid(token: string | null): boolean {
  if (!token) return false;
  const parts = token.split('.');
  if (parts.length !== 3) return false;
  try {
    const base64 = parts[1].replace(/-/g, '+').replace(/_/g, '/');
    const padded = base64.padEnd(Math.ceil(base64.length / 4) * 4, '=');
    const payload = JSON.parse(atob(padded)) as { exp?: unknown };
    return typeof payload.exp === 'number' && payload.exp * 1000 > Date.now();
  } catch {
    return false;
  }
}

interface AuthState {
  accessToken: string | null;
  user: GithubUser | null;
  isAuthenticated: boolean;
  setToken: (token: string) => void;
  setCredentials: (token: string, user: GithubUser) => void;
  setUser: (user: GithubUser) => void;
  clearCredentials: () => void;
}

export const useAuthStore = create<AuthState>()(
  persist(
    (set) => ({
      accessToken: null,
      user: null,
      isAuthenticated: false,
      setToken: (token) => set({ accessToken: token, isAuthenticated: true }),
      setCredentials: (token, user) =>
        set({ accessToken: token, user, isAuthenticated: true }),
      setUser: (user) => set({ user, isAuthenticated: true }),
      clearCredentials: () =>
        set({
          accessToken: null,
          user: null,
          isAuthenticated: false,
        }),
    }),
    {
      name: 'shipyard-auth',
      version: 2,
      migrate: (persisted) => {
        const state = persisted as Partial<AuthState & { isDemoMode?: boolean }> | undefined;
        // Drop legacy Demo Mode or tokenless sessions on upgrade
        if (!state?.accessToken || state.isDemoMode) {
          return { accessToken: null, user: null, isAuthenticated: false };
        }
        return {
          accessToken: state.accessToken,
          user: state.user ?? null,
          isAuthenticated: Boolean(state.isAuthenticated),
        };
      },
      partialize: (state) => ({
        accessToken: state.accessToken,
        user: state.user,
        isAuthenticated: state.isAuthenticated,
      }),
    },
  ),
);

export function hasValidSession(): boolean {
  const { isAuthenticated, accessToken, clearCredentials } = useAuthStore.getState();
  if (isAuthenticated && isTokenValid(accessToken)) {
    return true;
  }
  if (isAuthenticated || accessToken) {
    clearCredentials();
  }
  return false;
}
