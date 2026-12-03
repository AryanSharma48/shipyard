import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { StatusBadge } from '@/components/common/status-badge';

describe('StatusBadge', () => {
  it.each([
    ['Healthy', 'Healthy'],
    ['Succeeded', 'Succeeded'],
    ['Building', 'Building'],
    ['Deploying', 'Deploying'],
    ['Failed', 'Failed'],
    ['RolledBack', 'Rolled Back'],
    ['Queued', 'Queued'],
  ])('renders %s status cleanly', (status, expectedLabel) => {
    render(<StatusBadge status={status} />);
    expect(screen.getByText(expectedLabel)).toBeInTheDocument();
  });
});
