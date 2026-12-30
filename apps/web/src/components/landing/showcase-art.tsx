/** Product illustrations for the four landing showcase cards (pure markup, animated with CSS). */

function RouteArt() {
  return (
    <div className="ra ra-route">
      <div className="ra-panel ra-browser">
        <div className="ra-urlbar">
          <i /> <i /> <i />
          <span>myapp.shipyard.site</span>
        </div>
        <div className="ra-page">
          <b />
          <b />
          <b />
        </div>
      </div>
      <div className="ra-lane ra-lane--a">
        <code>GET /</code>
        <span className="ra-wire">
          <u />
        </span>
      </div>
      <div className="ra-lane ra-lane--b">
        <code>GET /api/users</code>
        <span className="ra-wire">
          <u />
        </span>
      </div>
      <div className="ra-panel ra-target ra-target--a">
        <strong>Cloudflare R2</strong>
        <span>Static SPA · served 24/7</span>
      </div>
      <div className="ra-panel ra-target ra-target--b">
        <strong>AWS Fargate</strong>
        <span>Backend API · pre-warmed</span>
      </div>
      <div className="ra-edge-tag">Cloudflare edge · Workers KV route</div>
    </div>
  );
}

const EVAL_ROWS: readonly [string, string][] = [
  ['LLM judge · answer quality', '0.91'],
  ['RAG groundedness · citations', '0.88'],
  ['Refuses unsafe prompt', 'pass'],
  ['Matches JSON schema', 'pass'],
];

function EvalArt() {
  return (
    <div className="ra ra-eval">
      <div className="ra-panel ra-evalbox">
        <div className="ra-evalhead">
          <code>shipyard.eval.json</code>
          <span>12 / 12 passed</span>
        </div>
        {EVAL_ROWS.map(([name, score], i) => (
          <div key={name} className="ra-evalrow" style={{ animationDelay: `${0.4 + i * 0.5}s` }}>
            <span className="ra-tick">✓</span>
            <span>{name}</span>
            <code>{score}</code>
          </div>
        ))}
        <div className="ra-meter">
          <span />
        </div>
      </div>
      <div className="ra-panel ra-verdict">
        <div className="ra-verdict-row is-live">
          <em /> v13 <span>live, 100% traffic</span>
        </div>
        <div className="ra-verdict-row is-blocked">
          <em /> v14 <span>blocked, 83% pass rate</span>
        </div>
      </div>
    </div>
  );
}

const CACHE_ROWS: readonly [string, string, string, string][] = [
  ['18:58:02', '/api/products', 'HIT', '9 ms'],
  ['18:58:03', '/api/products', 'HIT', '8 ms'],
  ['18:58:04', '/api/search?q=ship', 'MISS', '184 ms'],
  ['18:58:05', '/api/products', 'HIT', '9 ms'],
  ['18:58:06', '/api/feed', 'HIT', '11 ms'],
];

function CacheArt() {
  return (
    <div className="ra ra-cache">
      <div className="ra-panel ra-reqlog">
        <div className="ra-reqhead">
          <span>Edge requests</span>
          <span>GET · unauthenticated</span>
        </div>
        {CACHE_ROWS.map(([t, path, state, ms], i) => (
          <div key={i} className="ra-reqrow" style={{ animationDelay: `${i * 0.45}s` }}>
            <code>{t}</code>
            <code className="ra-path">{path}</code>
            <b className={state === 'HIT' ? 'is-hit' : 'is-miss'}>{state}</b>
            <code>{ms}</code>
          </div>
        ))}
      </div>
      <div className="ra-panel ra-stat">
        <div className="ra-ring">
          <span>87%</span>
        </div>
        <div>
          <strong>Cache hit rate</strong>
          <small>Fargate seconds saved</small>
          <small className="ra-up">avg 12 ms at the edge</small>
        </div>
      </div>
    </div>
  );
}

function ScaleArt() {
  return (
    <div className="ra ra-scale">
      <div className="ra-chip">
        <small>BACKEND · FARGATE SPOT</small>
        <code>0 tasks · idle</code>
      </div>
      <svg className="ra-area" viewBox="0 0 400 120" preserveAspectRatio="none" aria-hidden="true">
        <defs>
          <linearGradient id="ra-grad" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0" stopColor="#8b5cf6" stopOpacity="0.75" />
            <stop offset="1" stopColor="#8b5cf6" stopOpacity="0" />
          </linearGradient>
        </defs>
        <path
          d="M0 110 H70 V50 H130 V110 H210 V30 H235 V70 H290 V30 H330 V110 H400 V110 V120 H0 Z"
          fill="url(#ra-grad)"
        />
        <path
          d="M0 110 H70 V50 H130 V110 H210 V30 H235 V70 H290 V30 H330 V110 H400"
          fill="none"
          stroke="#a78bfa"
          strokeWidth="1.5"
        />
        <line className="ra-cursor" x1="0" x2="0" y1="0" y2="120" />
      </svg>
      <div className="ra-panel ra-wake">
        <span className="ra-pulse" /> GET /api · waking container
      </div>
      <div className="ra-panel ra-budget">
        <small>Fargate hours this month</small>
        <strong>
          12.4h <i>/ 50h</i>
        </strong>
        <div className="ra-budget-bar">
          <span />
        </div>
      </div>
    </div>
  );
}

export function ShowcaseArt({ kind }: { kind: 'route' | 'eval' | 'cache' | 'scale' }) {
  if (kind === 'route') return <RouteArt />;
  if (kind === 'eval') return <EvalArt />;
  if (kind === 'cache') return <CacheArt />;
  return <ScaleArt />;
}
