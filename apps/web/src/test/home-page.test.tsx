import { type ReactNode } from 'react';
import { render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { HomePage } from '@/pages/home-page';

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

describe('HomePage typography hierarchy', () => {
  it('applies Plantin scarcely and uses Inter across cards and header', () => {
    const { container } = render(<HomePage />);

    const heroHeading = screen.getByRole('heading', { level: 1 });
    expect(heroHeading).toHaveClass('font-serif', 'font-light');
    const heroAccent = screen.getByText('in seconds.');
    expect(heroAccent).toHaveClass('font-light', 'italic');
    expect(heroAccent).not.toHaveClass('font-bold');

    const sectionHeading = screen.getByRole('heading', { level: 2 });
    expect(sectionHeading).toHaveClass('font-sans', 'font-bold');
    const sectionAccent = screen.getByText('solo operators.');
    expect(sectionAccent).toHaveClass('font-serif', 'font-light', 'italic');
    expect(sectionAccent).not.toHaveClass('font-bold');

    const cardHeadings = screen.getAllByRole('heading', { level: 3 });
    expect(cardHeadings.length).toBe(4);
    for (const heading of cardHeadings) {
      expect(heading).toHaveClass('font-sans', 'font-semibold');
      expect(heading).not.toHaveClass('font-serif');
    }

    for (const removedEyebrow of [
      'Zero-Config Container Synthesis',
      'Health-Gated Rollouts',
      'Wake-on-Request Proxy',
      'Scoped Runtime Secrets & ECR Protection',
    ]) {
      expect(screen.queryByText(removedEyebrow)).toBeNull();
    }

    const brandWordmark = screen.getByText('Shipyard');
    expect(brandWordmark).toHaveClass('font-sans', 'font-semibold');
    expect(brandWordmark).not.toHaveClass('font-serif');

    const editorialInline = container.querySelector('[style*="font-editorial-sans"]');
    expect(editorialInline).toBeNull();
  });
});
