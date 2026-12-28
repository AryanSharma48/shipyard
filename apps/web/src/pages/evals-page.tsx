import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import { toast } from 'sonner';
import { buttonVariants } from '@/components/ui/button';
import { JsonCodeBlock } from '@/components/ui/json-code-block';
import { PageHeader } from '@/components/ui/page-header';
import { Panel } from '@/components/ui/panel';
import { EVAL_CONFIG_FILENAME, MINIMAL_EVAL_CONFIG_TEMPLATE } from '@/lib/eval-template';
import { cn } from '@/lib/utils';

type EvalOutcome = 'pass' | 'fail';

const FIELD_REFERENCE = [
  {
    field: 'min_pass_rate',
    type: 'number',
    description: 'Minimum fraction of passing cases required to promote. Defaults to 1.0.',
  },
  {
    field: 'timeout_ms',
    type: 'number',
    description: 'Per-case request timeout. Defaults to 10000, capped at 30000.',
  },
  {
    field: 'judge.api_key_env',
    type: 'string',
    description: 'Project env var holding your judge API key. Defaults to OPENAI_API_KEY.',
  },
  {
    field: 'judge.base_url',
    type: 'string',
    description: 'OpenAI-compatible base URL. Defaults to https://api.openai.com/v1.',
  },
  {
    field: 'judge.model',
    type: 'string',
    description: 'Model used for grading. Defaults to gpt-4o-mini.',
  },
  {
    field: 'judge.min_score',
    type: 'number',
    description: 'Default minimum score (0.0 to 1.0) for a case to pass. Defaults to 0.7.',
  },
  {
    field: 'cases[].path / method / body',
    type: 'string / json',
    description:
      'Relative path on the candidate (e.g. POST /api/chat) and the payload to send.',
  },
  {
    field: 'cases[].response_path',
    type: 'string',
    description: 'Dot-path to the reply in a JSON response. Omit to grade raw text.',
  },
  {
    field: 'cases[].expect_criteria',
    type: 'string',
    description: 'Plain-English rubric, graded 0.0 to 1.0 by the judge.',
  },
  {
    field: 'cases[].context',
    type: 'string | string[]',
    description: 'Reference facts. When set, the judge checks groundedness and penalizes hallucinations.',
  },
  {
    field: 'cases[].min_score',
    type: 'number',
    description: 'Per-case override for judge.min_score.',
  },
  {
    field: 'cases[].expect_status',
    type: 'number',
    description: 'Expected HTTP status. Defaults to 200.',
  },
  {
    field: 'cases[].max_latency_ms',
    type: 'number',
    description: 'Latency ceiling. If fast HTTP checks fail, the judge call is skipped.',
  },
  {
    field: 'cases[].expect_contains / expect_not_contains',
    type: 'string | string[]',
    description: 'Required or forbidden text, checked before calling the judge.',
  },
  {
    field: 'cases[].expect_json_path',
    type: 'object',
    description: 'Exact JSON assertions keyed by dot-path (e.g. meta.ok). Runs before the judge.',
  },
] as const;

export function EvalsPage() {
  const [outcome, setOutcome] = useState<EvalOutcome>('pass');
  const deployLinkProps = { to: '/projects/new' as const, search: { evals: true } };

  const handleCopyTemplate = async () => {
    try {
      await navigator.clipboard.writeText(MINIMAL_EVAL_CONFIG_TEMPLATE);
      toast.success(`Copied ${EVAL_CONFIG_FILENAME} template.`);
    } catch {
      toast.error('Could not copy the template.');
    }
  };

  const isPass = outcome === 'pass';

  return (
    <div className="space-y-12">
      {/* Header */}
      <div className="space-y-2.5">
        <PageHeader
          title="Eval-gated rollouts"
          description={
            <>
              Add <code className="font-mono text-foreground">{EVAL_CONFIG_FILENAME}</code> to your
              AI backend. LLM-as-a-judge rubrics and RAG groundedness checks gate every deploy.
              Failing evals never get traffic.
            </>
          }
          actions={
            <>
              <a
                href="#eval-schema"
                className={buttonVariants({ variant: 'secondary', size: 'sm' })}
              >
                Field reference
              </a>
              <Link
                {...deployLinkProps}
                className={buttonVariants({ variant: 'primary', size: 'sm' })}
              >
                Deploy with evals
              </Link>
            </>
          }
        />
        <p className="text-xs text-muted">
          Repositories without the file keep the existing deploy flow.
        </p>
      </div>

      {/* Interactive pipeline diagram */}
      <section aria-labelledby="eval-pipeline-heading">
        <Panel className="overflow-hidden">
          <div className="flex flex-wrap items-center justify-between gap-3 border-b border-border px-5 py-3.5">
            <h2
              id="eval-pipeline-heading"
              className="text-sm font-semibold text-foreground"
            >
              How a release moves
            </h2>
            <div
              className="inline-flex rounded-control border border-border bg-canvas p-0.5"
              role="group"
              aria-label="Simulate eval outcome"
            >
              <button
                type="button"
                aria-pressed={isPass}
                onClick={() => setOutcome('pass')}
                className={cn(
                  'rounded-[4px] px-2.5 py-1 text-xs font-medium transition-colors duration-150',
                  isPass
                    ? 'bg-panel text-foreground shadow-card'
                    : 'text-muted hover:text-foreground',
                )}
              >
                Evals pass
              </button>
              <button
                type="button"
                aria-pressed={!isPass}
                onClick={() => setOutcome('fail')}
                className={cn(
                  'rounded-[4px] px-2.5 py-1 text-xs font-medium transition-colors duration-150',
                  !isPass
                    ? 'bg-panel text-foreground shadow-card'
                    : 'text-muted hover:text-foreground',
                )}
              >
                Evals fail
              </button>
            </div>
          </div>

          <div className="bg-canvas/55 bg-[radial-gradient(#d1d5db_1px,transparent_1px)] [background-size:18px_18px] p-5 sm:p-6">
            <div className="grid grid-cols-1 gap-3 lg:grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)_auto_minmax(0,1.15fr)_auto_minmax(0,1.15fr)] lg:items-center lg:gap-0">
              <div className="rounded-card border border-border bg-panel p-4 shadow-card">
                <h3 className="text-xs font-semibold text-foreground">Push and build</h3>
                <p className="mt-1.5 text-xs leading-relaxed text-muted">
                  A candidate container starts beside the live release.
                </p>
              </div>

              <div className="hidden h-px w-5 bg-border-strong/45 lg:block" aria-hidden="true" />

              <div className="rounded-card border border-border bg-panel p-4 shadow-card">
                <h3 className="text-xs font-semibold text-foreground">Health check</h3>
                <p className="mt-1.5 text-xs leading-relaxed text-muted">
                  <code className="font-mono text-foreground">/health</code> must pass before any
                  prompt is sent.
                </p>
              </div>

              <div className="hidden h-px w-5 bg-border-strong/45 lg:block" aria-hidden="true" />

              <div className="rounded-card border border-accent/50 bg-panel p-4 shadow-[0_0_0_1px_rgba(29,116,216,0.12),0_4px_14px_rgba(29,116,216,0.08)]">
                <h3 className="text-xs font-semibold text-foreground">Run evals</h3>
                <p className="mt-1.5 text-xs leading-relaxed text-muted">
                  Prompts hit the candidate. Your judge model grades rubric and groundedness.
                </p>
              </div>

              <svg
                className="hidden h-28 w-7 shrink-0 lg:block"
                viewBox="0 0 28 112"
                fill="none"
                aria-hidden="true"
              >
                <path
                  d="M0 56 H12 C16 56 16 28 28 28"
                  stroke={isPass ? '#16a34a' : '#d1d5db'}
                  strokeWidth={isPass ? '1.75' : '1.25'}
                />
                <path
                  d="M0 56 H12 C16 56 16 84 28 84"
                  stroke={!isPass ? '#dc2626' : '#d1d5db'}
                  strokeWidth={!isPass ? '1.75' : '1.25'}
                />
              </svg>

              <div className="space-y-2.5">
                <div
                  data-state={isPass ? 'active' : 'inactive'}
                  className={cn(
                    'rounded-card border p-3.5 transition-all duration-150',
                    isPass
                      ? 'border-success-border bg-success-surface shadow-card'
                      : 'border-border bg-panel/75 opacity-60',
                  )}
                >
                  <div className="flex items-center gap-2">
                    <span
                      className={cn(
                        'h-2 w-2 shrink-0 rounded-full',
                        isPass ? 'bg-status-healthy' : 'bg-status-queued',
                      )}
                    />
                    <h3
                      className={cn(
                        'text-xs font-semibold',
                        isPass ? 'text-success-ink' : 'text-foreground',
                      )}
                    >
                      Promote
                    </h3>
                  </div>
                  <p
                    className={cn(
                      'mt-1 text-xs leading-relaxed',
                      isPass ? 'text-success-ink/85' : 'text-muted',
                    )}
                  >
                    {isPass ? 'Cloudflare KV flips traffic to the candidate.' : 'Skipped.'}
                  </p>
                </div>

                <div
                  data-state={!isPass ? 'active' : 'inactive'}
                  className={cn(
                    'rounded-card border p-3.5 transition-all duration-150',
                    !isPass
                      ? 'border-danger-border bg-danger-surface shadow-card'
                      : 'border-border bg-panel/75 opacity-60',
                  )}
                >
                  <div className="flex items-center gap-2">
                    <span
                      className={cn(
                        'h-2 w-2 shrink-0 rounded-full',
                        !isPass ? 'bg-status-failed' : 'bg-status-queued',
                      )}
                    />
                    <h3
                      className={cn(
                        'text-xs font-semibold',
                        !isPass ? 'text-danger-ink' : 'text-foreground',
                      )}
                    >
                      Roll back
                    </h3>
                  </div>
                  <p
                    className={cn(
                      'mt-1 text-xs leading-relaxed',
                      !isPass ? 'text-danger-ink/85' : 'text-muted',
                    )}
                  >
                    {!isPass
                      ? 'Traffic stays on the previous healthy release.'
                      : 'Not triggered.'}
                  </p>
                </div>
              </div>
            </div>
          </div>
        </Panel>
      </section>

      {/* Two layers of grading */}
      <section className="space-y-4" aria-labelledby="eval-ai-heading">
        <div className="space-y-1">
          <h2
            id="eval-ai-heading"
            className="font-serif text-2xl font-medium tracking-tight text-foreground"
          >
            Two layers of grading
          </h2>
          <p className="text-sm text-muted">
            Fast deterministic checks run first. If they fail, the judge call is skipped to save
            tokens.
          </p>
        </div>

        <Panel className="grid grid-cols-1 divide-y divide-border md:grid-cols-2 md:divide-x md:divide-y-0">
          <div className="space-y-2 p-5">
            <h3 className="text-sm font-semibold text-foreground">
              Grade with your own judge model
            </h3>
            <p className="text-xs leading-relaxed text-muted">
              Point <code className="font-mono text-foreground">judge.base_url</code> at any
              OpenAI-compatible endpoint (OpenAI, Gemini, OpenRouter, Groq) and set{' '}
              <code className="font-mono text-foreground">judge.api_key_env</code> to a project env
              var. Cases with <code className="font-mono text-foreground">expect_criteria</code>{' '}
              score 0.0 to 1.0 against{' '}
              <code className="font-mono text-foreground">min_score</code>.
            </p>
          </div>

          <div className="space-y-2 p-5">
            <h3 className="text-sm font-semibold text-foreground">
              Catch hallucinations against sources
            </h3>
            <p className="text-xs leading-relaxed text-muted">
              Put retrieved facts in{' '}
              <code className="font-mono text-foreground">cases[].context</code> and point{' '}
              <code className="font-mono text-foreground">response_path</code> at your answer field.
              The judge penalizes unsupported claims and records per-case scores and reasoning in
              deployment telemetry.
            </p>
          </div>
        </Panel>
      </section>

      {/* Create shipyard.eval.json */}
      <section className="space-y-4" aria-labelledby="eval-template-heading">
        <div className="space-y-1">
          <h2
            id="eval-template-heading"
            className="font-serif text-2xl font-medium tracking-tight text-foreground"
          >
            Create {EVAL_CONFIG_FILENAME}
          </h2>
          <p className="text-sm text-muted">
            Commit it at your backend root or the repo root. Shipyard checks the backend root first.
          </p>
        </div>

        <JsonCodeBlock
          code={MINIMAL_EVAL_CONFIG_TEMPLATE}
          filename={EVAL_CONFIG_FILENAME}
          onCopy={handleCopyTemplate}
        />
      </section>

      {/* Field reference */}
      <section className="space-y-4" id="eval-schema" aria-labelledby="eval-schema-heading">
        <h2
          id="eval-schema-heading"
          className="font-serif text-2xl font-medium tracking-tight text-foreground"
        >
          Field reference
        </h2>

        <div className="overflow-x-auto rounded-card border border-border bg-panel shadow-card">
          <table className="w-full text-left text-xs">
            <thead className="border-b border-border bg-canvas text-[11px] font-medium text-muted">
              <tr>
                <th scope="col" className="px-4 py-2.5 font-medium">
                  Field
                </th>
                <th scope="col" className="px-4 py-2.5 font-medium">
                  Type
                </th>
                <th scope="col" className="px-4 py-2.5 font-medium">
                  Behavior
                </th>
              </tr>
            </thead>
            <tbody className="divide-y divide-border">
              {FIELD_REFERENCE.map((row) => (
                <tr key={row.field}>
                  <td className="whitespace-nowrap px-4 py-3 font-mono text-foreground">
                    {row.field}
                  </td>
                  <td className="whitespace-nowrap px-4 py-3 font-mono text-muted">{row.type}</td>
                  <td className="px-4 py-3 leading-relaxed text-muted">{row.description}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>

        <p className="text-xs leading-relaxed text-muted">
          Passing evals record telemetry and mark the deployment healthy. Invalid configs and failed
          assertions fail closed: traffic stays on the previous healthy release and the candidate is
          rolled back.
        </p>
      </section>

      {/* Bottom CTA */}
      <section className="rounded-card border border-accent/25 bg-accent/[0.04] p-6 shadow-card sm:flex sm:items-center sm:justify-between sm:gap-6">
        <div className="space-y-1">
          <h2 className="font-serif text-xl font-medium tracking-tight text-foreground">
            Ready to gate your next release?
          </h2>
          <p className="text-sm text-muted">
            The deploy form opens with the eval check selected.
          </p>
        </div>
        <div className="mt-4 shrink-0 sm:mt-0">
          <Link
            {...deployLinkProps}
            className={buttonVariants({ variant: 'primary', size: 'md' })}
          >
            Deploy with evals
          </Link>
        </div>
      </section>
    </div>
  );
}
