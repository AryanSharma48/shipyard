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
const DEFAULT_API_CACHE_TTL_SECS = 60;
const MAX_API_CACHE_TTL_SECS = 300;
const BOT_UA_RE =
  /\b(bot|crawler|spider|slurp|curl|wget|python-requests|go-http-client|uptime|pingdom|healthcheck|kube-probe|statuscake|datadog|newrelic|headlesschrome)\b/i;
const WRITE_METHODS = new Set(['POST', 'PUT', 'PATCH', 'DELETE']);

function stripHopByHopHeaders(headers: Headers): void {
  const connection = headers.get('connection');
  if (connection) {
    for (const token of connection.split(',')) {
      const name = token.trim().toLowerCase();
      if (name) headers.delete(name);
    }
  }
  for (const h of HOP_BY_HOP_HEADERS) {
    headers.delete(h);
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

export function isHealthPath(pathname: string): boolean {
  const lower = pathname.toLowerCase();
  return lower === '/health' || lower === '/api/health' || lower === '/healthz';
}

export function isBotOrProbe(request: Request, pathname: string): boolean {
  if (request.method === 'HEAD' || isHealthPath(pathname)) {
    return true;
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
  if (vary.split(',').some((v) => v.trim() === '*')) {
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

function errorResponse(request: Request, status: number, message: string): Response {
  const accept = request.headers.get('accept') ?? '';
  if (accept.includes('text/html')) {
    const escaped = message
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;');
    const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${status}</title></head><body><h1>${status}</h1><p>${escaped}</p></body></html>`;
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
    return errorResponse(request, 503, 'Frontend deployment is not active yet.');
  }

  const relPath = sanitizeStaticPath(pathname);
  if (relPath === null) {
    return errorResponse(request, 400, 'Invalid request path.');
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
    return errorResponse(request, 404, 'Asset not found.');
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
  ctx?: Pick<ExecutionContext, 'waitUntil'>,
): Promise<{ response: Response; cacheHit: boolean }> {
  const cache = getDefaultCache();
  const cacheableReq = isCacheableRequest(request, route);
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
      response: errorResponse(request, 503, 'Backend service is not active yet.'),
      cacheHit: false,
    };
  }

  let backendUrl: URL;
  try {
    backendUrl = new URL(backendBase);
  } catch {
    return {
      response: errorResponse(request, 503, 'Backend service URL is invalid.'),
      cacheHit: false,
    };
  }

  const normalizedPath = forwardPath.startsWith('/') ? forwardPath : `/${forwardPath}`;
  const targetUrl = `${backendBase}${normalizedPath}${url.search}`;

  const outHeaders = new Headers(request.headers);
  stripHopByHopHeaders(outHeaders);
  outHeaders.delete('x-shipyard-no-wake');
  if (isBotOrProbe(request, url.pathname)) {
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
      response: errorResponse(request, 502, 'Backend upstream failed to respond.'),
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

  const latency = Math.max(0, Math.round(durationMs));
  const payload = {
    events: [
      {
        project_id: projectId,
        timestamp: new Date().toISOString(),
        request_count: 1,
        cache_hit_count: cacheHit ? 1 : 0,
        status_2xx: status >= 200 && status < 300 ? 1 : 0,
        status_4xx: status >= 400 && status < 500 ? 1 : 0,
        status_5xx: status >= 500 ? 1 : 0,
        latency_sum_ms: latency,
        latency_max_ms: latency,
      },
    ],
  };

  const task = fetch(endpoint, {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      'x-shipyard-internal-secret': secret,
    },
    body: JSON.stringify(payload),
  })
    .then(() => undefined)
    .catch(() => undefined);

  ctx.waitUntil(task);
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
      return errorResponse(request, 404, 'App not found.');
    }

    let route: EdgeRouteRecord | null;
    try {
      route = await env.ROUTES_KV.get<EdgeRouteRecord>(`route:${subdomain}`, 'json');
    } catch (err) {
      console.error(`Failed to read route for '${subdomain}':`, err);
      return errorResponse(request, 503, 'Routing service temporarily unavailable.');
    }
    if (!route || typeof route !== 'object') {
      return errorResponse(request, 404, `No active app found for '${subdomain}'.`);
    }

    let response: Response;
    let cacheHit = false;
    if (route.mode === 'backend') {
      const result = await proxyToBackend(request, route, url, url.pathname, ctx);
      response = result.response;
      cacheHit = result.cacheHit;
    } else if (route.mode === 'fullstack' && isApiPath(url.pathname)) {
      const forwardPath = rewriteApiPath(url.pathname, route.strip_api_prefix);
      const result = await proxyToBackend(request, route, url, forwardPath, ctx);
      response = result.response;
      cacheHit = result.cacheHit;
    } else if (route.mode === 'static' || route.mode === 'fullstack') {
      response = await serveStatic(request, env, route, url.pathname);
      if (response.status === 200 && shouldPrewarmBackend(request, route, url.pathname)) {
        triggerPrewarmWake(env, ctx, route.project_id);
      }
    } else {
      console.error(`Unknown route mode '${String(route.mode)}' for '${subdomain}'`);
      return errorResponse(request, 503, 'App route configuration is invalid.');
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
