// Loaded by Node before the Wasm and service worker test runners.
process.on("warning", warning => {
  if (warning.name === "MaxListenersExceededWarning") throw warning;
});

if (require.main === module) {
  const { spawnSync } = require("node:child_process");
  const assert = require("node:assert/strict");
  const probe = spawnSync(process.execPath, ["--require", __filename, "-e", `
    const events = new (require("node:events").EventEmitter)();
    events.setMaxListeners(1);
    events.on("data", () => {});
    events.on("data", () => {});
  `], { encoding: "utf8" });
  assert.equal(probe.error, undefined);
  assert.equal(probe.status, 1);
  assert.match(probe.stderr, /MaxListenersExceededWarning/);
  console.log("Listener limit regression self-test passed");
}
