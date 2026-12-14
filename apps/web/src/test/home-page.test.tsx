import { type ReactNode } from 'react';
import { fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { useAuthStore } from '@/lib/store/auth.store';
import { HomePage } from '@/pages/home-page';

const navigateMock = vi.fn();

vi.mock('@tanstack/react-router', () => ({
  Link: ({
    to,
    search,
    className,
    onClick,
    children,
  }: {
    to: string;
    search?: Record<string, string>;
    className?: string;
    onClick?: () => void;
    children: ReactNode;
  }) => {
    const query = search ? `?${new URLSearchParams(search).toString()}` : '';
    return (
      <a href={`${to}${query}`} className={className} onClick={onClick}>
        {children}
      </a>
    );
  },
  useNavigate: () => navigateMock,
}));

afterEach(() => {
  navigateMock.mockReset();
  useAuthStore.getState().clearCredentials();
});

describe('HomePage (Sky Tear Shipyard revamp)', () => {
  it('carries GitHub repo URL into /login when unauthenticated and /projects/new when authenticated', () => {
    render(<HomePage />);

    const input = screen.getByLabelText('GitHub repository to deploy');
    const submit = screen.getByRole('button', { name: 'Deploy Now' });

    fireEvent.change(input, { target: { value: 'https://github.com/octocat/hello-world.git' } });
    fireEvent.click(submit);

    expect(navigateMock).toHaveBeenCalledWith({
      to: '/login',
      search: { repo_url: 'https://github.com/octocat/hello-world' },
    });

    navigateMock.mockReset();
    useAuthStore.getState().setCredentials('test-jwt', {
      github_id: 42,
      username: 'aryan',
      avatar_url: null,
      email: null,
    });

    fireEvent.change(input, { target: { value: 'octocat/monorepo' } });
    fireEvent.click(submit);

    expect(navigateMock).toHaveBeenCalledWith({
      to: '/projects/new',
      search: { repo_url: 'https://github.com/octocat/monorepo' },
    });
  });
});
