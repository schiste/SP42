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
    await fetch("/render-passed", { method: "POST" });
  } catch (error) {
    await fail(error);
  }
})();
