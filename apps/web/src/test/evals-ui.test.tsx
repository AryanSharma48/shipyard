import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { useAuthStore } from '@/lib/store/auth.store';
import { EvalsPage } from '@/pages/evals-page';
import { NewProjectPage } from '@/pages/new-project-page';
import { ProjectDeploymentsPage } from '@/pages/project-deployments-page';
import { api, type Deployment, type RepoInspection } from '@/services/api';

vi.mock('@tanstack/react-router', () => ({
  Link: ({
    to,
    params,
    search,
    children,
    className,
    onClick,
  }: {
    to: string;
    params?: Record<string, string>;
    search?: Record<string, unknown>;
    children: ReactNode;
    className?: string;
    onClick?: () => void;
  }) => {
    const href = params
      ? Object.entries(params).reduce((acc, [k, v]) => acc.replace(`$${k}`, v), to)
      : to;
    const query = search ? `?${new URLSearchParams(search as Record<string, string>).toString()}` : '';
    return (
      <a href={`${href}${query}`} className={className} onClick={onClick}>
        {children}
      </a>
    );
  },
  useParams: () => ({ projectId: 'proj-evals' }),
  useNavigate: () => vi.fn(),
}));

function withQueryClient(node: ReactNode) {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(<QueryClientProvider client={queryClient}>{node}</QueryClientProvider>);
}

const INSPECTION_WITH_EVAL: RepoInspection = {
  repo_url: 'https://github.com/acme/eval-service',
  branch: 'main',
  root_has_dockerfile: true,
  root_lockfiles: [],
  root_deployable: true,
  needs_root_dir_selection: false,
  suggested_root_dir: null,
  directories: [],
  has_eval_config: true,
  eval_config_path: 'shipyard.eval.json',
};

const INSPECTION_WITHOUT_EVAL: RepoInspection = {
  ...INSPECTION_WITH_EVAL,
  has_eval_config: false,
  eval_config_path: null,
};

const PASSED_DEPLOYMENT: Deployment = {
  id: 'dep-passed',
  project_id: 'proj-evals',
  build_id: null,
  environment: 'production',
  target_type: 'aws_ecs_fargate',
  commit_sha: '1111111abcdef',
  status: 'healthy',
  target_url: 'https://eval-service.shipyardcloud.site/',
  created_at: '2026-01-02T00:00:00Z',
  started_at: '2026-01-02T00:00:01Z',
  finished_at: '2026-01-02T00:01:00Z',
  failure_reason: null,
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
};

const FAILED_DEPLOYMENT: Deployment = {
  id: 'dep-failed',
  project_id: 'proj-evals',
  build_id: null,
  environment: 'production',
  target_type: 'aws_ecs_fargate',
  commit_sha: '2222222abcdef',
  status: 'rolled_back',
  target_url: 'https://eval-service.shipyardcloud.site/',
  created_at: '2026-01-01T00:00:00Z',
  started_at: '2026-01-01T00:00:01Z',
  finished_at: '2026-01-01T00:01:00Z',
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
      {
        name: 'Health returns ok JSON',
        passed: true,
        status_code: 200,
        latency_ms: 10,
        reasons: [],
      },
      {
        name: 'Search responds',
        passed: false,
        status_code: 500,
        latency_ms: 80,
        reasons: ['expected status 200, got 500'],
      },
    ],
  },
};

describe('EvalsPage', () => {
  afterEach(() => {
    useAuthStore.getState().clearCredentials();
  });

  it('renders RAG & LLM-as-a-judge docs, interactive pipeline toggle, syntax-highlighted template, field reference, and deploy CTAs', async () => {
    const user = userEvent.setup();
    render(<EvalsPage />);

    expect(
      screen.getByRole('heading', { name: 'Eval-gated rollouts', level: 1 }),
    ).toBeInTheDocument();
    expect(screen.getByRole('heading', { name: 'How a release moves' })).toBeInTheDocument();
    expect(screen.getByRole('heading', { name: 'Two layers of grading' })).toBeInTheDocument();
    expect(screen.getByText('Run evals')).toBeInTheDocument();
    expect(screen.getByText('Cloudflare KV flips traffic to the candidate.')).toBeInTheDocument();
    expect(screen.getByText('Not triggered.')).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'Evals fail' }));
    expect(screen.getByText('Skipped.')).toBeInTheDocument();
    expect(
      screen.getByText('Traffic stays on the previous healthy release.'),
    ).toBeInTheDocument();

    expect(screen.getByText('"min_pass_rate"')).toBeInTheDocument();
    expect(screen.getByText('0.8')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Copy JSON' })).toBeInTheDocument();

    const fieldTable = screen.getByRole('table');
    expect(within(fieldTable).getByText('judge.api_key_env')).toBeInTheDocument();
    expect(within(fieldTable).getByText('cases[].expect_criteria')).toBeInTheDocument();
    expect(within(fieldTable).getByText('cases[].context')).toBeInTheDocument();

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
    vi.spyOn(api, 'getGithubInstallation').mockResolvedValue({
      configured: true,
      installed: false,
      installation_id: null,
      repositories: [],
    });
  });

  it('highlights and pre-checks the eval section and confirms a detected shipyard.eval.json', async () => {
    const inspectSpy = vi.spyOn(api, 'inspectRepo').mockResolvedValue(INSPECTION_WITH_EVAL);
    withQueryClient(<NewProjectPage />);

    const section = document.getElementById('eval-gate');
    expect(section).not.toBeNull();
    expect(section).toHaveAttribute('data-eval-highlighted', 'true');
    expect(screen.getByRole('heading', { name: '5. Eval-gated rollouts' })).toBeInTheDocument();
    expect(screen.getByText('Highlighted')).toBeInTheDocument();

    const checkbox = screen.getByRole('checkbox', {
      name: /Verify releases with shipyard\.eval\.json before flipping traffic/i,
    });
    expect(checkbox).toBeChecked();

    const repoInput = screen.getByLabelText('GitHub Repository URL');
    fireEvent.change(repoInput, {
      target: { value: 'https://github.com/acme/eval-service' },
    });

    await waitFor(() => expect(inspectSpy).toHaveBeenCalled(), { timeout: 2000 });
    expect(
      await screen.findByText(
        /Found shipyard\.eval\.json — Shipyard will run your eval suite before every traffic flip/i,
      ),
    ).toBeInTheDocument();
    expect(screen.getByText('Eval gate').parentElement).toHaveTextContent('Detected');
  });

  it('shows the copyable snippet and docs link when shipyard.eval.json is missing', async () => {
    vi.spyOn(api, 'inspectRepo').mockResolvedValue(INSPECTION_WITHOUT_EVAL);
    withQueryClient(<NewProjectPage />);

    expect(
      screen.getByRole('checkbox', {
        name: /Verify releases with shipyard\.eval\.json before flipping traffic/i,
      }),
    ).toBeChecked();

    fireEvent.change(screen.getByLabelText('GitHub Repository URL'), {
      target: { value: 'https://github.com/acme/eval-service' },
    });

    expect(
      await screen.findByText(
        (_content, element) =>
          element?.tagName === 'P' &&
          element.textContent?.includes(
            'Add shipyard.eval.json to your repository to enable the gate',
          ) === true,
      ),
    ).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Copy JSON' })).toBeInTheDocument();
    const docsLink = screen.getByRole('link', { name: 'How to configure evals' });
    expect(docsLink).toHaveAttribute('href', '/evals');
    expect(screen.getByText('Eval gate').parentElement).toHaveTextContent('Waiting for file');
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

    withQueryClient(<ProjectDeploymentsPage />);

    expect(await screen.findByText('Eval 100%')).toBeInTheDocument();
    expect(screen.getByText('Eval 50%')).toBeInTheDocument();

    expect(screen.getByText('Latest eval status').parentElement).toHaveTextContent('Passed');
    expect(screen.getByText('Latest pass rate').parentElement).toHaveTextContent('100%');
    expect(screen.getByText('Latest pass rate').parentElement).toHaveTextContent('2/2');
    expect(screen.getByText('Average pass rate').parentElement).toHaveTextContent('75%');
    expect(screen.getByText('Average pass rate').parentElement).toHaveTextContent('2 releases');
    expect(screen.getByText('Rollouts blocked').parentElement).toHaveTextContent('1');

    expect(screen.getByRole('heading', { name: 'Eval gate telemetry' })).toBeInTheDocument();
    expect(screen.getByText(/avg score 0\.91/)).toBeInTheDocument();
    expect(screen.getByText(/gpt-4o-mini/)).toBeInTheDocument();
    expect(screen.getByText('0.92')).toBeInTheDocument();
    expect(
      screen.getByText('Grounded in policy context and politely offers store credit.'),
    ).toBeInTheDocument();
    expect(screen.getByText('Health returns ok JSON')).toBeInTheDocument();
    expect(screen.getByText('Search responds')).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: /Eval 50%/ }));
    expect(screen.getByText('500')).toBeInTheDocument();
    expect(screen.getByText('expected status 200, got 500')).toBeInTheDocument();
    expect(screen.getByText(/50\.0% pass rate/)).toBeInTheDocument();
    expect(screen.getByText(/min 80%/)).toBeInTheDocument();
  });

  it('renders the opt-in bar with a docs link when no deployment ran evals', async () => {
    vi.spyOn(api, 'listProjectDeployments').mockResolvedValue([
      {
        ...PASSED_DEPLOYMENT,
        eval_status: null,
        eval_pass_rate: null,
        eval_summary: null,
      },
    ]);

    withQueryClient(<ProjectDeploymentsPage />);

    expect(await screen.findByText('Eval-gated rollouts are opt-in')).toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'Eval docs' })).toHaveAttribute('href', '/evals');
    expect(screen.queryByRole('heading', { name: 'Eval gate telemetry' })).not.toBeInTheDocument();
  });
});
