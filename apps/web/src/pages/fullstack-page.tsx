import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import { buttonVariants } from '@/components/ui/button';
import { PageHeader } from '@/components/ui/page-header';
import { Panel } from '@/components/ui/panel';
import { cn } from '@/lib/utils';

type RoutePreview = 'frontend' | 'api';

const FULLSTACK_FIELDS = [
  {
    field: 'frontend_repo_url',
    scope: 'Separate repos',
    behavior:
      'Optional GitHub URL for the frontend. Leave blank to build both frontend and backend from one monorepo.',
  },
  {
    field: 'frontend_root_dir',
    scope: 'Monorepo / Frontend',
    behavior: 'Subdirectory containing your SPA (e.g. apps/web). Defaults to the repository root.',
  },
  {
    field: 'backend_root_dir',
    scope: 'Monorepo / Backend',
    behavior: 'Subdirectory containing your API server (e.g. apps/api). Defaults to the repository root.',
  },
  {
    field: 'frontend_build_output',
    scope: 'Static build',
    behavior: 'Build output directory uploaded to Cloudflare R2 (e.g. dist, build, out). Auto-detected if blank.',
  },
  {
    field: 'strip_api_prefix',
    scope: 'Edge routing',
    behavior:
      'When enabled, /api/users forwards to /users on your backend. Leave off if your server routes already start with /api.',
  },
  {
    field: 'edge_cache_enabled',
    scope: 'Edge caching',
    behavior:
      'Caches unauthenticated GET /api/* responses at the Cloudflare edge to cut latency and Fargate compute hours.',
  },
  {
    field: 'subdomain',
    scope: 'Public URL',
    behavior:
      'Optional custom subdomain under *.shipyardcloud.site serving both the SPA and /api/* on the same origin (no CORS needed).',
  },
] as const;

export function FullstackPage() {
  const [routeView, setRouteView] = useState<RoutePreview>('frontend');
  const deployLinkProps = { to: '/projects/new' as const, search: { mode: 'fullstack' as const } };
  const isFrontend = routeView === 'frontend';

  return (
    <div className="space-y-12">
      {/* Header */}
      <div className="space-y-2.5">
        <PageHeader
          title="Full-stack apps"
          description="Ship a static frontend and a container backend under one domain. Cloudflare serves your SPA from R2 24/7 and proxies /api/* straight to Fargate with zero CORS setup."
          actions={
            <>
              <a
                href="#fullstack-settings"
                className={buttonVariants({ variant: 'secondary', size: 'sm' })}
              >
                Routing details
              </a>
              <Link
                {...deployLinkProps}
                className={buttonVariants({ variant: 'primary', size: 'sm' })}
              >
                Deploy full-stack app
              </Link>
            </>
          }
        />
        <p className="text-xs text-muted">
          Works with a single monorepo or two separate GitHub repositories.
        </p>
      </div>

      {/* Interactive request routing diagram */}
      <section aria-labelledby="fullstack-routing-heading">
        <Panel className="overflow-hidden">
          <div className="flex flex-wrap items-center justify-between gap-3 border-b border-border px-5 py-3.5">
            <h2
              id="fullstack-routing-heading"
              className="text-sm font-semibold text-foreground"
            >
              How requests route
            </h2>
            <div
              className="inline-flex rounded-control border border-border bg-canvas p-0.5"
              role="group"
              aria-label="Simulate request path"
            >
              <button
                type="button"
                aria-pressed={isFrontend}
                onClick={() => setRouteView('frontend')}
                className={cn(
                  'rounded-[4px] px-2.5 py-1 text-xs font-medium transition-colors duration-150',
                  isFrontend
                    ? 'bg-panel text-foreground shadow-card'
                    : 'text-muted hover:text-foreground',
                )}
              >
                Frontend route (/)
              </button>
              <button
                type="button"
                aria-pressed={!isFrontend}
                onClick={() => setRouteView('api')}
                className={cn(
                  'rounded-[4px] px-2.5 py-1 text-xs font-medium transition-colors duration-150',
                  !isFrontend
                    ? 'bg-panel text-foreground shadow-card'
                    : 'text-muted hover:text-foreground',
                )}
              >
                API route (/api/*)
              </button>
            </div>
          </div>

          <div className="bg-canvas/55 bg-[radial-gradient(#d1d5db_1px,transparent_1px)] [background-size:18px_18px] p-5 sm:p-6">
            <div className="grid grid-cols-1 gap-3 lg:grid-cols-[minmax(0,0.95fr)_auto_minmax(0,1.15fr)_auto_minmax(0,1.25fr)] lg:items-center lg:gap-0">
              <div className="rounded-card border border-border bg-panel p-4 shadow-card">
                <h3 className="text-xs font-semibold text-foreground">Browser request</h3>
                <p className="mt-1.5 font-mono text-[11px] text-accent">
                  {isFrontend ? 'GET /dashboard' : 'POST /api/chat'}
                </p>
                <p className="mt-1 text-xs leading-relaxed text-muted">
                  Same origin under <code className="font-mono text-foreground">*.shipyardcloud.site</code>.
                </p>
              </div>

              <div className="hidden h-px w-5 bg-border-strong/45 lg:block" aria-hidden="true" />

              <div className="rounded-card border border-accent/50 bg-panel p-4 shadow-[0_0_0_1px_rgba(29,116,216,0.12),0_4px_14px_rgba(29,116,216,0.08)]">
                <h3 className="text-xs font-semibold text-foreground">Cloudflare Edge</h3>
                <p className="mt-1.5 text-xs leading-relaxed text-muted">
                  Reads the project&apos;s KV route and splits static assets from{' '}
                  <code className="font-mono text-foreground">/api/*</code> traffic.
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
                  stroke={isFrontend ? '#16a34a' : '#d1d5db'}
                  strokeWidth={isFrontend ? '1.75' : '1.25'}
                />
                <path
                  d="M0 56 H12 C16 56 16 84 28 84"
                  stroke={!isFrontend ? '#1d74d8' : '#d1d5db'}
                  strokeWidth={!isFrontend ? '1.75' : '1.25'}
                />
              </svg>

              <div className="space-y-2.5">
                <div
                  data-state={isFrontend ? 'active' : 'inactive'}
                  className={cn(
                    'rounded-card border p-3.5 transition-all duration-150',
                    isFrontend
                      ? 'border-success-border bg-success-surface shadow-card'
                      : 'border-border bg-panel/75 opacity-60',
                  )}
                >
                  <div className="flex items-center gap-2">
                    <span
                      className={cn(
                        'h-2 w-2 shrink-0 rounded-full',
                        isFrontend ? 'bg-status-healthy' : 'bg-status-queued',
                      )}
                    />
                    <h3
                      className={cn(
                        'text-xs font-semibold',
                        isFrontend ? 'text-success-ink' : 'text-foreground',
                      )}
                    >
                      Cloudflare R2 (Static SPA)
                    </h3>
                  </div>
                  <p
                    className={cn(
                      'mt-1 text-xs leading-relaxed',
                      isFrontend ? 'text-success-ink/85' : 'text-muted',
                    )}
                  >
                    {isFrontend
                      ? 'Serves built assets 24/7 with SPA fallback and pre-warms your backend on page load.'
                      : 'Bypassed for /api/* requests.'}
                  </p>
                </div>

                <div
                  data-state={!isFrontend ? 'active' : 'inactive'}
                  className={cn(
                    'rounded-card border p-3.5 transition-all duration-150',
                    !isFrontend
                      ? 'border-accent/45 bg-accent/[0.06] shadow-card'
                      : 'border-border bg-panel/75 opacity-60',
                  )}
                >
                  <div className="flex items-center gap-2">
                    <span
                      className={cn(
                        'h-2 w-2 shrink-0 rounded-full',
                        !isFrontend ? 'bg-accent' : 'bg-status-queued',
                      )}
                    />
                    <h3
                      className={cn(
                        'text-xs font-semibold',
                        !isFrontend ? 'text-foreground' : 'text-foreground',
                      )}
                    >
                      AWS Fargate (Backend API)
                    </h3>
                  </div>
                  <p className="mt-1 text-xs leading-relaxed text-muted">
                    {!isFrontend
                      ? 'Proxies with optional /api prefix stripping, edge GET caching, and wake-on-request.'
                      : 'Stays asleep until an API request arrives (or pre-warms on navigation).'}
                  </p>
                </div>
              </div>
            </div>
          </div>
        </Panel>
      </section>

      {/* Two repo setups */}
      <section className="space-y-4" aria-labelledby="fullstack-repos-heading">
        <div className="space-y-1">
          <h2
            id="fullstack-repos-heading"
            className="font-serif text-2xl font-medium tracking-tight text-foreground"
          >
            Two repository layouts
          </h2>
          <p className="text-sm text-muted">
            Choose how your code is organized—Shipyard coordinates builds and atomic KV flips for
            both.
          </p>
        </div>

        <Panel className="grid grid-cols-1 divide-y divide-border md:grid-cols-2 md:divide-x md:divide-y-0">
          <div className="space-y-2 p-5">
            <h3 className="text-sm font-semibold text-foreground">Single monorepo</h3>
            <p className="text-xs leading-relaxed text-muted">
              Set <code className="font-mono text-foreground">frontend_root_dir</code> (e.g.{' '}
              <code className="font-mono text-foreground">apps/web</code>) and{' '}
              <code className="font-mono text-foreground">backend_root_dir</code> (e.g.{' '}
              <code className="font-mono text-foreground">apps/api</code>). Each push builds both
              targets and waits for both to succeed before flipping live traffic, so frontend and
              API never go out of sync.
            </p>
          </div>

          <div className="space-y-2 p-5">
            <h3 className="text-sm font-semibold text-foreground">Separate repositories</h3>
            <p className="text-xs leading-relaxed text-muted">
              Point <code className="font-mono text-foreground">frontend_repo_url</code> at a second
              GitHub repository. Pushes to the frontend repo update R2 without restarting your
              Fargate container, and backend pushes redeploy the container while preserving the live
              frontend bundle.
            </p>
          </div>
        </Panel>
      </section>

      {/* Configuration & routing reference */}
      <section className="space-y-4" id="fullstack-settings" aria-labelledby="fullstack-fields-heading">
        <h2
          id="fullstack-fields-heading"
          className="font-serif text-2xl font-medium tracking-tight text-foreground"
        >
          Configuration reference
        </h2>

        <div className="overflow-x-auto rounded-card border border-border bg-panel shadow-card">
          <table className="w-full text-left text-xs">
            <thead className="border-b border-border bg-canvas text-[11px] font-medium text-muted">
              <tr>
                <th scope="col" className="px-4 py-2.5 font-medium">
                  Setting
                </th>
                <th scope="col" className="px-4 py-2.5 font-medium">
                  Applies to
                </th>
                <th scope="col" className="px-4 py-2.5 font-medium">
                  Behavior
                </th>
              </tr>
            </thead>
            <tbody className="divide-y divide-border">
              {FULLSTACK_FIELDS.map((row) => (
                <tr key={row.field}>
                  <td className="whitespace-nowrap px-4 py-3 font-mono text-foreground">
                    {row.field}
                  </td>
                  <td className="whitespace-nowrap px-4 py-3 font-mono text-muted">{row.scope}</td>
                  <td className="px-4 py-3 leading-relaxed text-muted">{row.behavior}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>

        <p className="text-xs leading-relaxed text-muted">
          Static frontend traffic is served from Cloudflare R2 and never counts toward your monthly
          50-hour Fargate compute limit. Idle backends scale to zero after 15 minutes and wake
          automatically on the next API request.
        </p>
      </section>

      {/* Bottom CTA */}
      <section className="rounded-card border border-accent/25 bg-accent/[0.04] p-6 shadow-card sm:flex sm:items-center sm:justify-between sm:gap-6">
        <div className="space-y-1">
          <h2 className="font-serif text-xl font-medium tracking-tight text-foreground">
            Ready to ship frontend and API together?
          </h2>
          <p className="text-sm text-muted">
            The deploy form opens with Full-stack mode pre-selected.
          </p>
        </div>
        <div className="mt-4 shrink-0 sm:mt-0">
          <Link
            {...deployLinkProps}
            className={buttonVariants({ variant: 'primary', size: 'md' })}
          >
            Deploy full-stack app
          </Link>
        </div>
      </section>
    </div>
  );
}
