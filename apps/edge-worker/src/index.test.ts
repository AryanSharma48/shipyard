import { afterEach, describe, expect, it, vi } from 'vitest';
import worker, {
  type EdgeRouteRecord,
  type Env,
  computeCacheTtl,
  extractSubdomain,
  flushEdgeTelemetry,
  isApiPath,
  isBotOrProbe,
  isSocketIoPath,
  isWebSocketUpgrade,
  resetTelemetryBuffer,
  rewriteApiPath,
  sanitizeStaticPath,
} from './index';

interface FakeR2Item {
  body: string;
  contentType?: string;
  etag?: string;
}

function makeEnv(
  routes: Record<string, EdgeRouteRecord | string>,
  objects: Record<string, FakeR2Item> = {},
  appDomain = 'shipyard.dev',
): Env {
  const kv = {
    async get(key: string, type?: string) {
      const val = routes[key];
      if (val === undefined) return null;
      if (type === 'json') {
        return typeof val === 'string' ? JSON.parse(val) : val;
      }
      return typeof val === 'string' ? val : JSON.stringify(val);
    },
  } as unknown as KVNamespace;

  const bucket = {
    async get(key: string) {
      const item = objects[key];
      if (!item) return null;
      const body = new ReadableStream({
        start(controller) {
          controller.enqueue(new TextEncoder().encode(item.body));
          controller.close();
        },
      });
      return {
        body,
        httpEtag: item.etag ?? `"etag-${key}"`,
        httpMetadata: item.contentType ? { contentType: item.contentType } : {},
      };
    },
  } as unknown as R2Bucket;

  return {
    STATIC_BUCKET: bucket,
    ROUTES_KV: kv,
    APP_DOMAIN: appDomain,
  };
}

afterEach(() => {
  resetTelemetryBuffer();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe('host and path helpers', () => {
  it('extracts valid subdomains and rejects apex, nested, and reserved hosts', () => {
    expect(extractSubdomain('my-app.shipyard.dev', 'shipyard.dev')).toBe('my-app');
    expect(extractSubdomain('my-app.shipyard.dev.', 'shipyard.dev.')).toBe('my-app');
    expect(extractSubdomain('My-App.shipyard.dev:8787', 'https://shipyard.dev/')).toBe('my-app');
    expect(extractSubdomain('shipyard.dev', 'shipyard.dev')).toBeNull();
    expect(extractSubdomain('a.b.shipyard.dev', 'shipyard.dev')).toBeNull();
    expect(extractSubdomain('api.shipyard.dev', 'shipyard.dev')).toBeNull();
    expect(extractSubdomain('admin.shipyard.dev', 'shipyard.dev')).toBeNull();
    expect(extractSubdomain('bad_sub.shipyard.dev', 'shipyard.dev')).toBeNull();
  });

  it('matches /api paths strictly and rewrites only when strip_api_prefix is true', () => {
    expect(isApiPath('/api')).toBe(true);
    expect(isApiPath('/api/users')).toBe(true);
    expect(isApiPath('/apiculture')).toBe(false);

    expect(rewriteApiPath('/api/users', false)).toBe('/api/users');
    expect(rewriteApiPath('/api/users', true)).toBe('/users');
    expect(rewriteApiPath('/api', true)).toBe('/');
    expect(rewriteApiPath('/api/', true)).toBe('/');
  });

  it('sanitizes static paths and blocks traversal or malformed encoding', () => {
    expect(sanitizeStaticPath('/')).toBe('');
    expect(sanitizeStaticPath('/assets/app.js')).toBe('assets/app.js');
    expect(sanitizeStaticPath('/%2e%2e/secret.txt')).toBeNull();
    expect(sanitizeStaticPath('/a/../b')).toBeNull();
    expect(sanitizeStaticPath('/bad\\path')).toBeNull();
    expect(sanitizeStaticPath('/%E0%A4%A')).toBeNull();
  });

  it('detects crawler/probe UAs on GET and allows write methods from API clients', () => {
    const botUAs = [
      'Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)',
      'Mozilla/5.0 (compatible; bingbot/2.0; +http://www.bing.com/bingbot.htm)',
      'Twitterbot/1.0',
      'Slackbot-LinkExpanding 1.0 (+https://api.slack.com/robots)',
      'facebookexternalhit/1.1 (+http://www.facebook.com/externalhit_uatext.php)',
      'curl/8.4.0',
      'python-requests/2.31.0',
      'Go-http-client/2.0',
      'Mozilla/5.0 (compatible; UptimeRobot/2.0)',
    ];
    for (const ua of botUAs) {
      expect(
        isBotOrProbe(new Request('https://app.shipyard.dev/api/items', { headers: { 'user-agent': ua } }), '/api/items'),
        ua,
      ).toBe(true);
    }

    const browserUAs = [
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/124.0.0.0 Safari/537.36',
      'Mozilla/5.0 (Macintosh; Intel Mac OS X 14_4) AppleWebKit/605.1.15 Version/17.4 Safari/605.1.15',
      'Mozilla/5.0 (X11; Ubuntu; Linux x86_64; rv:124.0) Gecko/20100101 Firefox/124.0',
    ];
    for (const ua of browserUAs) {
      expect(
        isBotOrProbe(new Request('https://app.shipyard.dev/api/items', { headers: { 'user-agent': ua } }), '/api/items'),
        ua,
      ).toBe(false);
    }

    // Write methods from API clients must be allowed to wake sleeping backends
    for (const method of ['POST', 'PUT', 'PATCH', 'DELETE']) {
      expect(
        isBotOrProbe(
          new Request('https://app.shipyard.dev/api/webhooks', {
            method,
            headers: { 'user-agent': 'curl/8.4.0' },
          }),
          '/api/webhooks',
        ),
        method,
      ).toBe(false);
    }

    // Health paths with or without trailing slash stay guarded
    expect(isBotOrProbe(new Request('https://app.shipyard.dev/health/'), '/health/')).toBe(true);
    expect(isBotOrProbe(new Request('https://app.shipyard.dev/healthz'), '/healthz')).toBe(true);
  });

  it('rejects Vary headers other than Accept-Encoding from edge caching', () => {
    expect(computeCacheTtl(new Headers())).toBe(60);
    expect(computeCacheTtl(new Headers({ vary: 'Accept-Encoding' }))).toBe(60);
    expect(computeCacheTtl(new Headers({ vary: 'Cookie' }))).toBeNull();
    expect(computeCacheTtl(new Headers({ vary: 'Accept-Encoding, Origin' }))).toBeNull();
    expect(computeCacheTtl(new Headers({ vary: 'Authorization' }))).toBeNull();
    expect(computeCacheTtl(new Headers({ vary: '*' }))).toBeNull();
  });
});

describe('multi-tenant Worker fetch handler', () => {
  it('returns 404 for unknown subdomains (JSON or HTML by Accept)', async () => {
    const env = makeEnv({});

    const jsonRes = await worker.fetch(new Request('https://missing.shipyard.dev/'), env);
    expect(jsonRes.status).toBe(404);
    expect(await jsonRes.json()).toEqual({ error: "No active app found for 'missing'." });

    const htmlRes = await worker.fetch(
      new Request('https://missing.shipyard.dev/', { headers: { accept: 'text/html' } }),
      env,
    );
    expect(htmlRes.status).toBe(404);
    expect(htmlRes.headers.get('content-type')).toContain('text/html');
    const htmlBody = await htmlRes.text();
    expect(htmlBody).toContain('Boo! App not found!');
    expect(htmlBody).toContain('Shipyard ghost');
    expect(htmlBody).toContain('No active app found for &#39;missing&#39;.');
    expect(htmlBody).toContain('href="https://shipyard.dev"');
  });

  it('serves static R2 assets, SPA fallback, 404 for missing files, HEAD, 405, and 304', async () => {
    const env = makeEnv(
      {
        'route:docs': {
          project_id: 'p1',
          mode: 'static',
          active_deploy: 'p1/b1/',
          backend_url: null,
          strip_api_prefix: false,
          cache_enabled: true,
        },
      },
      {
        'p1/b1/index.html': {
          body: '<html>spa</html>',
          contentType: 'text/html; charset=utf-8',
          etag: '"v1-index"',
        },
        'p1/b1/assets/app.js': {
          body: 'console.log("ok")',
          contentType: 'application/javascript; charset=utf-8',
          etag: '"v1-js"',
        },
        'p1/b1/assets/app-a1b2c3d4.js': {
          body: 'console.log("hashed")',
          contentType: 'application/javascript; charset=utf-8',
          etag: '"v1-hashed"',
        },
        'p1/b1/about/index.html': {
          body: '<html>about</html>',
          contentType: 'text/html; charset=utf-8',
        },
        'other/secret.html': {
          body: '<html>secret</html>',
          contentType: 'text/html; charset=utf-8',
        },
      },
    );

    // Root -> index.html with no-cache
    const root = await worker.fetch(new Request('https://docs.shipyard.dev/'), env);
    expect(root.status).toBe(200);
    expect(await root.text()).toBe('<html>spa</html>');
    expect(root.headers.get('cache-control')).toBe('no-cache');

    // Unhashed asset -> short cache (not immutable)
    const asset = await worker.fetch(new Request('https://docs.shipyard.dev/assets/app.js'), env);
    expect(asset.status).toBe(200);
    expect(asset.headers.get('cache-control')).toBe('public, max-age=300');

    // Content-hashed asset -> immutable cache
    const hashedAsset = await worker.fetch(
      new Request('https://docs.shipyard.dev/assets/app-a1b2c3d4.js'),
      env,
    );
    expect(hashedAsset.status).toBe(200);
    expect(hashedAsset.headers.get('cache-control')).toBe('public, max-age=31536000, immutable');

    // Multi-page static directory index
    const about = await worker.fetch(new Request('https://docs.shipyard.dev/about'), env);
    expect(about.status).toBe(200);
    expect(await about.text()).toBe('<html>about</html>');

    // Unknown SPA route (no extension) -> index.html with 200
    const spa = await worker.fetch(new Request('https://docs.shipyard.dev/settings/profile'), env);
    expect(spa.status).toBe(200);
    expect(await spa.text()).toBe('<html>spa</html>');

    // Missing asset with extension -> real 404
    const missingAsset = await worker.fetch(
      new Request('https://docs.shipyard.dev/assets/missing.js'),
      env,
    );
    expect(missingAsset.status).toBe(404);

    // Conditional ETag (strong and weak) -> 304 Not Modified
    const notModified = await worker.fetch(
      new Request('https://docs.shipyard.dev/', { headers: { 'if-none-match': '"v1-index"' } }),
      env,
    );
    expect(notModified.status).toBe(304);
    expect(await notModified.text()).toBe('');

    const weakNotModified = await worker.fetch(
      new Request('https://docs.shipyard.dev/', { headers: { 'if-none-match': 'W/"v1-index"' } }),
      env,
    );
    expect(weakNotModified.status).toBe(304);

    // HEAD -> headers only
    const head = await worker.fetch(
      new Request('https://docs.shipyard.dev/assets/app.js', { method: 'HEAD' }),
      env,
    );
    expect(head.status).toBe(200);
    expect(await head.text()).toBe('');

    // POST to static -> 405
    const post = await worker.fetch(
      new Request('https://docs.shipyard.dev/settings', { method: 'POST' }),
      env,
    );
    expect(post.status).toBe(405);
    expect(post.headers.get('allow')).toBe('GET, HEAD');

    // Malformed / backslash paths -> 400
    const invalidPath = await worker.fetch(
      new Request('https://docs.shipyard.dev/bad%5Cpath'),
      env,
    );
    expect(invalidPath.status).toBe(400);
  });

  it('honors cache_enabled: false, returns 503 on missing active_deploy, KV errors, and unknown modes', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});

    const env = makeEnv(
      {
        'route:nocache': {
          project_id: 'p1',
          mode: 'static',
          active_deploy: 'p1/b1/',
          backend_url: null,
          strip_api_prefix: false,
          cache_enabled: false,
        },
        'route:pending': {
          project_id: 'p2',
          mode: 'static',
          active_deploy: null,
          backend_url: null,
          strip_api_prefix: false,
          cache_enabled: true,
        },
        'route:badjson': '{not-valid-json',
        'route:badmode': {
          project_id: 'p3',
          mode: 'unknown' as EdgeRouteRecord['mode'],
          active_deploy: 'p1/b1/',
          backend_url: null,
          strip_api_prefix: false,
          cache_enabled: true,
        },
      },
      {
        'p1/b1/assets/app-a1b2c3d4.js': {
          body: 'console.log("ok")',
          contentType: 'application/javascript; charset=utf-8',
        },
      },
    );

    const noCacheRes = await worker.fetch(
      new Request('https://nocache.shipyard.dev/assets/app-a1b2c3d4.js'),
      env,
    );
    expect(noCacheRes.status).toBe(200);
    expect(noCacheRes.headers.get('cache-control')).toBe('no-store');

    // Empty Host header falls back to request URL host
    const emptyHostRes = await worker.fetch(
      new Request('https://nocache.shipyard.dev/assets/app-a1b2c3d4.js', {
        headers: { host: '' },
      }),
      env,
    );
    expect(emptyHostRes.status).toBe(200);

    const pendingRes = await worker.fetch(new Request('https://pending.shipyard.dev/'), env);
    expect(pendingRes.status).toBe(503);

    const badJsonRes = await worker.fetch(new Request('https://badjson.shipyard.dev/'), env);
    expect(badJsonRes.status).toBe(503);

    const badModeRes = await worker.fetch(new Request('https://badmode.shipyard.dev/'), env);
    expect(badModeRes.status).toBe(503);
  });

  it('routes fullstack /api/* to backend (verbatim and stripped) and serves other paths from R2', async () => {
    const fetchMock = vi.spyOn(globalThis, 'fetch').mockImplementation(async (input, init) => {
      const target = typeof input === 'string' ? input : input.toString();
      const headers = new Headers(init?.headers);
      return new Response(
        JSON.stringify({
          target,
          method: init?.method,
          cookie: headers.get('cookie'),
          forwardedHost: headers.get('x-forwarded-host'),
        }),
        {
          status: 200,
          headers: {
            'content-type': 'application/json',
            'set-cookie': 'session=abc; HttpOnly; SameSite=Lax',
          },
        },
      );
    });

    const env = makeEnv(
      {
        'route:shop': {
          project_id: 'p2',
          mode: 'fullstack',
          active_deploy: 'p2/b2/',
          backend_url: 'https://control.shipyard.dev/apps/shop',
          strip_api_prefix: false,
          cache_enabled: true,
        },
        'route:stripped': {
          project_id: 'p3',
          mode: 'fullstack',
          active_deploy: 'p3/b3/',
          backend_url: 'https://control.shipyard.dev/apps/stripped',
          strip_api_prefix: true,
          cache_enabled: true,
        },
      },
      {
        'p2/b2/index.html': { body: '<html>shop</html>', contentType: 'text/html; charset=utf-8' },
      },
    );

    // Fullstack /api/* verbatim with cookies & query string preserved
    const apiRes = await worker.fetch(
      new Request('https://shop.shipyard.dev/api/orders?page=2', {
        method: 'POST',
        headers: { cookie: 'session=abc', 'content-type': 'application/json' },
        body: JSON.stringify({ item: 1 }),
      }),
      env,
    );
    expect(apiRes.status).toBe(200);
    expect(apiRes.headers.get('set-cookie')).toContain('session=abc');
    expect(await apiRes.json()).toEqual({
      target: 'https://control.shipyard.dev/apps/shop/api/orders?page=2',
      method: 'POST',
      cookie: 'session=abc',
      forwardedHost: 'shop.shipyard.dev',
    });

    // Fullstack strip_api_prefix = true
    const strippedRes = await worker.fetch(
      new Request('https://stripped.shipyard.dev/api/users?active=1'),
      env,
    );
    expect(await strippedRes.json()).toMatchObject({
      target: 'https://control.shipyard.dev/apps/stripped/users?active=1',
    });

    // Non-API path starting with /api prefix word (/apiculture) stays on frontend R2
    const nonApi = await worker.fetch(new Request('https://shop.shipyard.dev/apiculture'), env);
    expect(nonApi.status).toBe(200);
    expect(await nonApi.text()).toBe('<html>shop</html>');
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it('forwards all paths in backend mode and returns 503/502 on missing or failing upstreams', async () => {
    vi.spyOn(globalThis, 'fetch').mockRejectedValueOnce(new Error('connection reset'));

    const env = makeEnv({
      'route:down': {
        project_id: 'p4',
        mode: 'backend',
        active_deploy: null,
        backend_url: 'https://control.shipyard.dev/apps/down',
        strip_api_prefix: false,
        cache_enabled: true,
      },
      'route:unconfigured': {
        project_id: 'p5',
        mode: 'backend',
        active_deploy: null,
        backend_url: null,
        strip_api_prefix: false,
        cache_enabled: true,
      },
    });

    const badGateway = await worker.fetch(new Request('https://down.shipyard.dev/health'), env);
    expect(badGateway.status).toBe(502);

    const unavailable = await worker.fetch(
      new Request('https://unconfigured.shipyard.dev/health'),
      env,
    );
    expect(unavailable.status).toBe(503);
  });

  it('rewrites same-origin upstream Location, overwrites spoofed X-Forwarded-For, and strips Connection-nominated headers', async () => {
    vi.spyOn(globalThis, 'fetch').mockImplementation(async (_input, init) => {
      const reqHeaders = new Headers(init?.headers);
      expect(reqHeaders.get('x-forwarded-for')).toBe('203.0.113.9');
      expect(reqHeaders.get('x-custom-hop')).toBeNull();
      expect(reqHeaders.get('connection')).toBeNull();

      return new Response(null, {
        status: 302,
        headers: {
          location: 'https://control.shipyard.dev/login?next=/dashboard',
          connection: 'x-upstream-hop',
          'x-upstream-hop': 'secret',
        },
      });
    });

    const env = makeEnv({
      'route:shop': {
        project_id: 'p2',
        mode: 'fullstack',
        active_deploy: 'p2/b2/',
        backend_url: 'https://control.shipyard.dev/apps/shop',
        strip_api_prefix: false,
        cache_enabled: true,
      },
    });

    const res = await worker.fetch(
      new Request('https://shop.shipyard.dev/api/auth', {
        headers: {
          'cf-connecting-ip': '203.0.113.9',
          'x-forwarded-for': '127.0.0.1',
          connection: 'x-custom-hop',
          'x-custom-hop': 'drop-me',
        },
      }),
      env,
    );

    expect(res.status).toBe(302);
    expect(res.headers.get('location')).toBe('https://shop.shipyard.dev/login?next=/dashboard');
    expect(res.headers.get('x-upstream-hop')).toBeNull();
    expect(res.headers.get('connection')).toBeNull();
  });

  it('sends non-blocking edge telemetry via waitUntil and swallows network errors', async () => {
    const sentPayloads: Array<{ url: string; secret: string | null; body: unknown }> = [];
    vi.spyOn(globalThis, 'fetch').mockImplementation(async (input, init) => {
      const headers = new Headers(init?.headers);
      sentPayloads.push({
        url: String(input),
        secret: headers.get('x-shipyard-internal-secret'),
        body: init?.body ? JSON.parse(String(init.body)) : null,
      });
      throw new Error('simulated telemetry outage');
    });

    const env: Env = {
      ...makeEnv(
        {
          'route:docs': {
            project_id: '11111111-1111-1111-1111-111111111111',
            mode: 'static',
            active_deploy: 'p1/b1/',
            backend_url: null,
            strip_api_prefix: false,
            cache_enabled: true,
          },
        },
        {
          'p1/b1/index.html': {
            body: '<html>ok</html>',
            contentType: 'text/html; charset=utf-8',
          },
        },
      ),
      TELEMETRY_ENDPOINT: 'https://api.shipyard.dev/internal/edge/telemetry',
      EDGE_INTERNAL_SECRET: 'shared-secret',
    };

    const pending: Promise<unknown>[] = [];
    const ctx = {
      waitUntil(promise: Promise<unknown>) {
        pending.push(promise);
      },
    };

    const res = await worker.fetch(new Request('https://docs.shipyard.dev/'), env, ctx);
    expect(res.status).toBe(200);
    expect(pending.length).toBe(1);
    await expect(Promise.all(pending)).resolves.toBeDefined();

    expect(sentPayloads).toHaveLength(1);
    expect(sentPayloads[0].url).toBe('https://api.shipyard.dev/internal/edge/telemetry');
    expect(sentPayloads[0].secret).toBe('shared-secret');
    expect(sentPayloads[0].body).toMatchObject({
      events: [
        {
          project_id: '11111111-1111-1111-1111-111111111111',
          request_count: 1,
          cache_hit_count: 0,
          status_2xx: 1,
          status_4xx: 0,
          status_5xx: 0,
        },
      ],
    });
  });

  it('caches public GET /api/* responses, bypasses auth/private, and invalidates on writes', async () => {
    const store = new Map<string, { status: number; headers: Array<[string, string]>; body: string }>();
    const fakeCache = {
      async match(req: Request) {
        const entry = store.get(req.url);
        if (!entry) return undefined;
        return new Response(entry.body, { status: entry.status, headers: entry.headers });
      },
      async put(req: Request, res: Response) {
        const body = await res.text();
        store.set(req.url, {
          status: res.status,
          headers: Array.from(res.headers.entries()),
          body,
        });
      },
      async delete(req: Request) {
        return store.delete(req.url);
      },
    };
    const origCaches = (globalThis as unknown as { caches?: unknown }).caches;
    (globalThis as unknown as { caches: unknown }).caches = { default: fakeCache };

    let upstreamHits = 0;
    const telemetryEvents: Array<{ cache_hit_count: number }> = [];
    vi.spyOn(globalThis, 'fetch').mockImplementation(async (input, init) => {
      const url = String(input);
      if (url.endsWith('/internal/edge/telemetry')) {
        const parsed = JSON.parse(String(init?.body));
        telemetryEvents.push(...parsed.events);
        return new Response(JSON.stringify({ accepted: 1 }), { status: 200 });
      }
      upstreamHits += 1;
      if (url.includes('/private')) {
        return new Response('secret', {
          status: 200,
          headers: { 'cache-control': 'private, max-age=60' },
        });
      }
      return new Response(JSON.stringify({ hit: upstreamHits }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    });

    try {
      const env: Env = {
        ...makeEnv({
          'route:shop': {
            project_id: '22222222-2222-2222-2222-222222222222',
            mode: 'fullstack',
            active_deploy: 'p2/b2/',
            backend_url: 'https://control.shipyard.dev/apps/shop',
            strip_api_prefix: false,
            cache_enabled: true,
          },
        }),
        TELEMETRY_ENDPOINT: 'https://api.shipyard.dev/internal/edge/telemetry',
        EDGE_INTERNAL_SECRET: 'shared-secret',
      };

      const pending: Promise<unknown>[] = [];
      const ctx = {
        waitUntil(p: Promise<unknown>) {
          pending.push(p);
        },
      };

      // 1. First GET -> MISS and stored in cache
      const r1 = await worker.fetch(new Request('https://shop.shipyard.dev/api/todos'), env, ctx);
      expect(r1.status).toBe(200);
      expect(r1.headers.get('x-shipyard-cache')).toBe('MISS');
      expect(await r1.json()).toEqual({ hit: 1 });
      await Promise.all(pending.splice(0));

      // 2. Second GET -> HIT from cache (no upstream call)
      const r2 = await worker.fetch(new Request('https://shop.shipyard.dev/api/todos'), env, ctx);
      expect(r2.status).toBe(200);
      expect(r2.headers.get('x-shipyard-cache')).toBe('HIT');
      expect(await r2.json()).toEqual({ hit: 1 });
      expect(upstreamHits).toBe(1);
      await Promise.all(pending.splice(0));
      await flushEdgeTelemetry(env);
      expect(telemetryEvents[1].cache_hit_count).toBe(1);

      // 3. Authenticated request -> BYPASS
      const rAuth = await worker.fetch(
        new Request('https://shop.shipyard.dev/api/todos', {
          headers: { authorization: 'Bearer tok' },
        }),
        env,
        ctx,
      );
      expect(rAuth.headers.get('x-shipyard-cache')).toBe('BYPASS');
      expect(upstreamHits).toBe(2);

      // 4. Upstream Cache-Control: private -> BYPASS and not cached
      const rPriv = await worker.fetch(new Request('https://shop.shipyard.dev/api/private'), env, ctx);
      expect(rPriv.headers.get('x-shipyard-cache')).toBe('BYPASS');
      expect(store.has('https://shop.shipyard.dev/api/private')).toBe(false);

      // 5. PATCH /api/todos/42 -> invalidates parent /api/todos
      const rPatch = await worker.fetch(
        new Request('https://shop.shipyard.dev/api/todos/42', { method: 'PATCH', body: '{}' }),
        env,
        ctx,
      );
      expect(rPatch.status).toBe(200);
      await Promise.all(pending.splice(0));
      expect(store.has('https://shop.shipyard.dev/api/todos')).toBe(false);
    } finally {
      (globalThis as unknown as { caches: unknown }).caches = origCaches;
    }
  });

  it('pre-warms fullstack backends on real browser navigation and guards bots/probes', async () => {
    const calls: Array<{ url: string; method: string; headers: Headers }> = [];
    vi.spyOn(globalThis, 'fetch').mockImplementation(async (input, init) => {
      calls.push({
        url: String(input),
        method: init?.method ?? 'GET',
        headers: new Headers(init?.headers),
      });
      return new Response('ok', { status: 200 });
    });

    const env: Env = {
      ...makeEnv(
        {
          'route:shop': {
            project_id: '33333333-3333-3333-3333-333333333333',
            mode: 'fullstack',
            active_deploy: 'p3/b3/',
            backend_url: 'https://control.shipyard.dev/apps/shop',
            strip_api_prefix: false,
            cache_enabled: true,
          },
        },
        {
          'p3/b3/index.html': {
            body: '<html>shop</html>',
            contentType: 'text/html; charset=utf-8',
          },
        },
      ),
      TELEMETRY_ENDPOINT: 'https://api.shipyard.dev/internal/edge/telemetry',
      EDGE_INTERNAL_SECRET: 'shared-secret',
    };

    const pending: Promise<unknown>[] = [];
    const ctx = {
      waitUntil(p: Promise<unknown>) {
        pending.push(p);
      },
    };

    // Real browser navigation -> serves R2 + fires background wake
    const browserRes = await worker.fetch(
      new Request('https://shop.shipyard.dev/dashboard', {
        headers: {
          'user-agent': 'Mozilla/5.0 Chrome/124.0',
          'sec-fetch-mode': 'navigate',
          'sec-fetch-dest': 'document',
        },
      }),
      env,
      ctx,
    );
    expect(browserRes.status).toBe(200);
    await Promise.all(pending.splice(0));
    expect(
      calls.some(
        (c) =>
          c.url === 'https://api.shipyard.dev/internal/edge/wake/33333333-3333-3333-3333-333333333333' &&
          c.method === 'POST' &&
          c.headers.get('x-shipyard-internal-secret') === 'shared-secret',
      ),
    ).toBe(true);

    // Bot / curl request -> serves R2 but does NOT fire wake
    calls.length = 0;
    const botRes = await worker.fetch(
      new Request('https://shop.shipyard.dev/', {
        headers: {
          'user-agent': 'curl/8.4.0',
          'sec-fetch-mode': 'navigate',
        },
      }),
      env,
      ctx,
    );
    expect(botRes.status).toBe(200);
    await Promise.all(pending.splice(0));
    expect(calls.some((c) => c.url.includes('/internal/edge/wake/'))).toBe(false);

    // Direct /api/health probe -> attaches x-shipyard-no-wake: 1
    calls.length = 0;
    const probeRes = await worker.fetch(new Request('https://shop.shipyard.dev/api/health'), env, ctx);
    expect(probeRes.status).toBe(200);
    await Promise.all(pending.splice(0));
    const backendCall = calls.find((c) => c.url.includes('control.shipyard.dev'));
    expect(backendCall?.headers.get('x-shipyard-no-wake')).toBe('1');

    // POST from curl/API client -> does NOT attach x-shipyard-no-wake so backend can wake
    calls.length = 0;
    const postRes = await worker.fetch(
      new Request('https://shop.shipyard.dev/api/orders', {
        method: 'POST',
        headers: { 'user-agent': 'curl/8.4.0' },
        body: '{}',
      }),
      env,
      ctx,
    );
    expect(postRes.status).toBe(200);
    await Promise.all(pending.splice(0));
    const postCall = calls.find((c) => c.url.includes('control.shipyard.dev'));
    expect(postCall?.headers.get('x-shipyard-no-wake')).toBeNull();
  });

  it('caches public GET /api/* responses, bypasses auth/private, and invalidates on writes', async () => {
    const store = new Map<string, { status: number; headers: Array<[string, string]>; body: string }>();
    const fakeCache = {
      async match(req: Request) {
        const entry = store.get(req.url);
        if (!entry) return undefined;
        return new Response(entry.body, { status: entry.status, headers: entry.headers });
      },
      async put(req: Request, res: Response) {
        const body = await res.text();
        store.set(req.url, {
          status: res.status,
          headers: Array.from(res.headers.entries()),
          body,
        });
      },
      async delete(req: Request) {
        return store.delete(req.url);
      },
    };
    const origCaches = (globalThis as unknown as { caches?: unknown }).caches;
    (globalThis as unknown as { caches: unknown }).caches = { default: fakeCache };

    let upstreamHits = 0;
    const telemetryEvents: Array<{ cache_hit_count: number }> = [];
    vi.spyOn(globalThis, 'fetch').mockImplementation(async (input, init) => {
      const url = String(input);
      if (url.endsWith('/internal/edge/telemetry')) {
        const parsed = JSON.parse(String(init?.body));
        telemetryEvents.push(...parsed.events);
        return new Response(JSON.stringify({ accepted: 1 }), { status: 200 });
      }
      upstreamHits += 1;
      if (url.includes('/private')) {
        return new Response('secret', {
          status: 200,
          headers: { 'cache-control': 'private, max-age=60' },
        });
      }
      return new Response(JSON.stringify({ hit: upstreamHits }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    });

    try {
      const env: Env = {
        ...makeEnv({
          'route:shop': {
            project_id: '22222222-2222-2222-2222-222222222222',
            mode: 'fullstack',
            active_deploy: 'p2/b2/',
            backend_url: 'https://control.shipyard.dev/apps/shop',
            strip_api_prefix: false,
            cache_enabled: true,
          },
        }),
        TELEMETRY_ENDPOINT: 'https://api.shipyard.dev/internal/edge/telemetry',
        EDGE_INTERNAL_SECRET: 'shared-secret',
      };

      const pending: Promise<unknown>[] = [];
      const ctx = {
        waitUntil(p: Promise<unknown>) {
          pending.push(p);
        },
      };

      // 1. First GET -> MISS and stored in cache
      const r1 = await worker.fetch(new Request('https://shop.shipyard.dev/api/todos'), env, ctx);
      expect(r1.status).toBe(200);
      expect(r1.headers.get('x-shipyard-cache')).toBe('MISS');
      expect(await r1.json()).toEqual({ hit: 1 });
      await Promise.all(pending.splice(0));

      // 2. Second GET -> HIT from cache (no upstream call)
      const r2 = await worker.fetch(new Request('https://shop.shipyard.dev/api/todos'), env, ctx);
      expect(r2.status).toBe(200);
      expect(r2.headers.get('x-shipyard-cache')).toBe('HIT');
      expect(await r2.json()).toEqual({ hit: 1 });
      expect(upstreamHits).toBe(1);
      await Promise.all(pending.splice(0));
      await flushEdgeTelemetry(env);
      expect(telemetryEvents[1].cache_hit_count).toBe(1);

      // 3. Authenticated request -> BYPASS
      const rAuth = await worker.fetch(
        new Request('https://shop.shipyard.dev/api/todos', {
          headers: { authorization: 'Bearer tok' },
        }),
        env,
        ctx,
      );
      expect(rAuth.headers.get('x-shipyard-cache')).toBe('BYPASS');
      expect(upstreamHits).toBe(2);

      // 4. Upstream Cache-Control: private -> BYPASS and not cached
      const rPriv = await worker.fetch(new Request('https://shop.shipyard.dev/api/private'), env, ctx);
      expect(rPriv.headers.get('x-shipyard-cache')).toBe('BYPASS');
      expect(store.has('https://shop.shipyard.dev/api/private')).toBe(false);

      // 5. PATCH /api/todos/42 -> invalidates parent /api/todos
      const rPatch = await worker.fetch(
        new Request('https://shop.shipyard.dev/api/todos/42', { method: 'PATCH', body: '{}' }),
        env,
        ctx,
      );
      expect(rPatch.status).toBe(200);
      await Promise.all(pending.splice(0));
      expect(store.has('https://shop.shipyard.dev/api/todos')).toBe(false);
    } finally {
      (globalThis as unknown as { caches: unknown }).caches = origCaches;
    }
  });

  it('pre-warms fullstack backends on real browser navigation and guards bots/probes', async () => {
    const calls: Array<{ url: string; method: string; headers: Headers }> = [];
    vi.spyOn(globalThis, 'fetch').mockImplementation(async (input, init) => {
      calls.push({
        url: String(input),
        method: init?.method ?? 'GET',
        headers: new Headers(init?.headers),
      });
      return new Response('ok', { status: 200 });
    });

    const env: Env = {
      ...makeEnv(
        {
          'route:shop': {
            project_id: '33333333-3333-3333-3333-333333333333',
            mode: 'fullstack',
            active_deploy: 'p3/b3/',
            backend_url: 'https://control.shipyard.dev/apps/shop',
            strip_api_prefix: false,
            cache_enabled: true,
          },
        },
        {
          'p3/b3/index.html': {
            body: '<html>shop</html>',
            contentType: 'text/html; charset=utf-8',
          },
        },
      ),
      TELEMETRY_ENDPOINT: 'https://api.shipyard.dev/internal/edge/telemetry',
      EDGE_INTERNAL_SECRET: 'shared-secret',
    };

    const pending: Promise<unknown>[] = [];
    const ctx = {
      waitUntil(p: Promise<unknown>) {
        pending.push(p);
      },
    };

    // Real browser navigation -> serves R2 + fires background wake
    const browserRes = await worker.fetch(
      new Request('https://shop.shipyard.dev/dashboard', {
        headers: {
          'user-agent': 'Mozilla/5.0 Chrome/124.0',
          'sec-fetch-mode': 'navigate',
          'sec-fetch-dest': 'document',
        },
      }),
      env,
      ctx,
    );
    expect(browserRes.status).toBe(200);
    await Promise.all(pending.splice(0));
    expect(
      calls.some(
        (c) =>
          c.url === 'https://api.shipyard.dev/internal/edge/wake/33333333-3333-3333-3333-333333333333' &&
          c.method === 'POST' &&
          c.headers.get('x-shipyard-internal-secret') === 'shared-secret',
      ),
    ).toBe(true);

    // Bot / curl request -> serves R2 but does NOT fire wake
    calls.length = 0;
    const botRes = await worker.fetch(
      new Request('https://shop.shipyard.dev/', {
        headers: {
          'user-agent': 'curl/8.4.0',
          'sec-fetch-mode': 'navigate',
        },
      }),
      env,
      ctx,
    );
    expect(botRes.status).toBe(200);
    await Promise.all(pending.splice(0));
    expect(calls.some((c) => c.url.includes('/internal/edge/wake/'))).toBe(false);

    // Direct /api/health probe -> attaches x-shipyard-no-wake: 1
    calls.length = 0;
    const probeRes = await worker.fetch(new Request('https://shop.shipyard.dev/api/health'), env, ctx);
    expect(probeRes.status).toBe(200);
    await Promise.all(pending.splice(0));
    const backendCall = calls.find((c) => c.url.includes('control.shipyard.dev'));
    expect(backendCall?.headers.get('x-shipyard-no-wake')).toBe('1');
  });

  it('batches repeated requests within 30s into a single telemetry POST', async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date('2026-12-28T12:00:00.000Z'));

    const sentBatches: Array<Array<{ project_id: string; request_count: number; status_2xx: number }>> = [];
    vi.spyOn(globalThis, 'fetch').mockImplementation(async (_input, init) => {
      const parsed = JSON.parse(String(init?.body));
      sentBatches.push(parsed.events);
      return new Response(JSON.stringify({ accepted: parsed.events.length }), { status: 200 });
    });

    const env: Env = {
      ...makeEnv(
        {
          'route:docs': {
            project_id: '11111111-1111-1111-1111-111111111111',
            mode: 'static',
            active_deploy: 'p1/b1/',
            backend_url: null,
            strip_api_prefix: false,
            cache_enabled: true,
          },
        },
        {
          'p1/b1/index.html': {
            body: '<html>ok</html>',
            contentType: 'text/html; charset=utf-8',
          },
        },
      ),
      TELEMETRY_ENDPOINT: 'https://api.shipyard.dev/internal/edge/telemetry',
      EDGE_INTERNAL_SECRET: 'shared-secret',
    };

    const pending: Promise<unknown>[] = [];
    const ctx = {
      waitUntil(promise: Promise<unknown>) {
        pending.push(promise);
      },
    };

    // 1. First request after idle flushes immediately.
    await worker.fetch(new Request('https://docs.shipyard.dev/'), env, ctx);
    await Promise.all(pending.splice(0));
    expect(sentBatches).toHaveLength(1);
    expect(sentBatches[0][0].request_count).toBe(1);

    // 2. Burst of 3 requests within 30s stays buffered in memory (no extra POSTs).
    vi.advanceTimersByTime(5_000);
    await worker.fetch(new Request('https://docs.shipyard.dev/'), env, ctx);
    await worker.fetch(new Request('https://docs.shipyard.dev/'), env, ctx);
    await worker.fetch(new Request('https://docs.shipyard.dev/'), env, ctx);
    await Promise.all(pending.splice(0));
    expect(sentBatches).toHaveLength(1);

    // 3. After 30s elapse, the next request flushes all 4 accumulated requests in one POST.
    vi.advanceTimersByTime(25_000);
    await worker.fetch(new Request('https://docs.shipyard.dev/'), env, ctx);
    await Promise.all(pending.splice(0));
    expect(sentBatches).toHaveLength(2);
    expect(sentBatches[1]).toHaveLength(1);
    expect(sentBatches[1][0].request_count).toBe(4);
    expect(sentBatches[1][0].status_2xx).toBe(4);
  });

  it('routes WebSocket upgrades and /socket.io/* to backend on fullstack projects with Upgrade headers intact', async () => {
    expect(isSocketIoPath('/socket.io')).toBe(true);
    expect(isSocketIoPath('/socket.io/')).toBe(true);
    expect(
      isWebSocketUpgrade(
        new Request('https://buzzer.shipyard.dev/socket.io/', {
          headers: { upgrade: 'websocket', connection: 'Upgrade' },
        }),
      ),
    ).toBe(true);

    const upstreamCalls: Array<{ url: string; headers: Headers }> = [];
    vi.spyOn(globalThis, 'fetch').mockImplementation(async (input, init) => {
      const headers = new Headers(init?.headers);
      upstreamCalls.push({ url: String(input), headers });
      if (headers.get('upgrade') === 'websocket') {
        return {
          status: 101,
          headers: new Headers({ upgrade: 'websocket', connection: 'Upgrade' }),
          webSocket: {},
        } as unknown as Response;
      }
      return new Response('0{"sid":"abc"}', { status: 200 });
    });

    const env = makeEnv(
      {
        'route:buzzer': {
          project_id: 'p-buzzer',
          mode: 'fullstack',
          active_deploy: 'p-buzzer/b1/',
          backend_url: 'https://api.shipyard.dev/apps/p-buzzer',
          strip_api_prefix: true,
          cache_enabled: true,
        },
        'route:docs': {
          project_id: 'p-docs',
          mode: 'static',
          active_deploy: 'p-docs/b1/',
          backend_url: null,
          strip_api_prefix: false,
          cache_enabled: true,
        },
      },
      {
        'p-buzzer/b1/index.html': {
          body: '<html>buzzer</html>',
          contentType: 'text/html; charset=utf-8',
        },
      },
    );

    // 1. Socket.IO WebSocket upgrade at /socket.io/ goes to backend with Upgrade + Connection preserved and no x-shipyard-no-wake
    const wsRes = await worker.fetch(
      new Request('https://buzzer.shipyard.dev/socket.io/?EIO=4&transport=websocket', {
        headers: {
          upgrade: 'websocket',
          connection: 'keep-alive, Upgrade',
          'user-agent': 'curl/8.4.0',
        },
      }),
      env,
    );
    expect(wsRes.status).toBe(101);
    expect(upstreamCalls).toHaveLength(1);
    expect(upstreamCalls[0].url).toBe(
      'https://api.shipyard.dev/apps/p-buzzer/socket.io/?EIO=4&transport=websocket',
    );
    expect(upstreamCalls[0].headers.get('upgrade')).toBe('websocket');
    expect(upstreamCalls[0].headers.get('connection')).toBe('Upgrade');
    expect(upstreamCalls[0].headers.get('x-shipyard-no-wake')).toBeNull();

    // 2. Socket.IO HTTP polling fallback at /socket.io/ also routes to backend (not R2 index.html)
    const pollRes = await worker.fetch(
      new Request('https://buzzer.shipyard.dev/socket.io/?EIO=4&transport=polling'),
      env,
    );
    expect(pollRes.status).toBe(200);
    expect(await pollRes.text()).toBe('0{"sid":"abc"}');

    // 3. Static-only projects reject WebSocket upgrades cleanly with 426
    const staticWs = await worker.fetch(
      new Request('https://docs.shipyard.dev/ws', {
        headers: { upgrade: 'websocket', connection: 'Upgrade' },
      }),
      env,
    );
    expect(staticWs.status).toBe(426);
  });
});
