// SP42 Service Worker
// App-shell caching only. No auth, coordination, debug, or API responses are cached.

const SW_VERSION = "2026-12-29.1";
const CACHE_NAME = `sp42-shell-${SW_VERSION}`;
const OFFLINE_FALLBACK = "/offline.html";
const SHELL_ASSETS = [
  "/",
  "/manifest.json",
  OFFLINE_FALLBACK,
  "/icons/sp42-icon-192.svg",
  "/icons/sp42-icon-512.svg",
  "/icons/sp42-icon-maskable.svg",
];

// Trunk emits one script, one Wasm and one stylesheet per build. Keep enough
// releases for older tabs, including clients controlled during an upgrade.
const BUNDLE = /^\/(?:sp42-app-[a-f0-9]{16}(?:\.js|_bg\.wasm)|style-[a-f0-9]{16}\.css)$/;
const MAX_BUNDLES = 12;

function shellPath(request) {
  if (request.method !== "GET" || request.headers?.has("authorization") ||
      request.headers?.has("range")) return null;
  const url = new URL(request.url);
  if (url.origin !== self.location.origin || url.search || url.hash) return null;
  return SHELL_ASSETS.includes(url.pathname) || BUNDLE.test(url.pathname) ? url.pathname : null;
}

function cacheable(response, path) {
  if (response.status !== 200 || response.redirected) return false;
  const policy = response.headers.get("cache-control") || "";
  const vary = response.headers.get("vary") || "";
  if (/\b(private|no-store)\b/i.test(policy) || /\*|\b(cookie|authorization)\b/i.test(vary)) return false;
  // A missing file can resolve to the SPA HTML fallback. Do not retain it
  // under the immutable asset's name.
  const mime = (response.headers.get("content-type") || "").split(";")[0].trim();
  if (path.endsWith(".wasm")) return mime === "application/wasm";
  if (path.endsWith(".js")) return ["application/javascript", "text/javascript"].includes(mime);
  if (path.endsWith(".css")) return mime === "text/css";
  if (path.endsWith(".svg")) return mime === "image/svg+xml";
  if (path === "/manifest.json") return ["application/manifest+json", "application/json"].includes(mime);
  return mime === "text/html";
}

self.addEventListener("install", (event) => {
  event.waitUntil(
    (async () => {
      const cache = await caches.open(CACHE_NAME);
      await Promise.all(SHELL_ASSETS.map(async (path) => {
        const response = await fetch(path, { credentials: "omit", redirect: "error" });
        if (!response.ok) throw new Error("Shell asset unavailable");
        if (cacheable(response, path)) await cache.put(path, response);
      }));
      await self.skipWaiting();
    })(),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    (async () => {
      const cacheNames = await caches.keys();
      await Promise.all(
        cacheNames
          .filter((name) => name.startsWith("sp42-shell-") && name !== CACHE_NAME)
          .map((name) => caches.delete(name)),
      );

      if (self.registration.navigationPreload) {
        try {
          await self.registration.navigationPreload.enable();
        } catch (_) {
          console.warn("Navigation preload unavailable, using fetch");
        }
      }

      await self.clients.claim();
      await notifyClients({
        type: "SP42_SW_ACTIVE",
        version: SW_VERSION,
        cache: CACHE_NAME,
      });
    })(),
  );
});

self.addEventListener("message", (event) => {
  const type = event.data && event.data.type;

  if (type === "SKIP_WAITING") {
    event.waitUntil(self.skipWaiting());
    return;
  }

  if (type === "GET_VERSION" && event.ports && event.ports[0]) {
    event.ports[0].postMessage({
      type: "SP42_SW_VERSION",
      version: SW_VERSION,
      cache: CACHE_NAME,
    });
    return;
  }

  if (type === "CLIENT_READY") {
    event.waitUntil(
      notifyClients({
        type: "SP42_SW_CLIENT_READY",
        version: SW_VERSION,
      }),
    );
  }
});

self.addEventListener("fetch", (event) => {
  const path = shellPath(event.request);
  if (!path) return;
  if (path === "/") {
    if (event.request.mode === "navigate") event.respondWith(navigation(event));
    return;
  }
  event.respondWith(BUNDLE.test(path) ? staleWhileRevalidate(event) : cacheFirst(event));
});

// Storage failures must not replace a successful response with an offline page.
// Keep URLs, request data and browser exception messages out of diagnostics.
async function cachedResponse(request) {
  try {
    const cache = await caches.open(CACHE_NAME);
    return await cache.match(request);
  } catch (_) {
    console.warn("Shell cache read failed");
    return undefined;
  }
}

async function storeResponse(request, response) {
  const path = shellPath(request);
  if (!path || !cacheable(response, path)) return;
  try {
    const copy = response.clone();
    const cache = await caches.open(CACHE_NAME);
    // Never persist request headers. Keys are canonical public shell paths.
    await cache.put(path, copy);
    if (BUNDLE.test(path)) {
      const bundles = (await cache.keys()).filter(key => BUNDLE.test(new URL(key.url).pathname));
      await Promise.all(bundles.slice(0, -MAX_BUNDLES).map(key => cache.delete(key)));
    }
  } catch (_) {
    console.warn("Shell cache update failed");
  }
}

async function networkResponse(request) {
  try {
    return await fetch(request, { credentials: "omit" });
  } catch (error) {
    if (error?.name !== "AbortError") console.warn("Shell network request failed");
    return undefined;
  }
}

async function navigation(event) {
  try {
    const preload = await event.preloadResponse;
    // Preload may have included cookies. Never persist that response.
    if (preload) return preload;
  } catch (_) {
    console.warn("Navigation preload failed, retrying via fetch");
  }
  const response = await networkResponse(event.request);
  if (response) {
    event.waitUntil(storeResponse(event.request, response));
    return response;
  }
  const cached = await cachedResponse("/");
  if (cached) return cached;
  const offline = await cachedResponse(OFFLINE_FALLBACK);
  if (offline) return offline;
  return new Response("SP42 is offline.", {
    status: 503,
    headers: { "Content-Type": "text/plain; charset=utf-8" },
  });
}

async function staleWhileRevalidate(event) {
  const cached = cachedResponse(shellPath(event.request));
  const refresh = networkResponse(event.request);
  // A cache hit resolves respondWith early. Keep the refresh alive independently.
  event.waitUntil(refresh.then((response) =>
    response ? storeResponse(event.request, response) : undefined,
  ));
  return (await cached) ?? (await refresh) ?? new Response("", { status: 503 });
}

async function cacheFirst(event) {
  const cached = await cachedResponse(shellPath(event.request));
  if (cached) return cached;

  const response = await networkResponse(event.request);
  if (!response) return new Response("", { status: 503 });
  event.waitUntil(storeResponse(event.request, response));
  return response;
}

async function notifyClients(message) {
  const clients = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
  await Promise.all(
    clients.map((client) => {
      client.postMessage(message);
    }),
  );
}
