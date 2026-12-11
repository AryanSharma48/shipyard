import { create } from 'zustand';
import { persist } from 'zustand/middleware';

export interface GithubUser {
  github_id: number;
  username: string;
  avatar_url: string | null;
  email: string | null;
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
