import { create } from 'zustand';
import { persist } from 'zustand/middleware';

export interface GithubUser {
  github_id: number;
  username: string;
  avatar_url: string | null;
  email: string | null;
}

const DEMO_USER: GithubUser = {
  github_id: 1,
  username: 'shipyard-demo',
  avatar_url: null,
  email: 'demo@shipyard.cloud',
};

interface AuthState {
  accessToken: string | null;
  user: GithubUser | null;
  isAuthenticated: boolean;
  isDemoMode: boolean;
  setToken: (token: string) => void;
  setCredentials: (token: string, user: GithubUser) => void;
  setUser: (user: GithubUser) => void;
  enterDemoMode: () => void;
  clearCredentials: () => void;
}

export const useAuthStore = create<AuthState>()(
  persist(
    (set) => ({
      accessToken: null,
      user: null,
      isAuthenticated: false,
      isDemoMode: false,
      setToken: (token) => set({ accessToken: token, isAuthenticated: true, isDemoMode: false }),
      setCredentials: (token, user) =>
        set({ accessToken: token, user, isAuthenticated: true, isDemoMode: false }),
      setUser: (user) => set({ user, isAuthenticated: true }),
      enterDemoMode: () =>
        set({
          accessToken: null,
          user: DEMO_USER,
          isAuthenticated: true,
          isDemoMode: true,
        }),
      clearCredentials: () =>
        set({
          accessToken: null,
          user: null,
          isAuthenticated: false,
          isDemoMode: false,
        }),
    }),
    {
      name: 'shipyard-auth',
      partialize: (state) => ({
        accessToken: state.accessToken,
        user: state.user,
        isAuthenticated: state.isAuthenticated,
        isDemoMode: state.isDemoMode,
      }),
    },
  ),
);
