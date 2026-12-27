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
): Promise<Response> {
  const backendBase = route.backend_url?.trim().replace(/\/+$/, '');
  if (!backendBase) {
    return errorResponse(request, 503, 'Backend service is not active yet.');
  }

  let backendUrl: URL;
  try {
    backendUrl = new URL(backendBase);
  } catch {
    return errorResponse(request, 503, 'Backend service URL is invalid.');
  }

  const normalizedPath = forwardPath.startsWith('/') ? forwardPath : `/${forwardPath}`;
  const targetUrl = `${backendBase}${normalizedPath}${url.search}`;

  const outHeaders = new Headers(request.headers);
  stripHopByHopHeaders(outHeaders);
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
    return errorResponse(request, 502, 'Backend upstream failed to respond.');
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

  return new Response(upstream.body, {
    status: upstream.status,
    statusText: upstream.statusText,
    headers: respHeaders,
  });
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
    if (route.mode === 'backend') {
      response = await proxyToBackend(request, route, url, url.pathname);
    } else if (route.mode === 'fullstack' && isApiPath(url.pathname)) {
      const forwardPath = rewriteApiPath(url.pathname, route.strip_api_prefix);
      response = await proxyToBackend(request, route, url, forwardPath);
    } else if (route.mode === 'static' || route.mode === 'fullstack') {
      response = await serveStatic(request, env, route, url.pathname);
    } else {
      console.error(`Unknown route mode '${String(route.mode)}' for '${subdomain}'`);
      return errorResponse(request, 503, 'App route configuration is invalid.');
    }

    reportEdgeTelemetry(env, ctx, route.project_id, response.status, Date.now() - startedAt, false);
    return response;
  },
};
