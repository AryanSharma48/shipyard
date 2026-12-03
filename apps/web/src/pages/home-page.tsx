import { type ReactNode } from 'react';
import { Link } from '@tanstack/react-router';
import { ArrowRight, GitBranch, RotateCcw, ShieldCheck, Zap, type LucideIcon } from 'lucide-react';
import { ShipyardLogo } from '@/components/common/shipyard-logo';
import { useAuthStore } from '@/lib/store/auth.store';

interface Capability {
  title: string;
  description: ReactNode;
  codeHighlight?: string;
  span: string;
  icon: LucideIcon;
}

// Hoisted static data outside component (vercel-react-best-practices: rendering-hoist-jsx)
const CAPABILITIES: readonly Capability[] = [
  {
    title: 'Node.js, Python, or any custom Dockerfile',
    description: (
      <>
        Push to GitHub and Shipyard inspects your repository root or configured monorepo directory,
        synthesizes a{' '}
        <span className="font-medium text-foreground">hardened non-root multi-stage container</span>
        , builds in isolated AWS CodeBuild, and publishes an immutable OCI digest to Amazon ECR.
      </>
    ),
    span: 'md:col-span-7',
    icon: GitBranch,
  },
  {
    title: 'Automatic rollback on failure',
    description: (
      <>
        Every ECS Fargate Spot task is{' '}
        <span className="font-medium text-foreground">HTTP health-verified</span> before promotion.
        Failed releases automatically restore the previous healthy task revision.
      </>
    ),
    span: 'md:col-span-5',
    icon: RotateCcw,
  },
  {
    title: '15-minute idle scale-to-zero',
    description: (
      <>
        Inactive services scale down to zero tasks automatically and{' '}
        <em className="italic text-foreground/85">wake seamlessly</em> on the next incoming HTTP
        request to your app path.
      </>
    ),
    codeHighlight: '/apps/<project>/',
    span: 'md:col-span-5',
    icon: Zap,
  },
  {
    title: 'Isolated per-project environment variables',
    description: (
      <>
        Runtime variables are <span className="font-medium text-foreground">redacted on read</span>{' '}
        and injected exclusively into the target project container. Active images are tagged and
        protected against ECR lifecycle eviction.
      </>
    ),
    span: 'md:col-span-7',
    icon: ShieldCheck,
  },
];

export function HomePage() {
  const isAuthenticated = useAuthStore((s) => s.isAuthenticated);

  return (
    <div className="min-h-screen bg-canvas text-foreground flex flex-col">
      {/* Header */}
      <header className="border-b border-border bg-canvas/90">
        <div className="max-w-5xl mx-auto px-6 h-16 flex items-center justify-between">
          <Link to="/" className="flex items-center gap-2.5 tracking-tight">
            <ShipyardLogo className="h-7 w-7" />
            <span className="font-sans text-[17px] font-semibold tracking-[-0.02em] text-foreground">
              Shipyard
            </span>
          </Link>

          <div className="flex items-center gap-5">
            <a
              href="https://github.com/aryansharma48/shipyard"
              target="_blank"
              rel="noreferrer"
              className="text-sm text-muted hover:text-foreground"
            >
              GitHub
            </a>
            <Link
              to={isAuthenticated ? '/dashboard' : '/login'}
              className="inline-flex items-center gap-1.5 rounded-md bg-accent px-3.5 py-2 text-sm font-medium text-white hover:bg-accent-hover transition-opacity"
            >
              <span>{isAuthenticated ? 'Open Dashboard' : 'Sign in'}</span>
              <ArrowRight className="h-4 w-4" />
            </Link>
          </div>
        </div>
      </header>

      {/* Hero */}
      <main className="flex-1">
        <section className="max-w-5xl mx-auto px-6 py-16 min-h-[calc(100svh-4rem)] flex flex-col justify-center border-b border-border">
          <h1 className="font-serif font-light text-5xl sm:text-6xl tracking-[-0.025em] text-foreground max-w-3xl leading-[1.06]">
            Deploy from GitHub to AWS{' '}
            <span className="font-light italic tracking-[-0.015em] text-foreground/90">
              in seconds.
            </span>
          </h1>
          <p className="mt-6 text-lg text-muted max-w-2xl leading-relaxed font-normal">
            Zero-config{' '}
            <strong className="font-semibold text-foreground">
              Node.js, Python, and custom-Dockerfile
            </strong>{' '}
            container builds via AWS CodeBuild and ECR, complete with health-gated rollouts,{' '}
            <em className="italic text-foreground/85">automatic rollback</em>, and 15-minute idle
            scale-to-zero.
          </p>

          <div className="mt-9 flex flex-wrap items-center gap-3">
            <Link
              to={isAuthenticated ? '/dashboard' : '/login'}
              className="inline-flex items-center gap-2 rounded-md bg-accent px-5 py-2.5 text-sm font-medium text-white hover:bg-accent-hover transition-opacity"
            >
              <span>{isAuthenticated ? 'Go to Dashboard' : 'Deploy with GitHub'}</span>
              <ArrowRight className="h-4 w-4" />
            </Link>
            <a
              href="#architecture"
              className="inline-flex items-center rounded-md border border-border bg-panel px-5 py-2.5 text-sm font-medium text-foreground hover:border-foreground/30 transition-opacity"
            >
              How it works
            </a>
          </div>
        </section>

        {/* Capabilities: Asymmetric Editorial Grid */}
        <section id="architecture" className="max-w-5xl mx-auto px-6 py-20">
          <div className="mb-10 max-w-xl">
            <h2 className="font-sans font-bold text-3xl sm:text-4xl tracking-[-0.03em] text-foreground leading-tight">
              Calm infrastructure for{' '}
              <span className="font-serif font-light italic tracking-[-0.015em] text-foreground/95">
                solo operators.
              </span>
            </h2>
          </div>

          <div className="grid grid-cols-1 md:grid-cols-12 gap-6">
            {CAPABILITIES.map((item) => {
              const Icon = item.icon;
              return (
                <div
                  key={item.title}
                  className={`${item.span} rounded-lg border border-border bg-panel p-6 shadow-[0_1px_2px_rgba(0,0,0,0.04)]`}
                >
                  <div className="flex items-center gap-2.5">
                    <Icon className="h-4 w-4 text-accent shrink-0" />
                    <h3 className="font-sans font-semibold text-xl tracking-[-0.02em] text-foreground leading-snug">
                      {item.title}
                    </h3>
                  </div>
                  <p className="mt-2.5 text-sm text-muted leading-relaxed">
                    {item.description}
                    {item.codeHighlight ? (
                      <>
                        {' '}
                        <code className="font-mono text-xs text-foreground">
                          {item.codeHighlight}
                        </code>
                      </>
                    ) : null}
                  </p>
                </div>
              );
            })}
          </div>
        </section>

        {/* Bottom ambient theme glow above footer */}
        <div
          aria-hidden="true"
          className="w-full h-64 sm:h-80 mt-16 pointer-events-none select-none"
          style={{
            background:
              'linear-gradient(to bottom, var(--color-canvas) 0%, rgba(250, 249, 246, 0) 38%), radial-gradient(ellipse 78% 72% at 50% 0%, var(--color-canvas) 54%, rgba(220, 38, 38, 0.14) 78%, rgba(220, 38, 38, 0.34) 100%)',
          }}
        />
      </main>

      {/* Footer */}
      <footer className="border-t border-border bg-panel">
        <div className="max-w-5xl mx-auto px-6 py-6 flex flex-col sm:flex-row items-center justify-between gap-2 text-xs text-muted">
          <div className="flex items-center gap-2">
            <ShipyardLogo className="h-5 w-5" />
            <span className="font-medium text-foreground">Shipyard Cloud</span>
            <span className="text-border">·</span>
            <span className="italic">Single-Operator PaaS Control Plane</span>
          </div>
          <span>Built with Rust, Axum, PostgreSQL & AWS ECS</span>
        </div>
      </footer>
    </div>
  );
}
