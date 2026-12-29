// Served only by the loopback Chrome fixture in test-bootstrap-overlap.py.
(async () => {
  const waitFor = async (probe, label) => {
    const end = performance.now() + 10000;
    while (performance.now() < end) {
      const match = probe();
      if (match) return match;
      await new Promise(resolve => setTimeout(resolve, 25));
    }
    throw new Error("Missing " + label);
  };
  const button = label => waitFor(() => [...document.querySelectorAll("button,a")]
    .find(el => el.textContent.trim().startsWith(label)), label);
  const field = id => waitFor(() => document.getElementById(id), id);
  const input = (element, value) => {
    element.value = value;
    element.dispatchEvent(new Event("input", { bubbles: true }));
  };
  const fail = message => fetch("/render-failed", { method: "POST", body: String(message) });
  window.addEventListener("error", event => fail(event.message));
  window.addEventListener("unhandledrejection", event => fail(event.reason));
  try {
    (await button("Citations")).click();
    input(await field("citation-title"), "Fixture article");
    (await button("Verify")).click();
    await waitFor(() => document.querySelectorAll(".sp42-result-disclosure").length === 2, "groups");
    const [active, collapsed] = document.querySelectorAll(".sp42-result-disclosure");
    const count = group => group.querySelectorAll(".sp42-result-card").length;
    if (count(active) !== 30 || count(collapsed) !== 0) {
      throw new Error("Initial row counts " + [count(active), count(collapsed)]);
    }
    (await button("Edit article text")).click();
    const editor = await field("sp42-citation-edit-1");
    input(editor, "Unsaved change");
    for (const next of [60, 90, 101]) {
      (await button("Show more")).click();
      await waitFor(() => count(active) === next, next + " visible rows");
    }
    collapsed.querySelector("summary").click();
    await waitFor(() => count(collapsed) === 1, "deferred supported card");
    if (editor !== await field(editor.id) || editor.value !== "Unsaved change") {
      throw new Error("Expanding findings reset the editor");
    }
    // Restore the same document after the session changed in another tab.
    // Saved shell preferences may survive. The old editor and diagnostics may not.
    const diagnostics = ["DEV_AUTH_BOOTSTRAP", "COORDINATION_ROOMS", "RUNTIME_STATUS",
      "SERVER_DEBUG", "BOOTSTRAP_ERRORS"].map(name => "__SP42_" + name + "__");
    const seed = () => diagnostics.forEach(key => { window[key] = ["first session"]; });
    const checkCleared = () => {
      if (editor.isConnected || diagnostics.some(key => window[key] !== undefined)) {
        throw new Error("Workspace or session diagnostics survived");
      }
    };
    seed();
    document.cookie = "restored=yes; path=/";
    window.dispatchEvent(new PageTransitionEvent("pageshow", { persisted: true }));
    await waitFor(() => document.body.innerText.includes("Second"), "replacement account");
    checkCleared();
    (await button("Citations")).click();
    if ((await field("citation-title")).value === "Fixture article" || document.getElementById(editor.id)) {
      throw new Error("Prior draft restored in another account");
    }
    seed();
    const logout = await button("Log out");
    for (let i = 0; i < 10; i++) logout.click();
    await waitFor(() => document.body.innerText.includes("Sign in to continue"), "login view");
    checkCleared();
    if (document.getElementById("citation-title")) throw new Error("Draft remained after logout");
    await fetch("/render-passed", { method: "POST" });
  } catch (error) {
    await fail(error);
  }
})();
