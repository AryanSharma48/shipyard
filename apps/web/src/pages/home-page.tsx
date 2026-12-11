import { useEffect, useRef, useState } from 'react';
import { Link, useNavigate } from '@tanstack/react-router';
import Lenis from 'lenis';
import 'lenis/dist/lenis.css';
import {
  Activity,
  Box,
  Cpu,
  FileCode2,
  GitBranch,
  KeyRound,
  Layers,
  Lock,
  Radio,
  RotateCcw,
  ScrollText,
  Server,
  ShieldCheck,
  Terminal,
  Workflow,
  Zap,
  type LucideIcon,
} from 'lucide-react';
import { ShipyardLogo } from '@/components/common/shipyard-logo';
import { SKY_TEAR_ASSETS } from '@/components/landing/sky-tear-assets';
import { SkyTearCanvas } from '@/components/landing/sky-tear-canvas';
import { STACK_LOGOS, StackLogoLockup } from '@/components/landing/stack-logos';
import { useAuthStore } from '@/lib/store/auth.store';
import './home-page.css';

interface FeatureItem {
  label: string;
  description: string;
  icon: LucideIcon;
}

interface FeatureTab {
  id: string;
  label: string;
  heading: string;
  paragraph: string;
  items: readonly [FeatureItem, FeatureItem, FeatureItem, FeatureItem];
}

const FEATURE_TABS: readonly FeatureTab[] = [
  {
    id: 'builds',
    label: 'Builds',
    heading: 'Zero-config container builds',
    paragraph:
      'Push to GitHub and Shipyard inspects your root or monorepo directory, synthesizing hardened containers inside isolated AWS CodeBuild.',
    items: [
      { label: 'CodeBuild', description: 'Isolated container builds', icon: Box },
      { label: 'Node & Python', description: 'Auto-detected runtimes', icon: Cpu },
      { label: 'Dockerfile', description: 'Custom repo passthrough', icon: FileCode2 },
      { label: 'ECR Digests', description: 'Immutable sha256 images', icon: Layers },
    ],
  },
  {
    id: 'rollouts',
    label: 'Rollouts',
    heading: 'Health-gated automatic rollbacks',
    paragraph:
      'Every Fargate Spot task passes HTTP health verification before promotion, automatically restoring the last healthy revision on failure.',
    items: [
      { label: 'Health Gates', description: 'Verified before promotion', icon: ShieldCheck },
      { label: 'Auto Rollback', description: 'Restores prior revision', icon: RotateCcw },
      { label: 'Fargate Spot', description: 'Serverless ECS runtime', icon: Server },
      { label: 'State Machine', description: 'Durable release history', icon: Workflow },
    ],
  },
  {
    id: 'proxy',
    label: 'Proxy',
    heading: 'Idle scale-to-zero and instant wake',
    paragraph:
      'Inactive services scale down to zero containers after 15 minutes and wake seamlessly on the next incoming HTTP request.',
    items: [
      { label: 'Wake Proxy', description: 'Routes /apps/<project>/', icon: Zap },
      { label: 'Idle Reaper', description: '15-min scale-to-zero', icon: Activity },
      { label: 'SQS & DLQ', description: 'Crash-safe job queue', icon: Radio },
      { label: 'Webhook Guard', description: 'HMAC-SHA256 verified', icon: GitBranch },
    ],
  },
  {
    id: 'secrets',
    label: 'Secrets',
    heading: 'Scoped runtime secrets and logs',
    paragraph:
      'Environment variables stay redacted on read, inject only into the target container, and pair PostgreSQL build logs with CloudWatch.',
    items: [
      { label: 'Env Isolation', description: 'Redacted on API read', icon: KeyRound },
      { label: 'Build Logs', description: 'Persisted in PostgreSQL', icon: ScrollText },
      { label: 'CloudWatch', description: 'Live container stdout', icon: Terminal },
      { label: 'Tag Guard', description: 'Protected active images', icon: Lock },
    ],
  },
];

interface ParsedRepo {
  owner: string;
  repo: string;
}

/**
 * Parses the same repository shapes the backend accepts in `parse_github_owner_repo`:
 * `https://github.com/owner/repo`, `git@github.com:owner/repo`, or bare `owner/repo`.
 */
function parseRepoInput(raw: string): ParsedRepo | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;

  let candidate = trimmed.replace(/\/+$/, '').replace(/\.git$/i, '');
  const prefixes = ['https://github.com/', 'http://github.com/', 'git@github.com:'];
  const matched = prefixes.find((prefix) => candidate.toLowerCase().startsWith(prefix));

  if (matched) {
    candidate = candidate.slice(matched.length);
  } else if (candidate.includes('://') || candidate.includes(':')) {
    return null;
  }

  const segments = candidate.split('/').filter(Boolean);
  if (segments.length !== 2) return null;

  const [owner, repo] = segments;
  const isValidSegment = (value: string) =>
    value !== '.' && value !== '..' && /^[A-Za-z0-9._-]+$/.test(value);

  if (!isValidSegment(owner) || !isValidSegment(repo)) return null;

  return { owner, repo };
}

export function HomePage() {
  const navigate = useNavigate();
  const isAuthenticated = useAuthStore((s) => s.isAuthenticated);
  const [menuOpen, setMenuOpen] = useState(false);
  const [hintHidden, setHintHidden] = useState(false);

  const [activeTab, setActiveTab] = useState(0);
  const [displayTab, setDisplayTab] = useState(0);
  const [isSwapping, setIsSwapping] = useState(false);

  const [introRevealed, setIntroRevealed] = useState(false);
  const [featuresRevealed, setFeaturesRevealed] = useState(false);
  const [nightRevealed, setNightRevealed] = useState(false);

  const [visualTilt, setVisualTilt] = useState({ x: 0, y: 0 });

  const [repoValue, setRepoValue] = useState('');
  const [repoSubmitted, setRepoSubmitted] = useState<ParsedRepo | null>(null);
  const [repoError, setRepoError] = useState<string | null>(null);

  const introRef = useRef<HTMLDivElement | null>(null);
  const featuresTrackRef = useRef<HTMLElement | null>(null);
  const featuresStickyRef = useRef<HTMLDivElement | null>(null);
  const nightRef = useRef<HTMLElement | null>(null);
  const swapTimerRef = useRef<number | null>(null);
  const activeTabRef = useRef(0);
  const lenisRef = useRef<Lenis | null>(null);

  // Scroll-triggered reveals
  useEffect(() => {
    if (typeof IntersectionObserver === 'undefined') {
      setIntroRevealed(true);
      setFeaturesRevealed(true);
      setNightRevealed(true);
      return;
    }

    const observer = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          if (!entry.isIntersecting) continue;
          if (entry.target === introRef.current) setIntroRevealed(true);
          if (entry.target === featuresStickyRef.current) setFeaturesRevealed(true);
          if (entry.target === nightRef.current) setNightRevealed(true);
          observer.unobserve(entry.target);
        }
      },
      { threshold: 0.14 },
    );

    if (introRef.current) observer.observe(introRef.current);
    if (featuresStickyRef.current) observer.observe(featuresStickyRef.current);
    if (nightRef.current) observer.observe(nightRef.current);

    return () => observer.disconnect();
  }, []);

  // Smooth blurred text swap on tab change
  useEffect(() => {
    if (activeTab === displayTab) return;
    setIsSwapping(true);
    if (swapTimerRef.current !== null) window.clearTimeout(swapTimerRef.current);
    swapTimerRef.current = window.setTimeout(() => {
      setDisplayTab(activeTab);
      setIsSwapping(false);
    }, 220);

    return () => {
      if (swapTimerRef.current !== null) window.clearTimeout(swapTimerRef.current);
    };
  }, [activeTab, displayTab]);

  // Smooth Lenis scrolling + scroll-driven sticky section locking & tab stepping
  useEffect(() => {
    const reduced =
      typeof window !== 'undefined' &&
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    if (reduced) return;

    let rafId = 0;

    const updateFromScroll = () => {
      rafId = 0;
      const track = featuresTrackRef.current;
      if (!track) return;

      const scrollable = track.offsetHeight - window.innerHeight;
      if (scrollable <= 40) return;

      const rect = track.getBoundingClientRect();
      const rawProgress = -rect.top / scrollable;
      const progress = Math.max(0, Math.min(1, rawProgress));

      const scaled = progress * FEATURE_TABS.length;
      const nextTab = Math.min(FEATURE_TABS.length - 1, Math.floor(scaled));

      if (nextTab !== activeTabRef.current) {
        activeTabRef.current = nextTab;
        setActiveTab(nextTab);
      }
    };

    const onScrollOrResize = () => {
      if (!rafId) {
        rafId = window.requestAnimationFrame(updateFromScroll);
      }
    };

    let lenis: Lenis | null = null;
    if (typeof ResizeObserver !== 'undefined') {
      lenis = new Lenis({
        autoRaf: true,
        lerp: 0.085,
        wheelMultiplier: 0.9,
        smoothWheel: true,
        anchors: true,
      });
      lenisRef.current = lenis;
      lenis.on('scroll', onScrollOrResize);
    }

    updateFromScroll();
    window.addEventListener('scroll', onScrollOrResize, { passive: true });
    window.addEventListener('resize', onScrollOrResize, { passive: true });

    return () => {
      if (rafId) window.cancelAnimationFrame(rafId);
      window.removeEventListener('scroll', onScrollOrResize);
      window.removeEventListener('resize', onScrollOrResize);
      if (lenis) {
        lenis.destroy();
        lenisRef.current = null;
      }
    };
  }, []);

  const handleTabClick = (idx: number) => {
    activeTabRef.current = idx;
    setActiveTab(idx);

    const track = featuresTrackRef.current;
    if (!track) return;
    const scrollable = track.offsetHeight - window.innerHeight;
    if (scrollable > 40) {
      const trackTopDoc = window.scrollY + track.getBoundingClientRect().top;
      const targetY = trackTopDoc + ((idx + 0.08) / FEATURE_TABS.length) * scrollable;
      if (lenisRef.current) {
        lenisRef.current.scrollTo(targetY, { duration: 0.9 });
      } else {
        window.scrollTo?.({ top: targetY, behavior: 'smooth' });
      }
    }
  };

  const handleAnchorClick = (e: React.MouseEvent<HTMLAnchorElement>, selector: string) => {
    e.preventDefault();
    setMenuOpen(false);
    const target = document.querySelector<HTMLElement>(selector);
    if (!target) return;
    if (lenisRef.current) {
      lenisRef.current.scrollTo(target, { duration: 1.15 });
    } else {
      target.scrollIntoView?.({ behavior: 'smooth' });
    }
  };

  const handleRepoSubmit = (e: React.FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const parsed = parseRepoInput(repoValue);
    if (!parsed) {
      setRepoSubmitted(null);
      setRepoError('Enter a GitHub repository, like github.com/owner/repo.');
      return;
    }
    setRepoError(null);
    setRepoSubmitted(parsed);
    const canonicalRepoUrl = `https://github.com/${parsed.owner}/${parsed.repo}`;
    navigate({
      to: isAuthenticated ? '/projects/new' : '/login',
      search: { repo_url: canonicalRepoUrl },
    });
  };

  const handleVisualMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    const nx = ((e.clientX - rect.left) / rect.width) * 2 - 1;
    const ny = ((e.clientY - rect.top) / rect.height) * 2 - 1;
    setVisualTilt({ x: nx, y: ny });
  };

  const primaryHref = isAuthenticated ? '/dashboard' : '/login';
  const primaryLabel = isAuthenticated ? 'Open Dashboard' : 'Deploy Now';

  return (
    <div className="st-page">
      <div className="st-sheet">
        {/* Hero */}
        <section
          className="st-hero"
          style={{ backgroundImage: `url(${SKY_TEAR_ASSETS.skyPlaceholder})` }}
        >
          <SkyTearCanvas
            mode="hero"
            showHand={false}
            className="st-canvas"
            onFirstMove={() => setHintHidden(true)}
          />

          <header className="st-nav">
            <div className="st-nav-box">
              <Link to="/" className="st-brand">
                <ShipyardLogo variant="mark" className="st-brand-mark" />
                <span className="st-brand-word">Shipyard</span>
              </Link>

              <button
                type="button"
                className="st-menu-btn"
                aria-label="Toggle navigation menu"
                aria-expanded={menuOpen}
                onClick={() => setMenuOpen((o) => !o)}
              >
                <span className="st-menu-line" />
                <span className="st-menu-line" />
              </button>

              {menuOpen ? (
                <nav className="st-menu-drawer" aria-label="Primary navigation">
                  <a
                    href="#architecture"
                    className="st-menu-item"
                    onClick={(e) => handleAnchorClick(e, '#architecture')}
                  >
                    <span>Platform Architecture</span>
                    <span>01</span>
                  </a>
                  <a
                    href="#night-cta"
                    className="st-menu-item"
                    onClick={(e) => handleAnchorClick(e, '#night-cta')}
                  >
                    <span>Production Pipeline</span>
                    <span>02</span>
                  </a>
                  <a
                    href="https://github.com/aryansharma48/shipyard"
                    target="_blank"
                    rel="noreferrer"
                    className="st-menu-item"
                    onClick={() => setMenuOpen(false)}
                  >
                    <span>GitHub Repository</span>
                    <span>↗</span>
                  </a>
                  <Link
                    to={primaryHref}
                    className="st-menu-item"
                    onClick={() => setMenuOpen(false)}
                  >
                    <span>{isAuthenticated ? 'Console Dashboard' : 'Sign In'}</span>
                    <span>→</span>
                  </Link>
                </nav>
              ) : null}
            </div>

            <div className="st-nav-actions">
              <Link to={primaryHref} className="st-signin-link">
                {isAuthenticated ? 'Dashboard' : 'Sign In'}
              </Link>
              <Link to={primaryHref} className="st-cta-btn">
                {primaryLabel}
              </Link>
            </div>
          </header>

          <div className={`st-tear-hint ${hintHidden ? 'is-hidden' : ''}`} aria-hidden="true">
            Move to tear the sky
          </div>
        </section>

        {/* Intro & Logo Strip */}
        <section className="st-intro">
          <div className="st-intro-sticky">
            <div
              ref={introRef}
              className={introRevealed ? 'is-revealed' : ''}
            >
              <div className="st-intro-row">
                <span className="st-fade-line st-fade-line--left" aria-hidden="true" />
                <div className="st-badge">
                  <span className="st-badge-text">Powered by Rust, AWS and the love of building</span>
                </div>
                <span className="st-fade-line st-fade-line--right" aria-hidden="true" />
              </div>

              <h1 className="st-serif-display st-intro-headline">
                <span className="st-line-mask">
                  <span className="st-line-inner">Deploy From GitHub</span>
                </span>
                <span className="st-line-mask">
                  <span className="st-line-inner">to AWS in Seconds</span>
                </span>
              </h1>
            </div>

            <div className="st-deploy-strip">
              <form className="st-deploy-form" onSubmit={handleRepoSubmit} noValidate>
                <label className="sr-only" htmlFor="st-repo-input">
                  GitHub repository to deploy
                </label>

                <div className="st-deploy-row">
                  <div className={repoValue ? 'st-deploy-field has-value' : 'st-deploy-field'}>
                    <span className="st-deploy-prefix" aria-hidden="true">
                      github.com/
                    </span>
                    <input
                      id="st-repo-input"
                      className="st-deploy-input"
                      type="text"
                      name="repo"
                      autoComplete="off"
                      spellCheck={false}
                      placeholder="owner/repo"
                      value={repoValue}
                      aria-invalid={repoError ? true : undefined}
                      aria-describedby={repoError ? 'st-repo-error' : undefined}
                      onChange={(e) => {
                        setRepoValue(e.target.value);
                        if (repoError) setRepoError(null);
                      }}
                    />
                  </div>

                  <button type="submit" className="st-deploy-submit">
                    Deploy Now
                  </button>
                </div>

                {repoError ? (
                  <p className="st-deploy-error" id="st-repo-error" role="alert">
                    {repoError}
                  </p>
                ) : null}
              </form>

              <div className="st-deploy-result" aria-live="polite">
                {repoSubmitted ? (
                  <Link
                    to={isAuthenticated ? '/projects/new' : '/login'}
                    search={{
                      repo_url: `https://github.com/${repoSubmitted.owner}/${repoSubmitted.repo}`,
                    }}
                    className="st-deploy-result-link"
                  >
                    {isAuthenticated ? 'Continue to New Project' : 'Sign in to deploy'} →
                  </Link>
                ) : null}
              </div>
            </div>

            <div className="st-marquee" aria-label="Core infrastructure stack">
              <div className="st-marquee-track">
                {[0, 1, 2].map((copyIdx) =>
                  STACK_LOGOS.map((logo) => (
                    <div
                      key={`${copyIdx}-${logo.id}`}
                      className="st-logo-cell"
                      aria-hidden={copyIdx > 0 ? true : undefined}
                    >
                      <StackLogoLockup logo={logo} />
                    </div>
                  )),
                )}
              </div>
            </div>
          </div>
        </section>

        {/* Features (Scroll-Pinned Sticky Track) */}
        <section
          id="architecture"
          ref={featuresTrackRef}
          className={`st-features-track ${featuresRevealed ? 'is-revealed' : ''}`}
        >
          <div ref={featuresStickyRef} className="st-features-sticky">
            <div className="st-features-grid">
              <div className="st-features-left">
                <div
                  className="st-tabbar st-reveal st-reveal--1"
                  role="tablist"
                  aria-label="Shipyard capabilities"
                >
                  <div
                    className="st-tab-slab"
                    style={{ transform: `translateX(${activeTab * 100}%)` }}
                    aria-hidden="true"
                  />
                  {FEATURE_TABS.map((tab, idx) => {
                    const isActive = idx === activeTab;
                    return (
                      <button
                        key={tab.id}
                        type="button"
                        role="tab"
                        aria-selected={isActive}
                        className={`st-tab ${isActive ? 'is-active' : ''}`}
                        onClick={() => handleTabClick(idx)}
                      >
                        <span>{tab.label}</span>
                      </button>
                    );
                  })}
                </div>

              <div className="st-feature-copy-stack st-reveal st-reveal--2">
                {FEATURE_TABS.map((tab, idx) => {
                  const isPanelActive = idx === displayTab && !isSwapping;
                  return (
                    <div
                      key={tab.id}
                      aria-hidden={idx !== displayTab}
                      className={`st-feature-copy ${isPanelActive ? 'is-active' : ''}`}
                    >
                      <h2 className="st-serif-display st-feature-heading">{tab.heading}</h2>
                      <p className="st-feature-desc">{tab.paragraph}</p>
                    </div>
                  );
                })}
              </div>

              <div className="st-feature-items-stack st-reveal st-reveal--3">
                {FEATURE_TABS.map((tab, idx) => {
                  const isPanelActive = idx === displayTab && !isSwapping;
                  return (
                    <div
                      key={tab.id}
                      aria-hidden={idx !== displayTab}
                      className={`st-feature-items ${isPanelActive ? 'is-active' : ''}`}
                    >
                      {tab.items.map((item) => {
                        const Icon = item.icon;
                        return (
                          <div key={item.label} className="st-feature-item">
                            <Icon className="st-feature-icon" aria-hidden="true" />
                            <div className="st-feature-item-title">{item.label}</div>
                            <div className="st-feature-item-desc">{item.description}</div>
                          </div>
                        );
                      })}
                    </div>
                  );
                })}
              </div>
            </div>

              <div
                className="st-visual-wrap st-reveal st-reveal--4"
                onPointerMove={handleVisualMove}
                onPointerLeave={() => setVisualTilt({ x: 0, y: 0 })}
              >
                <img
                  src={SKY_TEAR_ASSETS.statues}
                  alt="Classical sandstone statues beneath a cloudy sky"
                  crossOrigin="anonymous"
                  className="st-statues-img"
                  style={{
                    transform: `translate3d(${(-visualTilt.x * 8).toFixed(2)}px, ${(-visualTilt.y * 8).toFixed(2)}px, 0) scale(1.18)`,
                  }}
                />
              </div>
            </div>
          </div>
        </section>

        {/* Night Band */}
        <section
          id="night-cta"
          ref={nightRef}
          className={`st-night ${nightRevealed ? 'is-revealed' : ''}`}
          style={{ backgroundImage: `url(${SKY_TEAR_ASSETS.skyPlaceholder})` }}
        >
          <SkyTearCanvas mode="night" className="st-canvas" />

          <div className="st-night-overlay">
            <h2 className="st-serif-display st-night-headline">
              <span className="st-line-mask">
                <span className="st-line-inner">Push Code Into</span>
              </span>
              <span className="st-line-mask">
                <span className="st-line-inner">Production</span>
              </span>
            </h2>

            <div className="st-night-bottom">
              <p className="st-night-desc">
                Every webhook, container build, and rollback in one control plane, so every deploy stays predictable.
              </p>
              <Link to={primaryHref} className="st-night-btn">
                {primaryLabel}
              </Link>
            </div>
          </div>
        </section>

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
    </div>
  );
}
