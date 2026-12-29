export type ProjectMode = 'static' | 'backend' | 'fullstack';

export interface EdgeRouteRecord {
  project_id: string;
  mode: ProjectMode;
  active_deploy: string | null;
  backend_url: string | null;
  strip_api_prefix: boolean;
  cache_enabled: boolean;
}

export interface Env {
  STATIC_BUCKET: R2Bucket;
  ROUTES_KV: KVNamespace;
  APP_DOMAIN: string;
  TELEMETRY_ENDPOINT?: string;
  WAKE_ENDPOINT_BASE?: string;
  EDGE_INTERNAL_SECRET?: string;
}

// Keep in sync with apps/api/src/adapter/ecs/naming.rs
const RESERVED_SUBDOMAINS = new Set([
  'api',
  'www',
  'web',
  'admin',
  'auth',
  'mail',
  'ns1',
  'ns2',
]);

const HOP_BY_HOP_HEADERS = [
  'connection',
  'keep-alive',
  'proxy-authenticate',
  'proxy-authorization',
  'te',
  'trailers',
  'transfer-encoding',
  'upgrade',
  'host',
  'content-length',
];

const SUBDOMAIN_RE = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;
const CONTENT_HASHED_RE = /[.-](?=[A-Za-z0-9_-]{8,}\.)(?=.*\d)[A-Za-z0-9_-]{8,}\.[^./]+$/;
const DEFAULT_API_CACHE_TTL_SECS = 60;
const MAX_API_CACHE_TTL_SECS = 300;
const BOT_UA_RE =
  /(?:bot\b|\b(?:crawler|spider|slurp|curl|wget|python-requests|go-http-client|uptime|pingdom|healthcheck|kube-probe|statuscake|datadog|newrelic|headlesschrome|facebookexternalhit)\b)/i;
const WRITE_METHODS = new Set(['POST', 'PUT', 'PATCH', 'DELETE']);

function stripHopByHopHeaders(headers: Headers, preserveWebSocketUpgrade = false): void {
  const connection = headers.get('connection');
  if (connection) {
    for (const token of connection.split(',')) {
      const name = token.trim().toLowerCase();
      if (!name) continue;
      if (preserveWebSocketUpgrade && name === 'upgrade') continue;
      headers.delete(name);
    }
  }
  for (const h of HOP_BY_HOP_HEADERS) {
    if (preserveWebSocketUpgrade && (h === 'connection' || h === 'upgrade')) {
      continue;
    }
    headers.delete(h);
  }
  if (preserveWebSocketUpgrade) {
    headers.set('connection', 'Upgrade');
    headers.set('upgrade', 'websocket');
  }
}

export function normalizeAppDomain(raw: string): string | null {
  const cleaned = raw
    .trim()
    .replace(/^https?:\/\//i, '')
    .replace(/^\.+/, '')
    .replace(/\/+$/, '')
    .replace(/\.+$/, '')
    .toLowerCase();
  return cleaned.length > 0 ? cleaned : null;
}

export function extractSubdomain(hostHeader: string | null, appDomainRaw: string): string | null {
  if (!hostHeader) return null;
  const domain = normalizeAppDomain(appDomainRaw);
  if (!domain) return null;

  const host = hostHeader.split(':')[0].trim().replace(/\.+$/, '').toLowerCase();
  const suffix = `.${domain}`;
  if (!host.endsWith(suffix)) return null;

  const sub = host.slice(0, -suffix.length);
  if (!sub || sub.includes('.') || RESERVED_SUBDOMAINS.has(sub) || !SUBDOMAIN_RE.test(sub)) {
    return null;
  }
  return sub;
}

export function isApiPath(pathname: string): boolean {
  return pathname === '/api' || pathname.startsWith('/api/');
}

export function isSocketIoPath(pathname: string): boolean {
  return pathname === '/socket.io' || pathname.startsWith('/socket.io/');
}

export function isWebSocketUpgrade(request: Request): boolean {
  return (request.headers.get('upgrade') ?? '').trim().toLowerCase() === 'websocket';
}

export function rewriteApiPath(pathname: string, stripApiPrefix: boolean): string {
  if (!stripApiPrefix) return pathname;
  if (pathname === '/api' || pathname === '/api/') return '/';
  if (pathname.startsWith('/api/')) return pathname.slice('/api'.length);
  return pathname;
}

export function sanitizeStaticPath(pathname: string): string | null {
  let decoded: string;
  try {
    decoded = decodeURIComponent(pathname);
  } catch {
    return null;
  }
  if (decoded.includes('\0') || decoded.includes('\\')) return null;

  const parts: string[] = [];
  for (const seg of decoded.split('/')) {
    if (seg === '') continue;
    if (seg === '.' || seg === '..') return null;
    parts.push(seg);
  }
  return parts.join('/');
}

export function hasFileExtension(relPath: string): boolean {
  const last = relPath.split('/').pop() ?? '';
  const dot = last.lastIndexOf('.');
  return dot > 0 && dot < last.length - 1;
}

export function isHealthPath(pathname: string): boolean {
  const lower = pathname.replace(/\/+$/, '').toLowerCase();
  return lower === '/health' || lower === '/api/health' || lower === '/healthz';
}

export function isBotOrProbe(request: Request, pathname: string): boolean {
  if (request.method === 'HEAD' || isHealthPath(pathname)) {
    return true;
  }
  if (request.method !== 'GET') {
    return false;
  }
  const ua = request.headers.get('user-agent') ?? '';
  return BOT_UA_RE.test(ua);
}

export function isCacheableRequest(request: Request, route: EdgeRouteRecord): boolean {
  if (!route.cache_enabled || request.method !== 'GET') {
    return false;
  }
  if (request.headers.has('authorization') || request.headers.has('cookie')) {
    return false;
  }
  const reqCc = (request.headers.get('cache-control') ?? '').toLowerCase();
  if (reqCc.includes('no-store') || reqCc.includes('no-cache')) {
    return false;
  }
  return true;
}

export function computeCacheTtl(headers: Headers): number | null {
  if (headers.has('set-cookie')) {
    return null;
  }
  const vary = headers.get('vary') ?? '';
  if (
    vary
      .split(',')
      .map((v) => v.trim().toLowerCase())
      .some((v) => v.length > 0 && v !== 'accept-encoding')
  ) {
    return null;
  }

  const rawCc = headers.get('cache-control');
  if (!rawCc) {
    return DEFAULT_API_CACHE_TTL_SECS;
  }

  let sMaxAge: number | null = null;
  let maxAge: number | null = null;
  for (const part of rawCc.split(',')) {
    const token = part.trim().toLowerCase();
    if (!token) continue;
    if (token === 'private' || token === 'no-store' || token === 'no-cache') {
      return null;
    }
    if (token.startsWith('s-maxage=')) {
      const n = Number.parseInt(token.slice('s-maxage='.length), 10);
      if (!Number.isFinite(n) || n <= 0) return null;
      sMaxAge = n;
    } else if (token.startsWith('max-age=')) {
      const n = Number.parseInt(token.slice('max-age='.length), 10);
      if (!Number.isFinite(n) || n <= 0) return null;
      maxAge = n;
    }
  }

  const chosen = sMaxAge ?? maxAge ?? DEFAULT_API_CACHE_TTL_SECS;
  return Math.min(chosen, MAX_API_CACHE_TTL_SECS);
}

export function invalidationUrlsFor(url: URL): string[] {
  // shortcut: Cache API deletes exact URL keys; query-string variants expire via 60s TTL, upgrade to cache tags if needed
  const cleanPath = url.pathname.length > 1 ? url.pathname.replace(/\/+$/, '') : url.pathname;
  const targets = new Set<string>([`${url.origin}${cleanPath}`]);
  const lastSlash = cleanPath.lastIndexOf('/');
  if (lastSlash > 0) {
    const parent = cleanPath.slice(0, lastSlash);
    if (parent && parent !== '/api') {
      targets.add(`${url.origin}${parent}`);
    }
  }
  return Array.from(targets);
}

export function shouldPrewarmBackend(
  request: Request,
  route: EdgeRouteRecord,
  pathname: string,
): boolean {
  if (route.mode !== 'fullstack' || !route.backend_url?.trim()) {
    return false;
  }
  if (request.method !== 'GET' || isApiPath(pathname) || isBotOrProbe(request, pathname)) {
    return false;
  }
  const relPath = sanitizeStaticPath(pathname);
  if (relPath === null) {
    return false;
  }
  if (relPath !== '' && hasFileExtension(relPath) && !relPath.toLowerCase().endsWith('.html')) {
    return false;
  }
  const fetchMode = (request.headers.get('sec-fetch-mode') ?? '').toLowerCase();
  const fetchDest = (request.headers.get('sec-fetch-dest') ?? '').toLowerCase();
  return fetchMode === 'navigate' || fetchDest === 'document';
}

function getDefaultCache(): Cache | null {
  const globalCaches = (globalThis as unknown as { caches?: { default?: Cache } }).caches;
  return globalCaches?.default ?? null;
}

function resolveWakeEndpoint(env: Env, projectId: string): string | null {
  const explicitBase = env.WAKE_ENDPOINT_BASE?.trim().replace(/\/+$/, '');
  if (explicitBase) {
    return `${explicitBase}/${encodeURIComponent(projectId)}`;
  }
  const telemetry = env.TELEMETRY_ENDPOINT?.trim();
  if (telemetry && telemetry.endsWith('/internal/edge/telemetry')) {
    const base = telemetry.slice(0, -'/internal/edge/telemetry'.length);
    return `${base}/internal/edge/wake/${encodeURIComponent(projectId)}`;
  }
  return null;
}

function triggerPrewarmWake(
  env: Env,
  ctx: Pick<ExecutionContext, 'waitUntil'> | undefined,
  projectId: string,
): void {
  const secret = env.EDGE_INTERNAL_SECRET?.trim();
  const wakeUrl = resolveWakeEndpoint(env, projectId);
  if (!ctx || !secret || !wakeUrl) {
    return;
  }

  const task = fetch(wakeUrl, {
    method: 'POST',
    headers: {
      'x-shipyard-internal-secret': secret,
    },
  })
    .then(() => undefined)
    .catch(() => undefined);

  ctx.waitUntil(task);
}

function guessContentType(path: string): string {
  const ext = path.split('.').pop()?.toLowerCase();
  switch (ext) {
    case 'html':
    case 'htm':
      return 'text/html; charset=utf-8';
    case 'js':
    case 'mjs':
      return 'application/javascript; charset=utf-8';
    case 'css':
      return 'text/css; charset=utf-8';
    case 'json':
      return 'application/json; charset=utf-8';
    case 'svg':
      return 'image/svg+xml';
    case 'png':
      return 'image/png';
    case 'jpg':
    case 'jpeg':
      return 'image/jpeg';
    case 'webp':
      return 'image/webp';
    case 'gif':
      return 'image/gif';
    case 'ico':
      return 'image/x-icon';
    case 'woff2':
      return 'font/woff2';
    case 'woff':
      return 'font/woff';
    case 'txt':
      return 'text/plain; charset=utf-8';
    case 'xml':
      return 'application/xml';
    case 'wasm':
      return 'application/wasm';
    default:
      return 'application/octet-stream';
  }
}

function cacheControlFor(relPath: string, cacheEnabled: boolean): string {
  if (!cacheEnabled) {
    return 'no-store';
  }
  if (relPath === 'index.html' || relPath.endsWith('.html')) {
    return 'no-cache';
  }
  if (relPath.startsWith('assets/') && CONTENT_HASHED_RE.test(relPath)) {
    return 'public, max-age=31536000, immutable';
  }
  return 'public, max-age=300';
}

function escapeHtml(input: string): string {
  return input
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

function defaultErrorTitle(status: number): string {
  switch (status) {
    case 404:
      return 'Boo! App not found!';
    case 502:
      return 'Sparks in the hull!';
    case 503:
      return 'Docked for repairs!';
    default:
      return `Error ${status}`;
  }
}

function errorResponse(
  request: Request,
  status: number,
  message: string,
  appDomain?: string,
): Response {
  const accept = request.headers.get('accept') ?? '';
  if (accept.includes('text/html')) {
    const title = defaultErrorTitle(status);
    const d1 = Math.floor(status / 100);
    const d3 = status % 10;
    const normalizedDomain = appDomain ? normalizeAppDomain(appDomain) : null;
    const homeUrl = normalizedDomain ? `https://${normalizedDomain}` : '/';
    const html = `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>${status} - ${escapeHtml(title)}</title>
  <style>
    * { box-sizing: border-box; margin: 0; padding: 0; }
    body {
      min-height: 100vh;
      background: #f7f8fa;
      color: #14161c;
      font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
      display: flex;
      flex-direction: column;
      align-items: center;
      justify-content: center;
      padding: 4rem 1.5rem;
      text-align: center;
    }
    .hero { display: flex; align-items: center; justify-content: center; gap: 1.25rem; }
    .digit { font-size: clamp(4rem, 10vw, 6rem); font-weight: 700; line-height: 1; color: rgba(20, 22, 28, 0.65); user-select: none; }
    .ghost { height: 9rem; width: auto; }
    h1 { margin-top: 2rem; font-size: clamp(1.75rem, 4vw, 2.25rem); font-weight: 700; letter-spacing: -0.03em; }
    p { margin-top: 0.75rem; max-width: 28rem; font-size: 1rem; color: #7b7f8a; line-height: 1.5; }
    a {
      margin-top: 2.5rem;
      display: inline-flex;
      align-items: center;
      border-radius: 0.375rem;
      background: #2b8bf2;
      padding: 0.625rem 1.25rem;
      font-size: 0.875rem;
      font-weight: 500;
      color: #ffffff;
      text-decoration: none;
    }
    a:hover { background: #1d74d8; }
  </style>
</head>
<body>
  <div class="hero">
    <span class="digit">${d1}</span>
    <svg class="ghost" viewBox="0 0 140 180" fill="none" xmlns="http://www.w3.org/2000/svg" role="img" aria-label="Shipyard ghost">
      <path d="M70 14 C53 14 45 27 44 43 C43 52 40 57 34 55 C26 52 19 60 19 71 C19 82 20 93 17 104 C22 103 26 98 29 94 C31 99 31 107 34 111 C37 106 39 101 41 97 C42 108 42 121 43 132 C45 129 48 125 51 122 C52 134 52 146 56 156 C58 152 60 148 62 145 C64 155 64 166 67 171 C70 165 73 155 75 145 C78 148 80 152 82 155 C85 144 86 133 88 122 C91 125 93 129 95 132 C97 120 97 107 98 96 C101 100 103 105 106 109 C109 105 110 98 112 94 C116 97 120 100 123 99 C121 88 122 76 121 65 C120 53 114 45 106 47 C100 49 97 46 96 39 C94 24 85 14 70 14 Z" fill="#ffffff" stroke="#3f3f46" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" />
      <ellipse cx="62" cy="41" rx="2.7" ry="5.6" transform="rotate(-4 62 41)" fill="#27272a" />
      <ellipse cx="77" cy="40" rx="2.8" ry="5.6" transform="rotate(3 77 40)" fill="#27272a" />
      <ellipse cx="70" cy="52" rx="1.2" ry="1.8" fill="#3f3f46" />
    </svg>
    <span class="digit">${d3}</span>
  </div>
  <h1>${escapeHtml(title)}</h1>
  <p>${escapeHtml(message)}</p>
  <a href="${escapeHtml(homeUrl)}">Go to Shipyard</a>
</body>
</html>`;
    return new Response(html, {
      status,
      headers: { 'content-type': 'text/html; charset=utf-8' },
    });
  }
  return new Response(JSON.stringify({ error: message }), {
    status,
    headers: { 'content-type': 'application/json; charset=utf-8' },
  });
}

function etagMatches(ifNoneMatch: string | null, httpEtag: string): boolean {
  if (!ifNoneMatch) return false;
  return ifNoneMatch
    .split(',')
    .map((tag) => tag.trim())
    .some((tag) => tag === '*' || tag === httpEtag || tag === `W/${httpEtag}`);
}

async function serveStatic(
  request: Request,
  env: Env,
  route: EdgeRouteRecord,
  pathname: string,
): Promise<Response> {
  if (request.method !== 'GET' && request.method !== 'HEAD') {
    return new Response(JSON.stringify({ error: 'Method not allowed' }), {
      status: 405,
      headers: {
        Allow: 'GET, HEAD',
        'content-type': 'application/json; charset=utf-8',
      },
    });
  }

  const activeDeploy = route.active_deploy?.replace(/^\/+|\/+$/g, '');
  if (!activeDeploy) {
    return errorResponse(request, 503, 'Frontend deployment is not active yet.', env.APP_DOMAIN);
  }

  const relPath = sanitizeStaticPath(pathname);
  if (relPath === null) {
    return errorResponse(request, 400, 'Invalid request path.', env.APP_DOMAIN);
  }

  const prefix = `${activeDeploy}/`;
  let servedRelPath = relPath === '' ? 'index.html' : relPath;
  let obj = await env.STATIC_BUCKET.get(`${prefix}${servedRelPath}`);

  if (!obj && relPath !== '' && !hasFileExtension(relPath)) {
    const dirIndexRel = `${relPath}/index.html`;
    const dirIndexObj = await env.STATIC_BUCKET.get(`${prefix}${dirIndexRel}`);
    if (dirIndexObj) {
      obj = dirIndexObj;
      servedRelPath = dirIndexRel;
    } else {
      obj = await env.STATIC_BUCKET.get(`${prefix}index.html`);
      servedRelPath = 'index.html';
    }
  }

  if (!obj) {
    return errorResponse(request, 404, 'Asset not found.', env.APP_DOMAIN);
  }

  const headers = new Headers();
  headers.set('content-type', obj.httpMetadata?.contentType || guessContentType(servedRelPath));
  headers.set('cache-control', cacheControlFor(servedRelPath, route.cache_enabled));
  if (obj.httpEtag) {
    headers.set('etag', obj.httpEtag);
    if (etagMatches(request.headers.get('if-none-match'), obj.httpEtag)) {
      await obj.body?.cancel?.();
      return new Response(null, { status: 304, headers });
    }
  }

  if (request.method === 'HEAD') {
    await obj.body?.cancel?.();
    return new Response(null, { status: 200, headers });
  }

  return new Response(obj.body, {
    status: 200,
    headers,
  });
}

async function proxyToBackend(
  request: Request,
  route: EdgeRouteRecord,
  url: URL,
  forwardPath: string,
  appDomain: string,
  ctx?: Pick<ExecutionContext, 'waitUntil'>,
): Promise<{ response: Response; cacheHit: boolean }> {
  const wsUpgrade = isWebSocketUpgrade(request);
  const cache = wsUpgrade ? null : getDefaultCache();
  const cacheableReq = !wsUpgrade && isCacheableRequest(request, route);
  const cacheKey = cacheableReq ? new Request(url.toString(), { method: 'GET' }) : null;

  if (cache && cacheKey) {
    try {
      const cached = await cache.match(cacheKey);
      if (cached) {
        const hitHeaders = new Headers(cached.headers);
        hitHeaders.set('x-shipyard-cache', 'HIT');
        return {
          response: new Response(cached.body, {
            status: cached.status,
            statusText: cached.statusText,
            headers: hitHeaders,
          }),
          cacheHit: true,
        };
      }
    } catch {
      // Cache lookup failure should never break live traffic.
    }
  }

  const backendBase = route.backend_url?.trim().replace(/\/+$/, '');
  if (!backendBase) {
    return {
      response: errorResponse(request, 503, 'Backend service is not active yet.', appDomain),
      cacheHit: false,
    };
  }

  let backendUrl: URL;
  try {
    backendUrl = new URL(backendBase);
  } catch {
    return {
      response: errorResponse(request, 503, 'Backend service URL is invalid.', appDomain),
      cacheHit: false,
    };
  }

  const normalizedPath = forwardPath.startsWith('/') ? forwardPath : `/${forwardPath}`;
  const targetUrl = `${backendBase}${normalizedPath}${url.search}`;

  const outHeaders = new Headers(request.headers);
  stripHopByHopHeaders(outHeaders, wsUpgrade);
  outHeaders.delete('x-shipyard-no-wake');
  if (!wsUpgrade && isBotOrProbe(request, url.pathname)) {
    outHeaders.set('x-shipyard-no-wake', '1');
  }
  const origHost = request.headers.get('host') || url.host;
  outHeaders.set('x-forwarded-host', origHost);
  outHeaders.set('x-forwarded-proto', url.protocol.replace(/:$/, '') || 'https');
  const clientIp = request.headers.get('cf-connecting-ip');
  if (clientIp) {
    outHeaders.set('x-forwarded-for', clientIp);
  } else {
    outHeaders.delete('x-forwarded-for');
  }

  const hasBody = request.method !== 'GET' && request.method !== 'HEAD';
  let upstream: Response;
  try {
    upstream = await fetch(targetUrl, {
      method: request.method,
      headers: outHeaders,
      body: hasBody ? request.body : undefined,
      redirect: 'manual',
    });
  } catch {
    return {
      response: errorResponse(request, 502, 'Backend upstream failed to respond.', appDomain),
      cacheHit: false,
    };
  }

  if (upstream.status === 101 || (upstream as unknown as { webSocket?: unknown }).webSocket) {
    return {
      response: upstream,
      cacheHit: false,
    };
  }

  const respHeaders = new Headers(upstream.headers);
  stripHopByHopHeaders(respHeaders);

  const location = respHeaders.get('location');
  if (location) {
    try {
      const locUrl = new URL(location);
      if (locUrl.origin === backendUrl.origin) {
        respHeaders.set(
          'location',
          `${url.origin}${locUrl.pathname}${locUrl.search}${locUrl.hash}`,
        );
      }
    } catch {
      // Relative Location header — keep as-is.
    }
  }

  let cacheStatus = 'BYPASS';
  if (cache && cacheKey && upstream.status === 200) {
    const ttl = computeCacheTtl(respHeaders);
    if (ttl !== null) {
      cacheStatus = 'MISS';
      const [clientBody, cacheBody] = upstream.body ? upstream.body.tee() : [null, null];
      const cacheHeaders = new Headers(respHeaders);
      cacheHeaders.set('cache-control', `public, max-age=${ttl}`);
      const toStore = new Response(cacheBody, {
        status: upstream.status,
        statusText: upstream.statusText,
        headers: cacheHeaders,
      });
      const putPromise = cache.put(cacheKey, toStore).catch(() => undefined);
      if (ctx) {
        ctx.waitUntil(putPromise);
      } else {
        await putPromise;
      }

      respHeaders.set('x-shipyard-cache', cacheStatus);
      return {
        response: new Response(clientBody, {
          status: upstream.status,
          statusText: upstream.statusText,
          headers: respHeaders,
        }),
        cacheHit: false,
      };
    }
  } else if (
    cache &&
    route.cache_enabled &&
    WRITE_METHODS.has(request.method) &&
    upstream.status >= 200 &&
    upstream.status < 300
  ) {
    const urls = invalidationUrlsFor(url);
    const purgePromise = Promise.all(
      urls.map((u) => cache.delete(new Request(u, { method: 'GET' })).catch(() => false)),
    ).then(() => undefined);
    if (ctx) {
      ctx.waitUntil(purgePromise);
    } else {
      await purgePromise;
    }
  }

  respHeaders.set('x-shipyard-cache', cacheStatus);
  return {
    response: new Response(upstream.body, {
      status: upstream.status,
      statusText: upstream.statusText,
      headers: respHeaders,
    }),
    cacheHit: false,
  };
}

const TELEMETRY_FLUSH_INTERVAL_MS = 30_000;
const TELEMETRY_FLUSH_MAX_REQUESTS = 50;
const TELEMETRY_MAX_BUCKETS = 200;

interface BufferedTelemetryEvent {
  project_id: string;
  timestamp: string;
  request_count: number;
  cache_hit_count: number;
  status_2xx: number;
  status_4xx: number;
  status_5xx: number;
  latency_sum_ms: number;
  latency_max_ms: number;
}

const telemetryBuffer = new Map<string, BufferedTelemetryEvent>();
let telemetryBufferedRequests = 0;
let lastTelemetryFlushAt = 0;

function sendTelemetryBatch(
  endpoint: string,
  secret: string,
  events: BufferedTelemetryEvent[],
): Promise<void> {
  if (events.length === 0) {
    return Promise.resolve();
  }
  return fetch(endpoint, {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      'x-shipyard-internal-secret': secret,
    },
    body: JSON.stringify({ events }),
  })
    .then(() => undefined)
    .catch(() => undefined);
}

function drainTelemetryBuffer(now: number): BufferedTelemetryEvent[] {
  const events = Array.from(telemetryBuffer.values());
  telemetryBuffer.clear();
  telemetryBufferedRequests = 0;
  lastTelemetryFlushAt = now;
  return events;
}

export function flushEdgeTelemetry(env: Env): Promise<void> {
  const endpoint = env.TELEMETRY_ENDPOINT?.trim();
  const secret = env.EDGE_INTERNAL_SECRET?.trim();
  if (!endpoint || !secret || telemetryBuffer.size === 0) {
    return Promise.resolve();
  }
  const events = drainTelemetryBuffer(Date.now());
  return sendTelemetryBatch(endpoint, secret, events);
}

export function resetTelemetryBuffer(): void {
  telemetryBuffer.clear();
  telemetryBufferedRequests = 0;
  lastTelemetryFlushAt = 0;
}

function reportEdgeTelemetry(
  env: Env,
  ctx: Pick<ExecutionContext, 'waitUntil'> | undefined,
  projectId: string,
  status: number,
  durationMs: number,
  cacheHit: boolean,
): void {
  const endpoint = env.TELEMETRY_ENDPOINT?.trim();
  const secret = env.EDGE_INTERNAL_SECRET?.trim();
  if (!ctx || !endpoint || !secret) {
    return;
  }

  const now = Date.now();
  const hourIso = new Date(Math.floor(now / 3_600_000) * 3_600_000).toISOString();
  const key = `${projectId}|${hourIso}`;
  const latency = Math.max(0, Math.round(durationMs));
  const is2xx = status >= 200 && status < 300 ? 1 : 0;
  const is4xx = status >= 400 && status < 500 ? 1 : 0;
  const is5xx = status >= 500 ? 1 : 0;

  const existing = telemetryBuffer.get(key);
  if (existing) {
    existing.request_count += 1;
    existing.cache_hit_count += cacheHit ? 1 : 0;
    existing.status_2xx += is2xx;
    existing.status_4xx += is4xx;
    existing.status_5xx += is5xx;
    existing.latency_sum_ms += latency;
    existing.latency_max_ms = Math.max(existing.latency_max_ms, latency);
  } else {
    telemetryBuffer.set(key, {
      project_id: projectId,
      timestamp: hourIso,
      request_count: 1,
      cache_hit_count: cacheHit ? 1 : 0,
      status_2xx: is2xx,
      status_4xx: is4xx,
      status_5xx: is5xx,
      latency_sum_ms: latency,
      latency_max_ms: latency,
    });
  }
  telemetryBufferedRequests += 1;

  // shortcut: per-isolate in-memory buffer can lose tail events if Cloudflare evicts an idle isolate; upgrade to Cloudflare Queues if exact billing-grade counts are ever needed
  const shouldFlush =
    now - lastTelemetryFlushAt >= TELEMETRY_FLUSH_INTERVAL_MS ||
    telemetryBufferedRequests >= TELEMETRY_FLUSH_MAX_REQUESTS ||
    telemetryBuffer.size >= TELEMETRY_MAX_BUCKETS;

  if (shouldFlush) {
    const events = drainTelemetryBuffer(now);
    ctx.waitUntil(sendTelemetryBatch(endpoint, secret, events));
  }
}

export default {
  async fetch(
    request: Request,
    env: Env,
    ctx?: Pick<ExecutionContext, 'waitUntil'>,
  ): Promise<Response> {
    const startedAt = Date.now();
    const url = new URL(request.url);
    const subdomain = extractSubdomain(request.headers.get('host') || url.host, env.APP_DOMAIN);
    if (!subdomain) {
      return errorResponse(request, 404, 'App not found.', env.APP_DOMAIN);
    }

    let route: EdgeRouteRecord | null;
    try {
      route = await env.ROUTES_KV.get<EdgeRouteRecord>(`route:${subdomain}`, 'json');
    } catch (err) {
      console.error(`Failed to read route for '${subdomain}':`, err);
      return errorResponse(request, 503, 'Routing service temporarily unavailable.', env.APP_DOMAIN);
    }
    if (!route || typeof route !== 'object') {
      return errorResponse(request, 404, `No active app found for '${subdomain}'.`, env.APP_DOMAIN);
    }

    let response: Response;
    let cacheHit = false;
    if (route.mode === 'backend') {
      const result = await proxyToBackend(request, route, url, url.pathname, env.APP_DOMAIN, ctx);
      response = result.response;
      cacheHit = result.cacheHit;
    } else if (
      route.mode === 'fullstack' &&
      (isApiPath(url.pathname) || isSocketIoPath(url.pathname) || isWebSocketUpgrade(request))
    ) {
      const forwardPath = isApiPath(url.pathname)
        ? rewriteApiPath(url.pathname, route.strip_api_prefix)
        : url.pathname;
      const result = await proxyToBackend(request, route, url, forwardPath, env.APP_DOMAIN, ctx);
      response = result.response;
      cacheHit = result.cacheHit;
    } else if (route.mode === 'static' && isWebSocketUpgrade(request)) {
      response = errorResponse(
        request,
        426,
        'Static projects do not support WebSocket connections.',
        env.APP_DOMAIN,
      );
    } else if (route.mode === 'static' || route.mode === 'fullstack') {
      response = await serveStatic(request, env, route, url.pathname);
      if (response.status === 200 && shouldPrewarmBackend(request, route, url.pathname)) {
        triggerPrewarmWake(env, ctx, route.project_id);
      }
    } else {
      console.error(`Unknown route mode '${String(route.mode)}' for '${subdomain}'`);
      return errorResponse(request, 503, 'App route configuration is invalid.', env.APP_DOMAIN);
    }

    reportEdgeTelemetry(
      env,
      ctx,
      route.project_id,
      response.status,
      Date.now() - startedAt,
      cacheHit,
    );
    return response;
  },
};
