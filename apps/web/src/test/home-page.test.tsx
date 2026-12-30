import { type ReactNode } from 'react';
import { render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { useAuthStore } from '@/lib/store/auth.store';
import { HomePage } from '@/pages/home-page';

vi.mock('@tanstack/react-router', () => ({
  Link: ({ to, className, children }: { to: string; className?: string; children: ReactNode }) => (
    <a href={to} className={className}>
      {children}
    </a>
  ),
}));

afterEach(() => {
  useAuthStore.getState().clearCredentials();
});

describe('HomePage (Render-style landing)', () => {
  it('shows the hero and routes CTAs to /login when signed out', () => {
    render(<HomePage />);

    expect(screen.getByRole('heading', { level: 1 }).textContent).toContain(
      'Your fastest path to production',
    );
    const cta = screen.getByRole('link', { name: /Start for free/ });
    expect(cta.getAttribute('href')).toBe('/login');
  });

  it('routes CTAs to /dashboard when signed in', () => {
    useAuthStore.getState().setCredentials('test-jwt', {
      github_id: 42,
      username: 'aryan',
      avatar_url: null,
      email: null,
    });
    render(<HomePage />);

    expect(screen.getByRole('link', { name: /Open Dashboard/ }).getAttribute('href')).toBe('/dashboard');
  });
});
