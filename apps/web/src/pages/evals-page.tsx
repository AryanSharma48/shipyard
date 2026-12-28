import { Link } from '@tanstack/react-router';
import { toast } from 'sonner';
import { Alert } from '@/components/ui/alert';
import { buttonVariants } from '@/components/ui/button';
import { JsonCodeBlock } from '@/components/ui/json-code-block';
import { PageHeader } from '@/components/ui/page-header';
import { Panel } from '@/components/ui/panel';
import { EVAL_CONFIG_FILENAME, MINIMAL_EVAL_CONFIG_TEMPLATE } from '@/lib/eval-template';

const PIPELINE_STEPS = [
  {
    step: '1',
    title: 'Push & build',
    description:
      'Shipyard builds your AI backend and starts a candidate container beside the live release.',
  },
  {
    step: '2',
    title: 'Candidate /health',
    description:
      'The candidate must pass health verification before any eval prompts are sent to it.',
  },
  {
    step: '3',
    title: `Run ${EVAL_CONFIG_FILENAME}`,
    description:
      'Prompts hit the candidate container, then your BYOK judge LLM grades rubric adherence and RAG groundedness.',
  },
  {
    step: '4',
    title: 'Promote or roll back',
    description:
      'Passing evals flip Cloudflare KV traffic; failing scores skip the flip and restore the previous healthy release.',
  },
] as const;

const FIELD_REFERENCE = [
  {
    field: 'min_pass_rate',
    type: 'number',
    description: 'Minimum fraction of passing cases required to promote. Defaults to 1.0.',
  },
  {
    field: 'timeout_ms',
    type: 'number',
    description: 'Per-case request timeout in milliseconds. Defaults to 10000, capped at 30000.',
  },
  {
    field: 'judge.api_key_env',
    type: 'string',
    description:
      'Name of the project env var holding your BYOK judge API key (e.g. OPENAI_API_KEY or a separate JUDGE_API_KEY). Defaults to OPENAI_API_KEY.',
  },
  {
    field: 'judge.base_url',
    type: 'string',
    description:
      'OpenAI-compatible chat completions base URL (OpenAI, Gemini OpenAI endpoint, OpenRouter, Groq). Defaults to https://api.openai.com/v1.',
  },
  {
    field: 'judge.model',
    type: 'string',
    description: 'Model ID used for LLM-as-a-judge grading. Defaults to gpt-4o-mini.',
  },
  {
    field: 'judge.min_score',
    type: 'number',
    description: 'Default minimum judge score (0.0 to 1.0) required for a case to pass. Defaults to 0.7.',
  },
  {
    field: 'cases[].path / method / body',
    type: 'string / json',
    description:
      'Relative path on your candidate container (e.g. POST /api/chat) and the prompt payload to send.',
  },
  {
    field: 'cases[].response_path',
    type: 'string',
    description:
      'Dot-path to extract the AI reply from a JSON response (e.g. reply or choices.0.message.content). Omit to grade raw text.',
  },
  {
    field: 'cases[].expect_criteria',
    type: 'string',
    description:
      'Plain-English rubric describing what a good AI answer must do. Graded 0.0 to 1.0 by the judge LLM.',
  },
  {
    field: 'cases[].context',
    type: 'string | string[]',
    description:
      'Reference RAG chunks/facts. When set, the judge verifies groundedness and penalizes hallucinations.',
  },
  {
    field: 'cases[].min_score',
    type: 'number',
    description: 'Optional per-case override for judge.min_score (0.0 to 1.0).',
  },
  {
    field: 'cases[].expect_status',
    type: 'number',
    description: 'Expected HTTP status code from the candidate. Defaults to 200.',
  },
  {
    field: 'cases[].max_latency_ms',
    type: 'number',
    description: 'Optional latency ceiling in ms. If fast HTTP checks fail, the judge call is skipped.',
  },
  {
    field: 'cases[].expect_contains / expect_not_contains',
    type: 'string | string[]',
    description:
      'Fast deterministic guardrails for required text or forbidden phrases before calling the judge.',
  },
  {
    field: 'cases[].expect_json_path',
    type: 'object',
    description:
      'Exact JSON assertions keyed by dot-separated paths (e.g. meta.ok). Runs before the judge call.',
  },
] as const;

export function EvalsPage() {
  const deployLinkProps = { to: '/projects/new' as const, search: { evals: true } };

  const handleCopyTemplate = async () => {
    try {
      await navigator.clipboard.writeText(MINIMAL_EVAL_CONFIG_TEMPLATE);
      toast.success(`Copied ${EVAL_CONFIG_FILENAME} template.`);
    } catch {
      toast.error('Could not copy the template.');
    }
  };

  return (
    <div className="space-y-10">
      <div className="space-y-3">
        <p className="text-xs font-medium uppercase tracking-[0.08em] text-accent">
          AI release gate · RAG &amp; LLM-as-a-Judge
        </p>
        <PageHeader
          title="Eval-gated rollouts"
          description={`Add ${EVAL_CONFIG_FILENAME} to your AI backend to gate every deployment with LLM-as-a-judge rubrics and RAG groundedness checks. Failing evals never flip traffic and automatically roll back.`}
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
                Deploy with Evals
              </Link>
            </>
          }
        />
        <p className="text-xs text-muted">
          Repositories without {EVAL_CONFIG_FILENAME} keep the exact existing deploy flow.
        </p>
      </div>

      <section className="space-y-4" aria-labelledby="eval-pipeline-heading">
        <div className="space-y-1.5">
          <h2
            id="eval-pipeline-heading"
            className="font-serif text-2xl font-medium tracking-tight text-foreground"
          >
            How it works
          </h2>
          <p className="text-sm text-muted">
            Evals are read from the deployed commit and run only against the newly started candidate
            container.
          </p>
        </div>
        <ol className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
          {PIPELINE_STEPS.map((item) => (
            <li key={item.step}>
              <Panel className="h-full p-4">
                <p className="font-mono text-xs text-accent">{item.step}</p>
                <h3 className="mt-2 text-sm font-semibold text-foreground">{item.title}</h3>
                <p className="mt-1.5 text-xs leading-relaxed text-muted">{item.description}</p>
              </Panel>
            </li>
          ))}
        </ol>
      </section>

      <section className="space-y-4" aria-labelledby="eval-ai-heading">
        <div className="space-y-1.5">
          <h2
            id="eval-ai-heading"
            className="font-serif text-2xl font-medium tracking-tight text-foreground"
          >
            AI RAG &amp; LLM-as-a-Judge
          </h2>
          <p className="text-sm text-muted">
            Combine fast deterministic checks with semantic grading so hallucinations and prompt
            regressions are blocked before traffic ever reaches the new container.
          </p>
        </div>

        <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
          <Panel className="space-y-2.5 p-5">
            <p className="font-mono text-xs uppercase tracking-wider text-accent">
              LLM-as-a-Judge · BYOK
            </p>
            <h3 className="text-base font-semibold text-foreground">
              Grade replies with your own judge model
            </h3>
            <p className="text-xs leading-relaxed text-muted">
              Point <code className="font-mono text-foreground">judge.base_url</code> at any
              OpenAI-compatible endpoint (OpenAI, Gemini, OpenRouter, Groq) and set{' '}
              <code className="font-mono text-foreground">judge.api_key_env</code> to an existing
              project env var such as <code className="font-mono text-foreground">JUDGE_API_KEY</code>{' '}
              or <code className="font-mono text-foreground">OPENAI_API_KEY</code>. Each case with{' '}
              <code className="font-mono text-foreground">expect_criteria</code> is scored from{' '}
              <code className="font-mono text-foreground">0.0</code> to{' '}
              <code className="font-mono text-foreground">1.0</code> and compared against{' '}
              <code className="font-mono text-foreground">min_score</code>.
            </p>
            <p className="text-xs leading-relaxed text-muted">
              Fast HTTP checks (<code className="font-mono text-foreground">expect_status</code>,{' '}
              <code className="font-mono text-foreground">max_latency_ms</code>,{' '}
              <code className="font-mono text-foreground">expect_contains</code>) run first—if they
              fail, the judge call is skipped to save tokens.
            </p>
          </Panel>

          <Panel className="space-y-2.5 p-5">
            <p className="font-mono text-xs uppercase tracking-wider text-accent">
              RAG Groundedness
            </p>
            <h3 className="text-base font-semibold text-foreground">
              Catch hallucinations against source chunks
            </h3>
            <p className="text-xs leading-relaxed text-muted">
              Add reference snippets or retrieved facts in{' '}
              <code className="font-mono text-foreground">cases[].context</code> (string or array of
              strings) and point{' '}
              <code className="font-mono text-foreground">cases[].response_path</code> at your JSON
              answer field (for example <code className="font-mono text-foreground">reply</code> or{' '}
              <code className="font-mono text-foreground">choices.0.message.content</code>).
            </p>
            <p className="text-xs leading-relaxed text-muted">
              When <code className="font-mono text-foreground">context</code> is present, the judge
              verifies both rubric adherence and factual groundedness, penalizing unsupported claims
              and recording per-case scores and reasoning in deployment telemetry.
            </p>
          </Panel>
        </div>
      </section>

      <section className="space-y-4" id="eval-schema" aria-labelledby="eval-schema-heading">
        <div className="space-y-1.5">
          <h2
            id="eval-schema-heading"
            className="font-serif text-2xl font-medium tracking-tight text-foreground"
          >
            How to create {EVAL_CONFIG_FILENAME}
          </h2>
          <p className="text-sm text-muted">
            Commit this file at the repository root or alongside your configured backend root
            directory. Shipyard checks the backend root first, then falls back to the repo root.
          </p>
        </div>

        <JsonCodeBlock
          code={MINIMAL_EVAL_CONFIG_TEMPLATE}
          filename={EVAL_CONFIG_FILENAME}
          onCopy={handleCopyTemplate}
        />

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
                  <td className="whitespace-nowrap px-4 py-2.5 font-mono text-foreground">
                    {row.field}
                  </td>
                  <td className="whitespace-nowrap px-4 py-2.5 font-mono text-muted">
                    {row.type}
                  </td>
                  <td className="px-4 py-2.5 leading-relaxed text-muted">{row.description}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>

        <Alert variant="info">
          Passing evals record telemetry on the deployment and promote it to healthy. Invalid
          configs and failed assertions fail closed: traffic stays on the previous healthy release
          and the candidate is rolled back.
        </Alert>
      </section>

      <section className="rounded-card border border-border bg-panel p-6 shadow-card sm:flex sm:items-center sm:justify-between sm:gap-6">
        <div className="space-y-1.5">
          <h2 className="font-serif text-xl font-medium tracking-tight text-foreground">
            Ready to gate your next release?
          </h2>
          <p className="text-sm text-muted">
            Open the deploy form with the eval check highlighted and pre-selected.
          </p>
        </div>
        <div className="mt-4 shrink-0 sm:mt-0">
          <Link
            {...deployLinkProps}
            className={buttonVariants({ variant: 'primary', size: 'md' })}
          >
            Go to Deploy
          </Link>
        </div>
      </section>
    </div>
  );
}
