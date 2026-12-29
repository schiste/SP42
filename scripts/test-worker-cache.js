// Real CacheStorage, registration and fetch interception on a loopback origin.
(async () => {
  const check = (condition, message) => { if (!condition) throw new Error(message); };
  try {
    await caches.open("other-app");
    const legacy = await caches.open("sp42-shell-legacy");
    const endpoint = "/operator/live/enwiki";
    await legacy.put(endpoint, new Response("prior-user"));
    document.cookie = "fixture=first; path=/";
    const controlled = new Promise(resolve => {
      navigator.serviceWorker.addEventListener("controllerchange", resolve, { once: true });
    });
    await navigator.serviceWorker.register("/sw.js");
    await navigator.serviceWorker.ready;
    if (!navigator.serviceWorker.controller) await controlled;
    const names = await caches.keys();
    check(names.includes("other-app"), "Unrelated cache removed");
    check(!names.includes("sp42-shell-legacy"), "Previous shell survived activation");
    const shells = names.filter(name => name.startsWith("sp42-shell-"));
    check(shells.length === 1, "Expected exactly one current shell");
    const shell = await caches.open(shells[0]);
    const initial = await shell.keys();
    check(initial.some(key => new URL(key.url).pathname === "/"), "Public offline shell missing");
    for (const identity of ["first", "second"]) {
      document.cookie = "fixture=" + identity + "; path=/";
      for (const path of [endpoint, "/runtime-config.js", "/icons/user.svg", "/?wiki=enwiki"]) {
        const response = await fetch(path, { cache: "reload" });
        check(await response.text() === "fixture=" + identity, "Stale response for " + path);
      }
    }
    const asset = "/sp42-app-0123456789abcdef.js";
    const text = await (await fetch(asset)).text();
    check(text === "public", "Authenticated shell fetch");
    const deadline = performance.now() + 5000;
    while (!await shell.match(asset) && performance.now() < deadline) {
      await new Promise(resolve => setTimeout(resolve, 20));
    }
    const keys = await shell.keys();
    check(keys.length === initial.length + 1 && await shell.match(asset), "Non-shell entries retained");
    check(!await shell.match(endpoint), "Private route cached");
    check(!keys.some(key => new URL(key.url).search), "Query parameters persisted");
    await fetch("/fixture-passed", { method: "POST" });
  } catch (error) {
    await fetch("/fixture-failed", { method: "POST", body: String(error) });
  }
})();
