import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { EvalsPage } from '@/pages/evals-page';
import { NewProjectPage } from '@/pages/new-project-page';
import { ProjectDeploymentsPage } from '@/pages/project-deployments-page';
import { api } from '@/services/api';
import {
  makeDeployment,
  makeInspection,
  mockGithubInstallation,
  renderWithQueryClient,
} from './helpers';

vi.mock('@tanstack/react-router', async () => ({
  Link: (await import('./helpers')).MockLink,
  useParams: () => ({ projectId: 'proj-evals' }),
  useNavigate: () => vi.fn(),
}));

const INSPECTION_WITH_EVAL = makeInspection({
  repo_url: 'https://github.com/acme/eval-service',
  root_has_dockerfile: true,
  root_deployable: true,
  needs_root_dir_selection: false,
  has_eval_config: true,
  eval_config_path: 'shipyard.eval.json',
});

const PASSED_DEPLOYMENT = makeDeployment({
  id: 'dep-passed',
  project_id: 'proj-evals',
  build_id: null,
  target_type: 'aws_ecs_fargate',
  commit_sha: '1111111abcdef',
  target_url: 'https://eval-service.shipyardcloud.site/',
  eval_status: 'passed',
  eval_pass_rate: 1,
  eval_summary: {
    total: 2,
    passed: 2,
    failed: 0,
    pass_rate: 1,
    min_pass_rate: 0.8,
    avg_score: 0.91,
    judge_model: 'gpt-4o-mini',
    cases: [
      {
        name: 'Health returns ok JSON',
        passed: true,
        status_code: 200,
        latency_ms: 12,
        reasons: [],
        score: 0.92,
        judge_reason: 'Grounded in policy context and politely offers store credit.',
      },
      {
        name: 'Search responds',
        passed: true,
        status_code: 200,
        latency_ms: 44,
        reasons: [],
        score: 0.9,
        judge_reason: 'Concise and accurate.',
      },
    ],
  },
});

const FAILED_DEPLOYMENT = makeDeployment({
  id: 'dep-failed',
  project_id: 'proj-evals',
  build_id: null,
  target_type: 'aws_ecs_fargate',
  commit_sha: '2222222abcdef',
  status: 'rolled_back',
  target_url: 'https://eval-service.shipyardcloud.site/',
  failure_reason: 'Eval gate failed: 1/2 cases passed (50.0% < 80.0%)',
  eval_status: 'failed',
  eval_pass_rate: 0.5,
  eval_summary: {
    total: 2,
    passed: 1,
    failed: 1,
    pass_rate: 0.5,
    min_pass_rate: 0.8,
    cases: [
      { name: 'Health returns ok JSON', passed: true, status_code: 200, latency_ms: 10, reasons: [] },
      {
        name: 'Search responds',
        passed: false,
        status_code: 500,
        latency_ms: 80,
        reasons: ['expected status 200, got 500'],
      },
    ],
  },
});

describe('EvalsPage', () => {
  it('toggles pass/fail pipeline simulation and links deploy CTAs to /projects/new?evals=true', async () => {
    const user = userEvent.setup();
    render(<EvalsPage />);

    expect(screen.getByText('Cloudflare KV flips traffic to the candidate.')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Evals fail' }));
    expect(
      screen.getByText('Traffic stays on the previous healthy release.'),
    ).toBeInTheDocument();

    const ctas = screen.getAllByRole('link', { name: 'Deploy with evals' });
    expect(ctas).toHaveLength(2);
    for (const cta of ctas) {
      expect(cta).toHaveAttribute('href', '/projects/new?evals=true');
    }
  });
});

describe('NewProjectPage eval-gated rollouts check', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    Element.prototype.scrollIntoView = vi.fn();
    window.history.replaceState({}, '', '/projects/new?evals=1');
    mockGithubInstallation({ configured: true });
  });

  it('pre-checks the eval section and confirms a detected shipyard.eval.json', async () => {
    const inspectSpy = vi.spyOn(api, 'inspectRepo').mockResolvedValue(INSPECTION_WITH_EVAL);
    renderWithQueryClient(<NewProjectPage />);

    const checkbox = screen.getByRole('checkbox', {
      name: /Verify releases with shipyard\.eval\.json before flipping traffic/i,
    });
    expect(checkbox).toBeChecked();

    fireEvent.change(screen.getByLabelText('GitHub Repository URL'), {
      target: { value: 'https://github.com/acme/eval-service' },
    });

    await waitFor(() => expect(inspectSpy).toHaveBeenCalled(), { timeout: 2000 });
    expect(
      await screen.findByText(
        /Found shipyard\.eval\.json — Shipyard will run your eval suite before every traffic flip/i,
      ),
    ).toBeInTheDocument();
    expect(screen.getByText('Detected')).toBeInTheDocument();
  });

  it('shows the copyable snippet and docs link when shipyard.eval.json is missing', async () => {
    vi.spyOn(api, 'inspectRepo').mockResolvedValue({
      ...INSPECTION_WITH_EVAL,
      has_eval_config: false,
      eval_config_path: null,
    });
    renderWithQueryClient(<NewProjectPage />);

    fireEvent.change(screen.getByLabelText('GitHub Repository URL'), {
      target: { value: 'https://github.com/acme/eval-service' },
    });

    expect(await screen.findByRole('button', { name: 'Copy JSON' })).toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'How to configure evals' })).toHaveAttribute(
      'href',
      '/evals',
    );
    expect(screen.getByText('Waiting for file')).toBeInTheDocument();
  });
});

describe('ProjectDeploymentsPage evals telemetry', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it('renders eval summary metrics, release pills, and per-case results', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'listProjectDeployments').mockResolvedValue([
      PASSED_DEPLOYMENT,
      FAILED_DEPLOYMENT,
    ]);

    renderWithQueryClient(<ProjectDeploymentsPage />);

    expect(await screen.findByText('Eval 100%')).toBeInTheDocument();
    expect(screen.getByText('Eval 50%')).toBeInTheDocument();
    expect(screen.getByText('75%')).toBeInTheDocument();
    expect(screen.getByText(/2\/2 cases/)).toBeInTheDocument();
    expect(screen.getByText(/avg score 0\.91/)).toBeInTheDocument();
    expect(screen.getByText(/gpt-4o-mini/)).toBeInTheDocument();
    expect(
      screen.getByText('Grounded in policy context and politely offers store credit.'),
    ).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: /Eval 50%/ }));
    expect(screen.getByText('expected status 200, got 500')).toBeInTheDocument();
    expect(screen.getByText(/50\.0% pass rate/)).toBeInTheDocument();
    expect(screen.getByText(/min 80%/)).toBeInTheDocument();
  });

  it('renders the opt-in bar with a docs link when no deployment ran evals', async () => {
    vi.spyOn(api, 'listProjectDeployments').mockResolvedValue([
      { ...PASSED_DEPLOYMENT, eval_status: null, eval_pass_rate: null, eval_summary: null },
    ]);

    renderWithQueryClient(<ProjectDeploymentsPage />);

    expect(await screen.findByText('Eval-gated rollouts are opt-in')).toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'Eval docs' })).toHaveAttribute('href', '/evals');
    expect(screen.queryByRole('heading', { name: 'Eval gate telemetry' })).not.toBeInTheDocument();
  });
});
