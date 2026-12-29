import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const source = readFileSync(new URL("../crates/sp42-app/static/sw.js", import.meta.url), "utf8");

function worker({ fetch, match, put, open }) {
  const handlers = {};
  const warnings = [];
  const origin = "https://sp42.test";
  vm.runInNewContext(source, {
    URL, Response, fetch,
    caches: {
      match: match ?? (async () => undefined),
      open: open ?? (async () => ({ put: put ?? (async () => {}) })),
    },
    console: { warn: (...args) => warnings.push(args.join(" ")) },
    self: {
      location: { origin },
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
    handlers.fetch(event);
    return { response, work, warnings };
  };
}

async function denied() {
  throw new Error("sensitive exception");
}

for (const path of ["/", "/shell.js", "/icons/icon.svg", "/style.css"]) {
  test("cache rejection keeps the network response for " + path, async () => {
    const run = worker({ fetch: async () => new Response("online"), put: denied });
    const { response, work, warnings } = run(path + "?private", {
      request: { mode: path === "/" ? "navigate" : "same-origin" },
    });
    assert.equal(await (await response).text(), "online");
    await Promise.all(work);
    assert.deepEqual(warnings, ["Shell cache update failed"]);
  });
}

test("unavailable storage and preload fall back to the network", async () => {
  const run = worker({ fetch: async () => new Response("ok"), open: denied, match: denied });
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
  const { response, work } = run("/app.wasm");
  assert.equal(await (await response).text(), "cached");
  assert.equal(work.length, 1);
  complete(new Response("fresh"));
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
  for (const method of ["GET", "HEAD"]) {
    const { response, work } = run("/a.png", { request: { method } });
    assert.ok((await response).ok);
    await Promise.all(work);
  }
  assert.equal(writes, 0);
});
