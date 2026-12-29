import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const source = readFileSync(new URL("../crates/sp42-app/static/sw.js", import.meta.url), "utf8");

const wasm = "/sp42-app-0123456789abcdef_bg.wasm";
const script = "/sp42-app-0123456789abcdef.js";
const style = "/style-0123456789abcdef.css";
const icon = "/icons/sp42-icon-192.svg";
const types = { "/": "text/html", [wasm]: "application/wasm", [script]: "application/javascript",
  [style]: "text/css", [icon]: "image/svg+xml" };

function asset(path, body = "online", headers = {}) {
  return new Response(body, { headers: { "content-type": types[path], ...headers } });
}

function worker({ fetch, match, put, open, names = [], deleted = [] }) {
  const handlers = {};
  const warnings = [];
  const origin = "https://sp42.test";
  vm.runInNewContext(source, {
    URL, Response, fetch,
    caches: {
      keys: async () => names,
      delete: async name => deleted.push(name),
      open: open ?? (async () => ({
        match: match ?? (async () => undefined), put: put ?? (async () => {}),
        keys: async () => [],
      })),
    },
    console: { warn: (...args) => warnings.push(args.join(" ")) },
    self: {
      location: { origin }, registration: {}, clients: { claim() {}, matchAll: async () => [] },
      skipWaiting() {},
      addEventListener(name, callback) { handlers[name] = callback; },
    },
  });
  return (path, overrides = {}) => {
    const work = [];
    let response;
    const event = {
      request: { url: origin + path, method: "GET", ...overrides.request },
      preloadResponse: overrides.preload,
      waitUntil(task) { work.push(task); },
      respondWith(task) { response = task; },
    };
    handlers[overrides.event || "fetch"](event);
    return { response, work, warnings };
  };
}

async function denied() {
  throw new Error("sensitive exception");
}

for (const path of ["/", script, icon, style]) {
  test("cache rejection keeps the network response for " + path, async () => {
    const run = worker({ fetch: async () => asset(path), put: denied });
    const { response, work, warnings } = run(path, {
      request: { mode: path === "/" ? "navigate" : "same-origin" },
    });
    assert.equal(await (await response).text(), "online");
    await Promise.all(work);
    assert.deepEqual(warnings, ["Shell cache update failed"]);
  });
}

test("unavailable storage and preload fall back to the network", async () => {
  const run = worker({ fetch: async () => asset("/", "ok"), open: denied, match: denied });
  const result = run("/", { request: { mode: "navigate" }, preload: denied() });
  assert.equal((await result.response).status, 200);
  await Promise.all(result.work);
  assert.deepEqual(result.warnings, [
    "Navigation preload failed, retrying via fetch", "Shell cache update failed",
  ]);
});

test("a cache hit keeps the pending refresh alive until the write settles", async () => {
  let complete;
  let stored;
  const run = worker({
    match: async () => new Response("cached"),
    fetch: () => new Promise(resolve => { complete = resolve; }),
    put: async (_, response) => { stored = await response.text(); },
  });
  const { response, work } = run(wasm);
  assert.equal(await (await response).text(), "cached");
  assert.equal(work.length, 1);
  complete(asset(wasm, "fresh"));
  await Promise.all(work);
  assert.equal(stored, "fresh");
});

test("offline plus unreadable storage resolves to a controlled response", async () => {
  const run = worker({ fetch: denied, match: denied });
  const { response, warnings } = run("/", { request: { mode: "navigate" } });
  assert.equal((await response).status, 503);
  assert.deepEqual(warnings, [
    "Shell network request failed", "Shell cache read failed", "Shell cache read failed",
  ]);
});

test("no write for partial content or HEAD", async () => {
  let writes = 0;
  const run = worker({
    fetch: async request => new Response(null, { status: request.method === "HEAD" ? 200 : 206 }),
    put: async () => { writes++; },
  });
  assert.equal(run(icon, { request: { method: "HEAD" } }).response, undefined);
  {
    const { response, work } = run(icon);
    assert.ok((await response).ok);
    await Promise.all(work);
  }
  assert.equal(writes, 0);
});

test("private, unrecognized, signed and cross-origin requests bypass the worker", () => {
  const run = worker({ fetch: denied, open: denied });
  for (const path of ["/operator/live/enwiki", "/wikis", "/auth/session", "/runtime-config.js",
    "/dev/auth/session", "/debug", "/files/private.svg", "/?wiki=enwiki", wasm + "?private",
    "/api/action", "/other.js", "/data.json", "/oauth/callback?code=private"]) {
    assert.equal(run(path, { request: { mode: "navigate" } }).response, undefined, path);
  }
  for (const request of [{ method: "POST" }, { url: "https://other.test" + icon },
    { headers: new Headers({ Authorization: "private" }) }, { headers: new Headers({ Range: "bytes=0-5" }) }]) {
    assert.equal(run(icon, { request }).response, undefined);
  }
});

test("private, redirected, variant, HTML fallback and no-store results are never retained", async () => {
  const redirected = asset(wasm);
  Object.defineProperty(redirected, "redirected", { value: true });
  for (const reply of [redirected, asset("/"), asset(wasm, "", { "cache-control": "private" }),
    asset(wasm, "", { vary: "Accept-Encoding, Cookie" }), asset(wasm, "", { "cache-control": "no-store" })]) {
    let writes = 0;
    const run = worker({ fetch: async () => reply, put: async () => { writes++; } });
    const result = run(wasm);
    assert.equal(await result.response, reply);
    await Promise.all(result.work);
    assert.equal(writes, 0);
  }
});

test("activation retires only SP42 shell versions", async () => {
  const deleted = [];
  const run = worker({ names: ["sp42-shell-old", "other-app", "sp42-shell-2026-12-29.1"], deleted });
  await Promise.all(run("/", { event: "activate" }).work);
  assert.deepEqual(deleted, ["sp42-shell-old"]);
});

test("bounded updates omit credentials and evict only old hashed assets", async () => {
  const removed = [];
  const url = "https://sp42.test";
  const keys = [icon, ...Array.from({ length: 14 }, (_, i) =>
    "/style-" + i.toString(16).padStart(16, "0") + ".css")].map(path => ({ url: url + path }));
  const queries = [];
  const run = worker({
    fetch: async (_, options) => {
      queries.push(options.credentials);
      return asset(style);
    },
    open: async () => ({
      match: async () => undefined, keys: async () => keys, put: async path => queries.push(path),
      delete: async key => removed.push(key.url),
    }),
  });
  const result = run(style);
  await result.response;
  await Promise.all(result.work);
  assert.deepEqual(queries, ["omit", style]);
  assert.deepEqual(removed, keys.slice(1, 3).map(key => key.url));
});

test("preload is never written to the public shell", async () => {
  let writes = 0;
  const run = worker({ fetch: denied, put: async () => { writes++; } });
  const result = run("/", { preload: asset("/", "session"), request: { mode: "navigate" } });
  assert.equal(await (await result.response).text(), "session");
  await Promise.all(result.work);
  assert.equal(writes, 0);
});

test("prepaint theme migration agrees with the browser theme adapter", () => {
  const html = readFileSync(new URL("../index.html", import.meta.url), "utf8");
  const boot = html.match(/<script>([\s\S]*?)<\/script>/)[1];
  for (const [value, expected] of [["light", "light"], ["v1:light", "light"],
    ["v2:light", "dark"], ["dark", "dark"], ["v1:dark", "dark"], [null, "dark"]]) {
    let selected = "dark";
    vm.runInNewContext(boot, {
      localStorage: { getItem: () => value },
      document: { documentElement: { setAttribute: (_, theme) => { selected = theme; } } },
    });
    assert.equal(selected, expected);
  }
});
