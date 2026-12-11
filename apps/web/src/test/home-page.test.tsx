import { type ReactNode } from 'react';
import { act, fireEvent, render, screen } from '@testing-library/react';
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
  vi.useRealTimers();
  useAuthStore.getState().clearCredentials();
});

describe('HomePage (Sky Tear Shipyard revamp)', () => {
  it('renders Shipyard brand, hero hint, WebGL canvases, intro, marquee, night band, and footer', () => {
    const { container } = render(<HomePage />);

    expect(screen.getByText('Shipyard')).toBeInTheDocument();
    expect(screen.getByText('Move to tear the sky')).toBeInTheDocument();

    const canvases = container.querySelectorAll('canvas.st-canvas');
    expect(canvases).toHaveLength(2);

    const signInLink = screen.getByRole('link', { name: 'Sign In' });
    expect(signInLink).toHaveAttribute('href', '/login');
    const deployLinks = screen.getAllByRole('link', { name: 'Deploy Now' });
    expect(deployLinks).toHaveLength(2);
    for (const link of deployLinks) {
      expect(link).toHaveAttribute('href', '/login');
    }

    expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent(
      'Deploy From GitHubto AWS in Seconds',
    );
    expect(container.querySelectorAll('.st-avatar')).toHaveLength(0);
    expect(screen.getByText('Powered by Rust, AWS and the love of building')).toBeInTheDocument();

    for (const stackName of [
      'GitHub',
      'Rust',
      'AWS',
      'docker',
      'PostgreSQL',
      'Terraform',
      'React',
    ]) {
      expect(screen.getAllByText(stackName).length).toBeGreaterThanOrEqual(1);
    }

    const logoCells = container.querySelectorAll('.st-logo-cell');
    expect(logoCells).toHaveLength(21);
    for (const cell of logoCells) {
      expect(cell.querySelector('svg')).not.toBeNull();
    }

    expect(screen.getByText('Push Code Into')).toBeInTheDocument();
    expect(screen.getByText('Production')).toBeInTheDocument();
    expect(screen.getByText('© 2026 Shipyard')).toBeInTheDocument();
  });

  it('links to /dashboard when authenticated', () => {
    useAuthStore.getState().setCredentials('test-jwt', {
      github_id: 42,
      username: 'aryan',
      avatar_url: null,
      email: null,
    });
    render(<HomePage />);

    expect(screen.getByRole('link', { name: 'Dashboard' })).toHaveAttribute('href', '/dashboard');
    const openDashboardLinks = screen.getAllByRole('link', { name: 'Open Dashboard' });
    expect(openDashboardLinks).toHaveLength(2);
    for (const link of openDashboardLinks) {
      expect(link).toHaveAttribute('href', '/dashboard');
    }
  });

  it('switches feature tabs via scroll track and tab clicks without error', () => {
    vi.useFakeTimers();
    const scrollToSpy = vi.fn();
    Object.defineProperty(window, 'scrollTo', { value: scrollToSpy, writable: true });

    const { container } = render(<HomePage />);

    expect(container.querySelector('.st-features-track')).not.toBeNull();
    expect(container.querySelector('.st-features-sticky')).not.toBeNull();
    expect(container.querySelector('.st-tab-progress')).toBeNull();
    expect(container.querySelector('.st-glass-card')).toBeNull();
    expect(container.querySelectorAll('.st-feature-copy')).toHaveLength(4);
    expect(container.querySelectorAll('.st-feature-items')).toHaveLength(4);

    const expectActiveHeading = (headingText: string, itemLabel: string) => {
      const copyPanels = Array.from(container.querySelectorAll('.st-feature-copy'));
      const activeCopy = copyPanels.filter((el) => el.getAttribute('aria-hidden') === 'false');
      expect(activeCopy).toHaveLength(1);
      expect(activeCopy[0]).toHaveClass('is-active');
      expect(activeCopy[0]).toHaveTextContent(headingText);

      const itemPanels = Array.from(container.querySelectorAll('.st-feature-items'));
      const activeItems = itemPanels.filter((el) => el.getAttribute('aria-hidden') === 'false');
      expect(activeItems).toHaveLength(1);
      expect(activeItems[0]).toHaveClass('is-active');
      expect(activeItems[0]).toHaveTextContent(itemLabel);
    };

    expectActiveHeading('Zero-config container builds', 'CodeBuild');

    fireEvent.click(screen.getByRole('tab', { name: 'Rollouts' }));
    act(() => {
      vi.advanceTimersByTime(250);
    });
    expectActiveHeading('Health-gated automatic rollbacks', 'Health Gates');

    fireEvent.click(screen.getByRole('tab', { name: 'Proxy' }));
    act(() => {
      vi.advanceTimersByTime(250);
    });
    expectActiveHeading('Idle scale-to-zero and instant wake', 'Wake Proxy');

    fireEvent.click(screen.getByRole('tab', { name: 'Secrets' }));
    act(() => {
      vi.advanceTimersByTime(250);
    });
    expectActiveHeading('Scoped runtime secrets and logs', 'Env Isolation');
  });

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
