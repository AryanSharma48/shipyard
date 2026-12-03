import { type ReactNode } from 'react';
import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { NotFoundPage } from '@/pages/not-found-page';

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

describe('NotFoundPage', () => {
  it('renders the ghost 404 illustration, shelter link, and 404 explanation toggle', () => {
    render(<NotFoundPage />);

    expect(screen.getAllByText('4')).toHaveLength(2);
    expect(screen.getByRole('img', { name: 'Ghost illustration' })).toBeInTheDocument();
    expect(screen.getByRole('heading', { level: 1, name: 'Boo! Page missing!' })).toBeInTheDocument();
    expect(
      screen.getByText("Whoops! This page must be a ghost - it's not here!"),
    ).toBeInTheDocument();

    const shelterLink = screen.getByRole('link', { name: 'Find shelter' });
    expect(shelterLink).toHaveAttribute('href', '/');

    const toggle = screen.getByRole('button', { name: 'What means 404?' });
    expect(screen.queryByText(/HTTP 404 Not Found/i)).toBeNull();
    fireEvent.click(toggle);
    expect(screen.getByText(/HTTP 404 Not Found/i)).toBeInTheDocument();
  });
});
