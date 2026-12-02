import { Link } from '@tanstack/react-router';
import { ArrowRight, GitBranch, RotateCcw, ShieldCheck, Zap } from 'lucide-react';
import { ShipyardLogo } from '@/components/common/shipyard-logo';
import { useAuthStore } from '@/lib/store/auth.store';

export function HomePage() {
  const isAuthenticated = useAuthStore((s) => s.isAuthenticated);

  return (
    <div className="min-h-screen bg-canvas text-foreground flex flex-col">
      {/* Header */}
      <header className="border-b border-border bg-panel/80">
        <div className="max-w-5xl mx-auto px-6 h-16 flex items-center justify-between">
          <Link to="/" className="flex items-center gap-2.5 font-semibold tracking-tight">
            <ShipyardLogo className="h-7 w-7" />
            <span className="text-base">Shipyard</span>
          </Link>

          <div className="flex items-center gap-4">
            <a
              href="https://github.com"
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
        <section className="max-w-5xl mx-auto px-6 pt-20 pb-16 border-b border-border">
          <p className="text-xs font-mono uppercase tracking-widest text-muted mb-4">
            Rust Control Plane · AWS ECS Fargate Spot
          </p>
          <h1 className="text-4xl sm:text-5xl font-semibold tracking-tight text-foreground max-w-2xl leading-[1.12]">
            Deploy from GitHub to AWS in seconds.
          </h1>
          <p className="mt-5 text-base sm:text-lg text-muted max-w-2xl leading-relaxed">
            Zero-config Node.js, Python, and custom-Dockerfile container builds via AWS CodeBuild
            and ECR — with health-gated rollouts, automatic rollback, and 15-minute idle
            scale-to-zero.
          </p>

          <div className="mt-8 flex flex-wrap items-center gap-3">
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

        {/* Capabilities — Asymmetric Text-First Grid */}
        <section id="architecture" className="max-w-5xl mx-auto px-6 py-16">
          <div className="grid grid-cols-1 md:grid-cols-12 gap-6">
            <div className="md:col-span-7 rounded-lg border border-border bg-panel p-6 shadow-[0_1px_2px_rgba(0,0,0,0.05)]">
              <div className="flex items-center gap-2 text-xs font-mono uppercase tracking-wider text-muted mb-3">
                <GitBranch className="h-4 w-4 text-accent" />
                <span>Zero-Config Container Synthesis</span>
              </div>
              <h2 className="text-lg font-semibold text-foreground">
                Node.js, Python, or any custom Dockerfile
              </h2>
              <p className="mt-2 text-sm text-muted leading-relaxed">
                Push to GitHub and Shipyard inspects your repository root or configured monorepo{' '}
                <code className="font-mono text-foreground">root_dir</code>, synthesizes a hardened
                non-root multi-stage container, builds in isolated AWS CodeBuild, and publishes an
                immutable OCI digest to Amazon ECR.
              </p>
            </div>

            <div className="md:col-span-5 rounded-lg border border-border bg-panel p-6 shadow-[0_1px_2px_rgba(0,0,0,0.05)]">
              <div className="flex items-center gap-2 text-xs font-mono uppercase tracking-wider text-muted mb-3">
                <RotateCcw className="h-4 w-4 text-accent" />
                <span>Health-Gated Rollouts</span>
              </div>
              <h2 className="text-lg font-semibold text-foreground">Automatic rollback on failure</h2>
              <p className="mt-2 text-sm text-muted leading-relaxed">
                Every ECS Fargate Spot task is HTTP health-verified before promotion. Failed
                releases automatically restore the previous healthy task revision.
              </p>
            </div>

            <div className="md:col-span-5 rounded-lg border border-border bg-panel p-6 shadow-[0_1px_2px_rgba(0,0,0,0.05)]">
              <div className="flex items-center gap-2 text-xs font-mono uppercase tracking-wider text-muted mb-3">
                <Zap className="h-4 w-4 text-accent" />
                <span>Wake-on-Request Proxy</span>
              </div>
              <h2 className="text-lg font-semibold text-foreground">15-minute idle scale-to-zero</h2>
              <p className="mt-2 text-sm text-muted leading-relaxed">
                Inactive services scale down to zero tasks automatically and wake seamlessly on the
                next incoming HTTP request to <code className="font-mono text-foreground">/apps/&lt;project&gt;/</code>.
              </p>
            </div>

            <div className="md:col-span-7 rounded-lg border border-border bg-panel p-6 shadow-[0_1px_2px_rgba(0,0,0,0.05)]">
              <div className="flex items-center gap-2 text-xs font-mono uppercase tracking-wider text-muted mb-3">
                <ShieldCheck className="h-4 w-4 text-accent" />
                <span>Scoped Runtime Secrets & ECR Protection</span>
              </div>
              <h2 className="text-lg font-semibold text-foreground">
                Isolated per-project environment variables
              </h2>
              <p className="mt-2 text-sm text-muted leading-relaxed">
                Runtime variables are redacted on read and injected exclusively into the target
                project&apos;s ECS container. Active images are tagged and protected against ECR
                lifecycle eviction.
              </p>
            </div>
          </div>
        </section>
      </main>

      {/* Footer */}
      <footer className="border-t border-border bg-panel">
        <div className="max-w-5xl mx-auto px-6 py-6 flex flex-col sm:flex-row items-center justify-between gap-2 text-xs text-muted">
          <div className="flex items-center gap-2">
            <ShipyardLogo className="h-5 w-5" />
            <span>Shipyard Cloud — Single-Operator PaaS Control Plane</span>
          </div>
          <span>Built with Rust, Axum, PostgreSQL & AWS ECS</span>
        </div>
      </footer>
    </div>
  );
}
