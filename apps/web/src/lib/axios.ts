import axios from 'axios';
import { useAuthStore } from './store/auth.store';

export const API_BASE_URL = (
  import.meta.env.VITE_API_BASE_URL ?? 'http://127.0.0.1:3000'
).replace(/\/$/, '');

export const apiClient = axios.create({
  baseURL: API_BASE_URL,
  headers: {
    'Content-Type': 'application/json',
  },
});

apiClient.interceptors.request.use((config) => {
  const token = useAuthStore.getState().accessToken;
  if (token) {
    config.headers.Authorization = `Bearer ${token}`;
  }
  return config;
});

apiClient.interceptors.response.use(
  (response) => response,
  (error) => {
    const status = error.response?.status as number | undefined;
    const path = window.location.pathname;
    const method = (error.config?.method ?? 'get').toLowerCase();

    if (status === 401) {
      useAuthStore.getState().clearCredentials();
      const isLogout = Boolean(error.config?.url?.includes('/auth/logout'));
      if (!isLogout && path !== '/login' && path !== '/' && path !== '/auth/callback' && path !== '/403') {
        window.location.assign('/');
      }
    } else if (status === 403 && method === 'get' && path !== '/403') {
      window.location.assign('/403');
    } else if (
      (status === 502 || status === 503 || (!error.response && error.code === 'ERR_NETWORK')) &&
      path !== '/503' &&
      path !== '/auth/callback'
    ) {
      window.location.assign('/503');
    } else if (status && status >= 500 && method === 'get' && path !== '/500') {
      window.location.assign('/500');
    }

    return Promise.reject(error);
  },
);
