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
});
