import { render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { useAuthStore } from '@/lib/store/auth.store';
import { HomePage } from '@/pages/home-page';

vi.mock('@tanstack/react-router', async () => ({
  Link: (await import('./helpers')).MockLink,
}));

afterEach(() => {
  useAuthStore.getState().clearCredentials();
});

describe('HomePage CTA routing', () => {
  it('routes CTAs to /login when signed out', () => {
    render(<HomePage />);
    expect(screen.getByRole('link', { name: /Start for free/ })).toHaveAttribute('href', '/login');
  });

  it('routes CTAs to /dashboard when signed in', () => {
    useAuthStore.getState().setCredentials('test-jwt', {
      github_id: 42,
      username: 'aryan',
      avatar_url: null,
      email: null,
    });
    render(<HomePage />);
    expect(screen.getByRole('link', { name: /Open Dashboard/ })).toHaveAttribute(
      'href',
      '/dashboard',
    );
  });
});
