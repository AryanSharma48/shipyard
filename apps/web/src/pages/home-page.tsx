import { useEffect, useRef, useState } from 'react';
import { Link } from '@tanstack/react-router';
import Lenis from 'lenis';
import 'lenis/dist/lenis.css';
import {
  Activity,
  ArrowRight,
  Box,
  Boxes,
  Braces,
  Check,
  ChevronDown,
  Cloud,
  Container,
  Cpu,
  Database,
  FileCode2,
  GitBranch,
  Globe,
  HardDrive,
  KeyRound,
  Layers,
  Lock,
  Network,
  Radio,
  RotateCcw,
  ScrollText,
  Server,
  ShieldCheck,
  Terminal,
  Webhook,
  Workflow,
  Zap,
  type LucideIcon,
} from 'lucide-react';
import { ShipyardLogo } from '@/components/common/shipyard-logo';
import { STACK_LOGOS, StackLogoLockup } from '@/components/landing/stack-logos';
import { ShowcaseArt } from '@/components/landing/showcase-art';
import { useAuthStore } from '@/lib/store/auth.store';
import './home-page.css';

const HERO_TARGETS = ['static frontends', 'backend APIs', 'full-stack apps', 'AI backends'] as const;

const HERO_LOGS: readonly (readonly string[])[] = [
  [
    '==> Build output detected: dist/ (412 files)',
    '==> Uploading to Cloudflare R2',
    '==> Edge route updated in Workers KV',
    '==> Frontend live, served 24/7',
  ],
  [
    '==> Detected Node runtime in backend/',
    '==> Building image in AWS CodeBuild',
    '==> Pushed sha256 digest to ECR',
    '==> ECS Fargate Spot healthy, traffic promoted',
  ],
  [
    '==> Frontend: static build to R2',
    '==> Backend: container build to ECR',
    '==> Routing /api/* to Fargate, / to R2',
    '==> One domain live, zero CORS setup',
  ],
  [
    '==> Found shipyard.eval.json (12 cases)',
    '==> LLM judge + RAG groundedness: 12/12 passed',
    '==> Eval gate passed, KV flips traffic',
    '==> Candidate promoted to live',
  ],
];

const TILES: readonly { name: string; kind: string; icon: LucideIcon }[] = [
  { name: 'Frontend', kind: 'Static on R2', icon: Globe },
  { name: 'Backend', kind: 'Fargate Spot', icon: Server },
  { name: 'Edge cache', kind: 'Cloudflare', icon: Zap },
  { name: 'GitHub App', kind: 'Auto deploys', icon: GitBranch },
  { name: 'Build', kind: 'CodeBuild + ECR', icon: Container },
  { name: 'Eval gate', kind: 'LLM judge', icon: ShieldCheck },
  { name: 'Env vars', kind: 'Per environment', icon: KeyRound },
  { name: 'Logs', kind: 'CloudWatch', icon: ScrollText },
  { name: 'Rollback', kind: 'Health-gated', icon: RotateCcw },
];

const MEGA_MENU: readonly { title: string; links: readonly [string, string][] }[] = [
  {
    title: 'Host',
    links: [
      ['Static frontends', 'Served from Cloudflare R2, 24/7'],
      ['Backend services', 'Containers on Fargate Spot'],
      ['Full-stack apps', 'One domain, / to R2, /api to Fargate'],
    ],
  },
  {
    title: 'Ship',
    links: [
      ['GitHub App', 'Deploy on push, private repos too'],
      ['Monorepo detection', 'Pick frontend and backend dirs'],
      ['Eval-gated rollouts', 'Failing evals never get traffic'],
    ],
  },
  {
    title: 'Run',
    links: [
      ['Scale to zero', 'Wake on first request'],
      ['Edge cache', 'Cache GET /api/* at the edge'],
      ['Auto rollback', 'Restore last healthy deploy'],
    ],
  },
  {
    title: 'Observe',
    links: [
      ['Build and runtime logs', 'Postgres plus CloudWatch'],
      ['Usage and traffic', 'Fargate hours, cache hit rate'],
      ['Access requests', 'Approve who can deploy'],
    ],
  },
];

const STEPS = [
  {
    title: 'Install the GitHub App',
    body: 'Sign in, grant access to the repos you want, and import a frontend, backend or monorepo.',
  },
  {
    title: 'Push your code',
    body: 'Every push triggers a signed webhook. Shipyard detects your runtime, builds and deploys it.',
  },
  {
    title: 'Shipyard does the rest',
    body: 'Edge routing, health checks, rollbacks, scale-to-zero and logs. All handled.',
  },
] as const;

const STACK_ICONS: readonly LucideIcon[] = [
  Braces, Container, FileCode2, Cloud, GitBranch, Database, Terminal, Boxes, Webhook, Cpu,
  Server, Globe, Layers, Box, Zap, Network, HardDrive, Radio,
];

const SHOWCASE: readonly {
  title: string;
  body: string;
  cta: string;
  art: 'route' | 'eval' | 'cache' | 'scale';
}[] = [
  {
    title: 'Full-stack apps under one domain',
    body: 'Cloudflare serves your SPA from R2 around the clock and proxies /api/* straight to your Fargate backend. No CORS setup, and the backend is pre-warmed on page load.',
    cta: 'Full-stack docs',
    art: 'route',
  },
  {
    title: 'Eval-gated rollouts for AI backends',
    body: 'Add shipyard.eval.json to your repo. LLM-as-a-judge rubrics and RAG groundedness checks run before promotion, so failing evals never get traffic.',
    cta: 'Eval docs',
    art: 'eval',
  },
  {
    title: 'Edge cache that saves compute hours',
    body: 'Unauthenticated GET /api/* responses are cached at the Cloudflare edge, cutting latency and Fargate seconds. Watch hit rate and error rate on your dashboard.',
    cta: 'Edge docs',
    art: 'cache',
  },
  {
    title: 'Scale to zero, wake on request',
    body: 'Idle backends stop paying for compute and wake on the next request. Track monthly Fargate hours, wake counts and active tasks per user.',
    cta: 'Usage docs',
    art: 'scale',
  },
];

const BUILDER_FEATURES: readonly { title: string; body: string; icon: LucideIcon; badge?: string }[] = [
  { title: 'Three project modes', body: 'Static, backend or full-stack. Pick one per project and Shipyard wires the right pipeline.', icon: Layers },
  { title: 'Monorepo aware', body: 'Inspect a repo, auto-suggest frontend and backend directories, or point at two separate repos.', icon: Boxes },
  { title: 'Zero-config builds', body: 'Node and Python detected automatically, or bring your own Dockerfile. Built in AWS CodeBuild.', icon: Container },
  { title: 'Immutable images', body: 'Every backend build lands in ECR as a sha256 digest, ready to roll forward or back.', icon: HardDrive },
  { title: 'Subdomain per project', body: 'Each project gets its own subdomain, routed at the edge through Workers KV.', icon: Globe },
  { title: 'Per-environment secrets', body: 'Set runtime variables per environment. They are redacted on read and injected only into your container.', icon: KeyRound },
  { title: 'Custom API prefix', body: 'Optionally strip /api so /api/users reaches /users on your backend.', icon: Workflow },
  { title: 'Static deploy history', body: 'Recent static releases are kept in R2 so you can always step back.', icon: GitBranch },
];

const SECURE_FEATURES: readonly { title: string; body: string; icon: LucideIcon }[] = [
  { title: 'GitHub App access', body: 'Short-lived installation tokens, scoped to the repos you choose. Private repos work out of the box.', icon: GitBranch },
  { title: 'Signed webhooks', body: 'Every push event is verified with HMAC-SHA256 before it can start a build.', icon: Webhook },
  { title: 'Approved access only', body: 'GitHub sign-in with an access request queue. Admins approve who can deploy.', icon: Lock },
  { title: 'Health-gated rollbacks', body: 'Backends are verified before promotion. A failed rollout restores the last healthy revision.', icon: RotateCcw },
  { title: 'Eval gate', body: 'AI backends must pass their eval suite before Cloudflare shifts traffic to the new version.', icon: ShieldCheck },
  { title: 'Usage limits', body: 'Monthly Fargate budgets per user keep surprise compute bills off the table.', icon: Activity },
];

export function HomePage() {
  const isAuthenticated = useAuthStore((s) => s.isAuthenticated);
  const [heroIdx, setHeroIdx] = useState(0);
  const [openMenu, setOpenMenu] = useState(false);
  const [scrolled, setScrolled] = useState(false);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const lenisRef = useRef<Lenis | null>(null);

  const primaryHref = isAuthenticated ? '/dashboard' : '/login';
  const primaryLabel = isAuthenticated ? 'Open Dashboard' : 'Start for free';

  // Rotating hero headline
  useEffect(() => {
    const id = window.setInterval(() => setHeroIdx((i) => (i + 1) % HERO_TARGETS.length), 4200);
    return () => window.clearInterval(id);
  }, []);

  // Scroll reveals
  useEffect(() => {
    const els = Array.from(rootRef.current?.querySelectorAll<HTMLElement>('.rd-rv') ?? []);
    if (typeof IntersectionObserver === 'undefined') {
      els.forEach((el) => el.classList.add('is-in'));
      return;
    }
    const io = new IntersectionObserver(
      (entries) => {
        for (const e of entries) {
          if (!e.isIntersecting) continue;
          e.target.classList.add('is-in');
          io.unobserve(e.target);
        }
      },
      { threshold: 0.15 },
    );
    els.forEach((el) => io.observe(el));
    return () => io.disconnect();
  }, []);

  // Smooth scroll, and nav state
  useEffect(() => {
    const reduced =
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(prefers-reduced-motion: reduce)').matches;

    const update = () => {
      setScrolled(window.scrollY > 8);
    };

    let lenis: Lenis | null = null;
    if (!reduced && typeof ResizeObserver !== 'undefined') {
      lenis = new Lenis({ autoRaf: true, lerp: 0.09, smoothWheel: true, anchors: true });
      lenisRef.current = lenis;
      lenis.on('scroll', update);
    }
    update();
    window.addEventListener('scroll', update, { passive: true });
    window.addEventListener('resize', update, { passive: true });
    return () => {
      window.removeEventListener('scroll', update);
      window.removeEventListener('resize', update);
      lenis?.destroy();
      lenisRef.current = null;
    };
  }, []);

  const handleAnchorClick = (e: React.MouseEvent<HTMLAnchorElement>, selector: string) => {
    e.preventDefault();
    setOpenMenu(false);
    const target = document.querySelector<HTMLElement>(selector);
    if (!target) return;
    if (lenisRef.current) lenisRef.current.scrollTo(target, { duration: 1.1 });
    else target.scrollIntoView?.({ behavior: 'smooth' });
  };

  return (
    <div className="rd-page" ref={rootRef}>
      {/* Nav */}
      <header className={`rd-nav ${scrolled ? 'is-scrolled' : ''}`}>
        <div className="rd-nav-inner">
          <Link to="/" className="rd-brand">
            <ShipyardLogo variant="mark" className="rd-brand-mark" />
            <span>Shipyard</span>
          </Link>
          <nav className="rd-nav-links" aria-label="Primary navigation">
            <div
              className="rd-nav-item"
              onMouseEnter={() => setOpenMenu(true)}
              onMouseLeave={() => setOpenMenu(false)}
            >
              <button
                type="button"
                className={`rd-nav-link ${openMenu ? 'is-open' : ''}`}
                aria-expanded={openMenu}
                onClick={() => setOpenMenu((o) => !o)}
              >
                Product <ChevronDown size={12} />
              </button>
            </div>
            <a href="#architecture" className="rd-nav-link" onClick={(e) => handleAnchorClick(e, '#architecture')}>
              Platform
            </a>
            <a href="#security" className="rd-nav-link" onClick={(e) => handleAnchorClick(e, '#security')}>
              Security
            </a>
            <a
              href="https://github.com/aryansharma48/shipyard"
              target="_blank"
              rel="noreferrer"
              className="rd-nav-link"
            >
              Docs
            </a>
          </nav>
          <div className="rd-nav-actions">
            <a
              href="https://github.com/aryansharma48/shipyard"
              target="_blank"
              rel="noreferrer"
              className="rd-btn rd-btn--outline rd-hide-sm"
            >
              <GitBranch size={13} /> Star on GitHub
            </a>
            <Link to={primaryHref} className="rd-btn rd-btn--solid">
              {isAuthenticated ? 'Dashboard' : 'Sign In'}
            </Link>
          </div>
        </div>
        <div
          className={`rd-mega ${openMenu ? 'is-open' : ''}`}
          onMouseEnter={() => setOpenMenu(true)}
          onMouseLeave={() => setOpenMenu(false)}
        >
          <div className="rd-mega-grid">
            {MEGA_MENU.map((col) => (
              <div key={col.title}>
                <div className="rd-mega-title">{col.title}</div>
                {col.links.map(([name, desc]) => (
                  <a key={name} href="#architecture" className="rd-mega-link" onClick={(e) => handleAnchorClick(e, '#architecture')}>
                    <strong>{name}</strong>
                    <span>{desc}</span>
                  </a>
                ))}
              </div>
            ))}
          </div>
        </div>
      </header>

      <main>
        {/* Hero */}
        <section className="rd-hero">
          <div className="rd-grid-bg" aria-hidden="true" />
          <h1 className="rd-hero-title">
            <span className="rd-hero-line">Your fastest path to production</span>
            <span className="rd-hero-line rd-hero-swap">
              for{' '}
              <span className="rd-swap-mask">
                <span key={heroIdx} aria-label={HERO_TARGETS[heroIdx]}>
                  {Array.from(HERO_TARGETS[heroIdx]).map((ch, i) => (
                    <span
                      key={i}
                      aria-hidden="true"
                      className="rd-swap-ch"
                      style={{ ['--i' as string]: i }}
                    >
                      {ch === ' ' ? '\u00a0' : ch}
                    </span>
                  ))}
                </span>
              </span>
            </span>
          </h1>
          <p className="rd-hero-sub">
            Deploy static sites, backends and full-stack apps from GitHub. Frontends run 24/7 on the edge, backends scale to zero.
          </p>
          <div className="rd-hero-cta">
            <Link to={primaryHref} className="rd-btn rd-btn--solid rd-btn--lg">
              {primaryLabel} <ArrowRight size={13} />
            </Link>
            <a href="#architecture" className="rd-btn rd-btn--outline rd-btn--lg" onClick={(e) => handleAnchorClick(e, '#architecture')}>
              See how it works
            </a>
            <a href="#cta" className="rd-link-muted" onClick={(e) => handleAnchorClick(e, '#cta')}>
              Talk to us
            </a>
          </div>

          <div className="rd-console rd-rv">
            <div className="rd-console-glow" aria-hidden="true" />
            <div className="rd-console-body">
              <div className="rd-console-crumb">
                <span>Acme</span> <span className="rd-dim">/</span> <span>Production</span>
              </div>
              <div className="rd-console-split">
                <div className="rd-tiles">
                  {TILES.map((t, i) => {
                    const Icon = t.icon;
                    return (
                      <div key={t.name} className="rd-tile" style={{ animationDelay: `${i * 0.18}s` }}>
                        <Icon size={13} className="rd-tile-icon" />
                        <div>
                          <div className="rd-tile-name">{t.name}</div>
                          <div className="rd-tile-kind">{t.kind}</div>
                        </div>
                        <span className="rd-live" style={{ animationDelay: `${0.8 + i * 0.35}s` }}>
                          Live
                        </span>
                      </div>
                    );
                  })}
                </div>
                <div className="rd-log" key={heroIdx}>
                  <div className="rd-log-head">
                    <span>deploy c38f0a2</span>
                    <span className="rd-log-status">Live</span>
                  </div>
                  {HERO_LOGS[heroIdx].map((line, i) => (
                    <div key={line} className="rd-log-line" style={{ animationDelay: `${0.3 + i * 0.7}s` }}>
                      {line}
                    </div>
                  ))}
                  <div className="rd-log-bar">
                    <span />
                  </div>
                </div>
              </div>
            </div>
          </div>
        </section>

        {/* Built on */}
        <section className="rd-trusted rd-rv">
          <div className="rd-trusted-head">
            <span>Powered by Rust, AWS and Cloudflare</span>
            <a href="https://github.com/aryansharma48/shipyard" target="_blank" rel="noreferrer">
              View source <ArrowRight size={11} />
            </a>
          </div>
          <div className="rd-trusted-row">
            {STACK_LOGOS.map((logo) => (
              <div key={logo.id} className="rd-trusted-logo">
                <StackLogoLockup logo={logo} />
              </div>
            ))}
          </div>
        </section>

        {/* Click, click, done */}
        <section className="rd-section rd-steps">
          <h2 className="rd-h2 rd-rv">Click, click, done.</h2>
          <div className="rd-steps-grid">
            {STEPS.map((s, i) => (
              <div key={s.title} className="rd-step rd-rv" style={{ transitionDelay: `${i * 110}ms` }}>
                <span className="rd-step-num">{i + 1}</span>
                <h3>{s.title}</h3>
                <p>{s.body}</p>
                <div className="rd-step-art" aria-hidden="true">
                  {i === 0 && (
                    <>
                      <div className="rd-art-row">+ Import from GitHub</div>
                      <div className="rd-art-row">Static frontend</div>
                      <div className="rd-art-row is-hot">Full-stack app</div>
                      <div className="rd-art-row">Backend service</div>
                    </>
                  )}
                  {i === 1 && (
                    <>
                      <div className="rd-art-row">Frontend dir · apps/web</div>
                      <div className="rd-art-row">Backend dir · apps/api</div>
                      <div className="rd-art-row">Webhook · push to main</div>
                      <div className="rd-art-row rd-mono">✓ Signature verified</div>
                    </>
                  )}
                  {i === 2 && (
                    <>
                      <div className="rd-art-row"><Check size={11} className="rd-ok" /> Frontend live on R2</div>
                      <div className="rd-art-row"><Check size={11} className="rd-ok" /> Backend healthy on Fargate</div>
                      <div className="rd-art-row"><Check size={11} className="rd-ok" /> Edge route updated</div>
                    </>
                  )}
                </div>
              </div>
            ))}
          </div>
        </section>

        {/* Whatever your stack */}
        <section className="rd-stack rd-rv">
          <div className="rd-stack-copy">
            <h2 className="rd-h2 rd-h2--sm">Static, backend or full-stack, it ships the same way</h2>
            <a href="#architecture" className="rd-btn rd-btn--solid" onClick={(e) => handleAnchorClick(e, '#architecture')}>
              View platform <ArrowRight size={12} />
            </a>
          </div>
          <div className="rd-stack-rail" aria-hidden="true">
            <div className="rd-stack-track">
              {[0, 1].map((c) =>
                STACK_ICONS.map((Icon, i) => (
                  <span key={`${c}-${i}`} className="rd-stack-icon">
                    <Icon size={20} />
                  </span>
                )),
              )}
            </div>
          </div>
        </section>

        {/* Zero ops showcase */}
        <section id="architecture" className="rd-section">
          <h2 className="rd-h2 rd-rv">Frontend, backend and AI workloads with zero ops</h2>
          <div className="rd-showcase">
            {SHOWCASE.map((c) => (
              <article key={c.title} className="rd-card rd-rv">
                <h3>{c.title}</h3>
                <p>{c.body}</p>
                <a href="#architecture" className="rd-card-link" onClick={(e) => handleAnchorClick(e, '#architecture')}>
                  {c.cta} <ArrowRight size={11} />
                </a>
                <div className="rd-card-art" aria-hidden="true">
                  <ShowcaseArt kind={c.art} />
                </div>
              </article>
            ))}
          </div>
        </section>

        {/* Builders */}
        <section className="rd-section">
          <h2 className="rd-h2 rd-h2--grad rd-rv">Everything you need to ship, built in</h2>
          <p className="rd-lead rd-rv">One control plane for builds, routing, secrets and rollouts.</p>
          <div className="rd-feat-grid rd-feat-grid--4">
            {BUILDER_FEATURES.map((f, i) => {
              const Icon = f.icon;
              return (
                <div key={f.title} className="rd-feat rd-rv" style={{ transitionDelay: `${(i % 4) * 80}ms` }}>
                  <Icon size={16} className="rd-feat-icon" />
                  <h3>
                    {f.title}
                    {f.badge ? <em>{f.badge}</em> : null}
                  </h3>
                  <p>{f.body}</p>
                </div>
              );
            })}
          </div>
        </section>

        {/* Security */}
        <section id="security" className="rd-section">
          <h2 className="rd-h2 rd-rv">Secure and resilient by default</h2>
          <p className="rd-lead rd-rv">Safe deploys without the babysitting.</p>
          <div className="rd-feat-grid rd-feat-grid--3">
            {SECURE_FEATURES.map((f, i) => {
              const Icon = f.icon;
              return (
                <div key={f.title} className="rd-feat rd-rv" style={{ transitionDelay: `${(i % 3) * 80}ms` }}>
                  <Icon size={16} className="rd-feat-icon" />
                  <h3>{f.title}</h3>
                  <p>{f.body}</p>
                </div>
              );
            })}
          </div>
          <div className="rd-pills rd-rv">
            <Link to={primaryHref} className="rd-btn rd-btn--solid">
              Console <ArrowRight size={12} />
            </Link>
            <a href="https://github.com/aryansharma48/shipyard" target="_blank" rel="noreferrer" className="rd-btn rd-btn--outline">
              Source on GitHub
            </a>
          </div>
        </section>

        {/* CTA */}
        <section id="cta" className="rd-cta">
          <div className="rd-cta-glow" aria-hidden="true" />
          <div className="rd-cta-copy rd-rv">
            <h2 className="rd-h2">Start building with Shipyard</h2>
            <p>Zero ops, zero surprises.</p>
            <Link to={primaryHref} className="rd-btn rd-btn--solid rd-btn--lg">
              Deploy your app for free <ArrowRight size={13} />
            </Link>
          </div>
        </section>
      </main>

      {/* Footer */}
      <footer className="st-footer">
        <span>© 2026 Shipyard</span>
        <div className="st-footer-links">
          <a href="https://github.com/aryansharma48/shipyard" target="_blank" rel="noreferrer">
            GitHub
          </a>
          <span aria-hidden="true">·</span>
          <a href="#architecture" onClick={(e) => handleAnchorClick(e, '#architecture')}>
            Architecture
          </a>
          <span aria-hidden="true">·</span>
          <Link to={primaryHref}>Console</Link>
        </div>
      </footer>
    </div>
  );
}
