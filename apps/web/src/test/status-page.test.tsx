import { type ReactNode } from 'react';
import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { StatusPage } from '@/components/common/status-page';

vi.mock('@tanstack/react-router', () => ({
  Link: ({
    to,
    className,
    children,
  }: {
    to: string;
    className?: string;
    children: ReactNode;
  }) => (
    <a href={to} className={className}>
      {children}
    </a>
  ),
}));

describe('StatusPage', () => {
  it('renders 403 forbidden page with ghost padlock image and explanation toggle', () => {
    render(<StatusPage code={403} />);

    expect(screen.getByText('4')).toBeInTheDocument();
    expect(screen.getByText('3')).toBeInTheDocument();
    expect(screen.getByRole('img', { name: 'Ghost guarding a padlock' })).toHaveAttribute(
      'src',
      '/images/status/ghost-403.png',
    );
    expect(screen.getByRole('heading', { level: 1, name: 'Whoa! No entry!' })).toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'Go home' })).toHaveAttribute('href', '/');

    fireEvent.click(screen.getByRole('button', { name: 'What means 403?' }));
    expect(screen.getByText(/HTTP 403 Forbidden/i)).toBeInTheDocument();
  });

  it('renders 500 server error page and triggers onRetry', () => {
    const onRetry = vi.fn();
    render(<StatusPage code={500} onRetry={onRetry} />);

    expect(screen.getByText('5')).toBeInTheDocument();
    expect(screen.getByText('0')).toBeInTheDocument();
    expect(
      screen.getByRole('img', { name: 'Ghost holding a sparking power cable' }),
    ).toHaveAttribute('src', '/images/status/ghost-500.png');
    expect(
      screen.getByRole('heading', { level: 1, name: 'Sparks in the hull!' }),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Try again' }));
    expect(onRetry).toHaveBeenCalledTimes(1);
  });

  it('renders 503 service unavailable page with explanation toggle', () => {
    render(<StatusPage code={503} />);

    expect(screen.getByText('5')).toBeInTheDocument();
    expect(screen.getByText('3')).toBeInTheDocument();
    expect(
      screen.getByRole('img', { name: 'Ghost in a hard hat holding a wrench' }),
    ).toHaveAttribute('src', '/images/status/ghost-503.png');
    expect(
      screen.getByRole('heading', { level: 1, name: 'Docked for repairs!' }),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'What means 503?' }));
    expect(screen.getByText(/HTTP 503 Service Unavailable/i)).toBeInTheDocument();
  });
});
