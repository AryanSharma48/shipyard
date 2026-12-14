import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it } from 'vitest';
import { LogViewer, rawContentToLogLines } from '@/components/logs/log-viewer';

describe('LogViewer', () => {
  it('renders log lines, truncation banner, and filters by search query', async () => {
    const user = userEvent.setup();
    const lines = rawContentToLogLines(
      [
        '[shipyard] Starting container build',
        '[codebuild] Step 1/4: FROM node:22-alpine',
        '[error] Health check returned 503 Service Unavailable',
      ].join('\n'),
    );

    render(<LogViewer title="Build Logs" lines={lines} truncated={true} />);

    expect(
      screen.getByText(/exceeded the 128 KB PostgreSQL storage cap/i),
    ).toBeInTheDocument();
    expect(screen.getByText('[shipyard] Starting container build')).toBeInTheDocument();

    const filterInput = screen.getByLabelText('Filter logs');
    await user.type(filterInput, '503');

    expect(
      screen.getByText('[error] Health check returned 503 Service Unavailable'),
    ).toBeInTheDocument();
    expect(screen.queryByText('[shipyard] Starting container build')).not.toBeInTheDocument();
  });

  it('clamps viewport to 10 lines and shows top fade when more than 10 lines exist', () => {
    const twentyLines = rawContentToLogLines(
      Array.from({ length: 20 }, (_, i) => `Log line ${i + 1}`).join('\n'),
    );

    render(<LogViewer title="Build Logs" lines={twentyLines} />);

    const viewport = screen.getByTestId('log-viewport');
    expect(viewport).toHaveStyle({ height: '280px' });
    expect(screen.getByTestId('log-top-fade')).toBeInTheDocument();
  });

  it('animates only newly appended live rows and displays Live indicator', () => {
    const initial = rawContentToLogLines('Line 1\nLine 2');
    const { rerender } = render(<LogViewer title="Build Logs" lines={initial} isLive={true} />);

    expect(screen.getByText('Live')).toBeInTheDocument();
    const initialRows = screen.getAllByRole('row');
    expect(initialRows[0]).not.toHaveClass('animate-log-row-in');
    expect(initialRows[1]).not.toHaveClass('animate-log-row-in');

    const appended = rawContentToLogLines('Line 1\nLine 2\nLine 3');
    rerender(<LogViewer title="Build Logs" lines={appended} isLive={true} />);

    const updatedRows = screen.getAllByRole('row');
    expect(updatedRows[0]).not.toHaveClass('animate-log-row-in');
    expect(updatedRows[1]).not.toHaveClass('animate-log-row-in');
    expect(updatedRows[2]).toHaveClass('animate-log-row-in');
  });
});
