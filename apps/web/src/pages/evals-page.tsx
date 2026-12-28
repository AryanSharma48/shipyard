import { Link } from '@tanstack/react-router';
import { toast } from 'sonner';
import { ShipyardLogo } from '@/components/common/shipyard-logo';
import { Alert } from '@/components/ui/alert';
import { Button, buttonVariants } from '@/components/ui/button';
import { Panel } from '@/components/ui/panel';
import { EVAL_CONFIG_FILENAME, MINIMAL_EVAL_CONFIG_TEMPLATE } from '@/lib/eval-template';
import { useAuthStore } from '@/lib/store/auth.store';

const PIPELINE_STEPS = [
  {
    step: '1',
    title: 'Push & build',
    description:
      'Shipyard builds your commit and starts a candidate container beside the live release.',
  },
  {
    step: '2',
    title: 'Candidate /health',
    description:
      'The candidate must answer the health check before any evaluation traffic reaches it.',
  },
  {
    step: '3',
    title: `Run ${EVAL_CONFIG_FILENAME}`,
    description:
      'Black-box HTTP cases run against the candidate container only, never against production.',
  },
  {
    step: '4',
    title: 'Promote or roll back',
    description:
      'Passing evals flip Cloudflare KV traffic; failing evals skip the flip and restore the previous healthy release.',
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
    field: 'cases',
    type: 'array',
    description: 'One to fifty HTTP checks executed sequentially against the candidate container.',
  },
  {
    field: 'name',
    type: 'string',
    description: 'Human-readable case name shown in deployment telemetry.',
  },
  {
    field: 'method',
    type: 'string',
    description: 'HTTP method for the case. Defaults to GET.',
  },
  {
    field: 'path',
    type: 'string',
    description: "Relative request path starting with '/'. Schemes and hostnames are rejected.",
  },
  {
    field: 'headers',
    type: 'object',
    description: 'Optional request headers as a string map.',
  },
  {
    field: 'body',
    type: 'json',
    description: 'Optional request body. Strings are sent raw; objects and arrays are sent as JSON.',
  },
  {
    field: 'expect_status',
    type: 'number',
    description: 'Expected HTTP status code. Defaults to 200.',
  },
  {
    field: 'max_latency_ms',
    type: 'number',
    description: 'Optional upper bound on candidate response latency in milliseconds.',
  },
  {
    field: 'expect_contains',
    type: 'string | string[]',
    description: 'One or more substrings that must appear in the response body.',
  },
  {
    field: 'expect_not_contains',
    type: 'string | string[]',
    description: 'One or more substrings that must not appear in the response body.',
  },
  {
    field: 'expect_json_path',
    type: 'object',
    description:
      'Exact JSON assertions keyed by dot-separated paths, including numeric array indexes such as services.0.healthy.',
  },
] as const;

export function EvalsPage() {
  const isAuthenticated = useAuthStore((s) => s.isAuthenticated);
  const deployLinkProps = isAuthenticated
    ? { to: '/projects/new' as const, search: { evals: true } }
    : { to: '/login' as const, search: { redirect: '/projects/new?evals=1' } };

  const handleCopyTemplate = async () => {
    try {
      await navigator.clipboard.writeText(MINIMAL_EVAL_CONFIG_TEMPLATE);
      toast.success(`Copied ${EVAL_CONFIG_FILENAME} template.`);
    } catch {
      toast.error('Could not copy the template.');
    }
  };

  return (
    <div className="min-h-screen bg-canvas text-foreground">
      <header className="sticky top-0 z-20 flex h-14 items-center justify-between gap-3 border-b border-border bg-panel px-4 lg:px-6">
        <Link
          to={isAuthenticated ? '/dashboard' : '/'}
          className="flex items-center gap-2.5 font-semibold tracking-tight"
        >
          <ShipyardLogo className="h-7 w-7" />
          <span className="text-[15px]">Shipyard</span>
        </Link>
        <Link
          {...deployLinkProps}
          className={buttonVariants({ variant: 'primary', size: 'sm' })}
        >
          Deploy with Evals
        </Link>
      </header>

      <main className="mx-auto max-w-4xl space-y-12 px-4 py-10 sm:px-6 lg:px-8">
        <section className="space-y-5">
          <p className="text-xs font-medium uppercase tracking-[0.08em] text-accent">
            Opt-in release gate
          </p>
          <h1 className="font-serif text-3xl font-medium leading-tight tracking-tight text-foreground sm:text-4xl">
            Eval-gated rollouts
          </h1>
          <p className="max-w-2xl text-sm leading-relaxed text-muted sm:text-base">
            Add a {EVAL_CONFIG_FILENAME} file to any backend repository. After the candidate
            container passes /health, Shipyard runs your HTTP checks before flipping live traffic.
            If the gate fails, the release is never promoted and Shipyard automatically rolls back
            to the previous healthy version.
          </p>
          <div className="flex flex-wrap items-center gap-3">
            <Link
              {...deployLinkProps}
              className={buttonVariants({ variant: 'primary', size: 'md' })}
            >
              Deploy with Evals
            </Link>
            <a href="#eval-schema" className={buttonVariants({ variant: 'secondary', size: 'md' })}>
              Field reference
            </a>
          </div>
          <p className="text-xs text-muted">
            Repositories without {EVAL_CONFIG_FILENAME} keep the exact existing deploy flow.
          </p>
        </section>

        <section className="space-y-4" aria-labelledby="eval-pipeline-heading">
          <div className="space-y-1.5">
            <h2
              id="eval-pipeline-heading"
              className="font-serif text-2xl font-medium tracking-tight text-foreground"
            >
              How it works
            </h2>
            <p className="text-sm text-muted">
              Evals are read from the deployed commit and run only against the newly started
              candidate container.
            </p>
          </div>
          <ol className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
            {PIPELINE_STEPS.map((item) => (
              <li key={item.step}>
                <Panel className="h-full p-4">
                  <p className="font-mono text-xs text-accent">{item.step}</p>
                  <h3 className="mt-2 text-sm font-semibold text-foreground">{item.title}</h3>
                  <p className="mt-1.5 text-xs leading-relaxed text-muted">
                    {item.description}
                  </p>
                </Panel>
              </li>
            ))}
          </ol>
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

          <Panel className="overflow-hidden">
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border px-4 py-3">
              <span className="font-mono text-xs font-medium text-foreground">
                {EVAL_CONFIG_FILENAME}
              </span>
              <Button type="button" variant="secondary" size="sm" onClick={handleCopyTemplate}>
                Copy JSON
              </Button>
            </div>
            <pre className="overflow-x-auto bg-canvas p-4 font-mono text-xs leading-relaxed text-foreground">
              <code>{MINIMAL_EVAL_CONFIG_TEMPLATE}</code>
            </pre>
          </Panel>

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
            configs and failed assertions fail closed: traffic stays on the previous healthy
            release and the candidate is rolled back.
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
      </main>
    </div>
  );
}
