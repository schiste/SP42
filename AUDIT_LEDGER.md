# SP42 audit ledger

Baseline `schiste/SP42` · `main` · `e57d72fbe3f48507413c2801418caa015507706a`

Work on one topic at a time in the order below. Check an item only after **A** (read-only discovery and design), **B** (a static gate under two seconds with a failing example), **C** (remediation in batches of 3–5 files) and **D** (type checks, unit and integration tests, gate and diff review). Preserve routes, wire formats, data schemas and public APIs. Review diffs for contract changes, races and hidden errors before committing.

Green topics go directly to a worker. For Yellow topics, scope each turn to one directory or module and use maximum effort for discovery, then extra high for patching. For Red topics, record the proposed transitions or interfaces and obtain frontier planner or human review before a lightweight worker proceeds beyond A.

## Wave 1 · Subtract first

- [ ] #4 Dead code, zombie exports and orphan artifacts — Green · A–D verified locally, merge pending
- [ ] #13 Bundle, dependency and supply-chain bloat — Green

## Wave 2 · Trust and architectural boundaries

- [ ] #11 Configuration hygiene and secret isolation — Green
- [ ] #5 Type safety and boundary validation — Green
- [ ] #12 Redundant defensive checks — Green
- [ ] #14 Architectural layer violations — Red

## Wave 3 · Domain correctness and concurrency

- [ ] #1 Implicit state machines and lifecycle flags — Red
- [ ] #7 Error swallowing and silent failures — Green
- [ ] #8 Races and concurrency hazards — Red
- [ ] #9 Duplicate business logic and semantic drift — Red

## Wave 4 · Latency, CPU and memory

- [ ] #2 Memory leaks and resource cleanup — Yellow
- [ ] #3 Data fetching, I/O cascades and sequential async work — Yellow
- [ ] #6 Over-fetching and payload bloat — Green
- [ ] #10 CPU hotspots and render thrashing — Yellow
- [ ] #15 Cache invalidation, stampedes and memory bounds — Yellow

## #4 · Phase A — Discovery manifest

**Phase A snapshot.** Discovery only. No source, manifests, tests, gates or CI configuration changed. Line numbers refer to the baseline above. Findings distinguish proven dead paths from possible external APIs and test-only use.

### Scope and evidence

- **Build and checks.** No JavaScript package manifest. `Cargo.toml:1–30,68–72` defines 21 workspace members (including `xtask`), Rust 2024, denied warnings and pedantic Clippy. `rust-toolchain.toml:2–5` pins 1.96.0 and wasm32. Tauri has a separate workspace in `crates/sp42-desktop/src-tauri`. See `.cargo/config.toml:1–5` and `.github/workflows/ci.yml:88–121,195–199` for rustfmt, locked host builds, Wasm, tests, Clippy, docs, policy checks and desktop builds. `cargo ci-test` covers the host workspace including `crates/sp42-server/tests/operator_live.rs`. `scripts/check-wasm-tests.sh:37` runs wasm-pack under Node.
- **Module inventory.** Parsed workspace membership and walked file-backed Rust module declarations from 28 library, binary, build-script and integration-test roots, including the nested desktop workspace. Followed both `name.rs` and `name/mod.rs` across configurations. **213 of 214** tracked Rust files linked, with one orphan. Checked path attributes, includes, names, aliases, macros, test callers and configuration separately. A module edge alone does not establish a runtime call.
- **Server.** `Procfile:1` → `crates/sp42-server/src/main.rs:288,334–341` → `ingestion_supervisor.rs:38–48` and `routes.rs:51,89–102`. All eight route groups compose into the router, with 52 route registrations plus a conditional root fallback. No unmounted handler identified. No separate ORM model registry or migration entry point found.
- **Other roots.** Under `crates/`, `sp42-cli/src/main.rs:626–678` dispatches eight commands. `sp42-mcp/src/main.rs:12–15` serves stdio and `sp42-mcp/src/server.rs:87,90,105,130,154,200` registers four tools by macro. Preserve the desktop launcher at `sp42-desktop/src/main.rs:33`, Tauri entry at `sp42-desktop/src-tauri/src/main.rs:6`, build scripts, shell CLIs and `xtask/src/main.rs:44`.
- **Web.** `Trunk.toml:1–6` → `index.html:28–34` → `crates/sp42-app/src/lib.rs:26–42,53–56` → `app.rs:488–500`. Patrol, Article and Citation all mount. The manifest, service worker, offline HTML, CSS and all three icons have consumers (`crates/sp42-app/static/sw.js:6–14`, `crates/sp42-ui/static/manifest.json:57–76`). No orphan static file identified.

### Confirmed orphan and unreachable code

**Orphan.** `crates/sp42-app/src/components/debug_panel.rs:15,55,72–96` defines `DebugPanel`, a private summarizer and a Wasm test. No module declaration in `components/mod.rs:5–19`, alternate inclusion or consumer. The test at line 78 cannot run. Retire the file after checking whether its assertions still apply to a live component. Preserve the independently mounted `InspectorFeed` in `components/shell_state_panel.rs:47,57`.

**Contradictory target guards.** `crates/sp42-app/src/lib.rs:18–23` includes components, pages and platform only on wasm32. The 69 inner `#[cfg(not(target_arch = "wasm32"))]` sites below therefore cannot compile on any target. They create untestable alternate implementations. Remove only the listed non-Wasm items or blocks and associated dead imports. Keep the actual Wasm implementations and the host binary entry at `main.rs:6–7`. Paths below start at `crates/sp42-app/src/`.

| File and guard lines | Unreachable behavior | Sites |
|---|---|---:|
| `components/filter_bar.rs:345,359,373` | Event target stubs | 3 |
| `pages/article.rs:342` | Input stub | 1 |
| `pages/citation.rs:1377,1397,1415` | Input, textarea and select stubs | 3 |
| `pages/patrol/revision_artifacts.rs:243,512` | Host-only effect branches | 2 |
| `platform/article.rs:20` | Article inventory fallback | 1 |
| `platform/auth.rs:327` | Callback fallback | 1 |
| `platform/bootstrap.rs:64` | Alternate bootstrap snapshot | 1 |
| `platform/citation.rs:39,73,111,143` | Report, verification and proposal stubs | 4 |
| `platform/config.rs:41,50,83,124,177,187` | Wiki, deployment and origin fallbacks | 6 |
| `platform/console.rs:11,19,27` | No-op loggers | 3 |
| `platform/coordination.rs:294,299,306,311` | Snapshot, room and inspection stubs | 4 |
| `platform/debug.rs:126,131,136,143` | Debug, capabilities and history stubs | 4 |
| `platform/eventstream.rs:132,135` | Alternate handle and startup stub | 2 |
| `platform/globals.rs:10,22,34,46,64,76,104` | Browser and status stubs | 7 |
| `platform/http.rs:134,144,172` | GET, DELETE and POST stubs | 3 |
| `platform/live.rs:48,67,87,107,128` | Live view and diff stubs | 5 |
| `platform/pwa.rs:390,475,529,534,539,554,565,575,585,636,685,741,784,796,855,893,916,944,986` | Browser, install and service worker fallbacks | 19 |

### Redundant internal code and stale suppressions

Paths start at `crates/`. Keep the surrounding behavior and all public signatures.

| Location | Evidence and risk | Proposed action after gate |
|---|---|---|
| `sp42-cli/src/main.rs:791–797` | A parser length exemption now covers a six-line options converter, hiding future lint failures. | Drop only the obsolete attribute and rationale. |
| `sp42-assessment/src/copy.rs:162–166` | Every iteration discards its index. The index suggests positional logic where none exists. | Iterate over the split words directly, preserving separator handling. |
| `sp42-fetch/src/client.rs:534–536` | Test discards a binding immediately before using its port. This obscures the server lifetime. | Remove only the discard. Preserve the local server and assertions. |
| `sp42-app/src/lib.rs:33,59–128` | Startup discards 60 function items without invoking them. This obscures actual callers. | Retire the private warm-up and call. Move any deliberate signature checks to Wasm tests. Keep bootstrap, mounting and public functions. |
| `sp42-app/src/components/diff_viewer.rs:36–39,151` | A lint waiver and dummy tuple suggest dead editing state. The signals are used at 247 and 304. `EditAction` is created at 1279 and read in `pages/patrol/revision_artifacts.rs:376–393`. | Remove stale commentary, waiver and tuple only. Preserve the live edit flow. |
| `sp42-app/src/components/diff_viewer.rs:251,276,555,881–937` | Private renderers forward an enumerated index and mode to ignored cell arguments. | Remove the unused parameters and enumeration. Retain mode in row construction at 252 and 277. |
| `sp42-app/src/components/diff_viewer.rs:1155–1158` | Suppressed unused `JsCast` import in a function with no cast. | Drop the local import and waiver. Preserve the separate import at 1210 for `dyn_into`. |
| `sp42-app/src/components/context_header.rs:39–44` | Discarding a copied revision ID registers no reactive dependency. It suggests a reset on revision change. | Remove the discarded ID and its binding. Test revision switching before changing the effect itself. |
| `sp42-app/src/platform/runtime.rs:428–438,451–455` | Two unit values go unused, two constructor pointers are never called and a freshly owned Arc cannot have zero strong references. The alternate status is unreachable. | Preserve the `memory` result and real browser checks. Remove dummy bindings and the redundant allocation. Move any required compile checks to tests. |

### CSS candidates — high static confidence

Compared 292 distinct private class names in `crates/sp42-ui/static/style.css` to exact tokens in linked Rust, HTML and service worker source. Inspected class assembly, templates and non-CSS matches. **23 class names** had no matching producer. The risk is shipping obsolete styles and editing rules that no longer control the UI. Before pruning, check runtime DOM output in both themes, including keyboard focus and the shared selector lists. Lines and suffixes below refer to that stylesheet and omit the common `.sp42-` prefix.

| Lines | Unmatched class suffixes | Proposed change |
|---|---|---|
| 260 | `action-buttons` | Remove the unused wrapper rule. Keep `action-bar`. |
| 327,333,339,348,355 | `navigation-item-top`, `navigation-score`, `navigation-title`, `navigation-item-meta`, `navigation-group-count` | Remove old item internals. Keep the item, score tones and focus states. |
| 364,374 | `context-sidebar`, `context-sidebar-empty` | Retire the sidebar rules. Preserve the context header. |
| 561,568,575,585,2586,2590 | `filter-label`, `filter-checkbox`, `filter-select`, `filter-separator` | Remove obsolete controls and only their selector arms. Preserve input, select and checkbox focus styles at 2587–2589. |
| 647,648,660,665,669,674,679,685 | `context-score`, `context-separator`, `context-user`, `context-signals`, `context-link` | Drop stale rules and only the first two hover/focus arms. Keep `context-score-button` and `score` at 649–657, emitted by `src/primitives/data_display.rs:82,252` in sp42-ui. |
| 751,757 | `score-display`, `score-label` | Retire the old score block. |
| 2443,2448,2457 | `inspector-feed`, `inspector-entry`, `inspector-entry-text` | Retire old classes. The live feed uses Stack, Card and Text in `crates/sp42-app/src/components/inspector_feed.rs:31–65`. |
| 2493 | `grid-center` | Remove the single unused utility rule. |

### Review only — preserve contracts

A missing local caller cannot establish downstream disuse. No public deletion or schema change is proposed. Paths start at `crates/` unless stated otherwise.

| Location | Finding and risk | Disposition |
|---|---|---|
| `sp42-assessment/src/copy.rs:144`, `sp42-platform/src/branding.rs:6`, `sp42-citation/src/citation_finding.rs:18` | `BOOK_LOOKUP_FAILED`, `OAUTH_APP_NAME` and `is_support` have no named consumers beyond declarations or exports. Similar labels and predicates may have different semantics. | Retain pending API and intended-use review. |
| `sp42-coordination/src/runtime.rs:256`, `sp42-coordination/src/state.rs:64,83`, `sp42-live/src/recent_changes.rs:40` | `resolve_race`, `presence_actors`, `race_resolution` and `with_continue` have no named callers. | Verify downstream consumers before any deprecation. Preserve event and pagination behavior. |
| `sp42-platform/src/errors.rs:112,129`, `sp42-platform/src/routes.rs:177,182,187,192,207` | `DiffError`, `UserAnalysisError`, four storage path builders and the WebSocket builder have no named callers. Their exports and corresponding routes are separate concerns. | Keep these types and builders. Test URL agreement with live routes at `sp42-server/src/routes.rs:157,222–234`. |
| `sp42-mcp/src/lib.rs:3–9,80,246–251` | `PanelConfig` has test-only uses. The module header still describes active transport and handlers as future work. | Preserve serialized shape. Correct the outdated description separately. |
| `sp42-app/src/platform/auth.rs:283,293,308,383`, `coordination.rs:63,261,273,283`, `debug.rs:107`, `globals.rs:110`, `pwa.rs:861,951` in the same folder | The only non-definition Rust references found for these 12 helpers are discarded in the warm-up. | Review as public browser utilities. Removing the warm-up does not authorize removing the exports. |
| `sp42-app/src/platform/debug.rs:82,117`, `sp42-app/src/platform/live.rs:57` | No in-tree calls to `preview_dev_action_history`, `fetch_dev_action_history` or `fetch_diff`. Host stub definitions do not count as calls. | Preserve APIs and corresponding server routes. Check external use. |
| `sp42-app/src/inspector.rs:65,93,111,137,208,272,281`, `sp42-app/src/platform/runtime.rs:412,427` | Inspector helpers and runtime status preview chain have test coverage but no application caller found. | Retain host and Wasm tests. Confirm downstream use before moving test helpers. |
| `sp42-ui/src/primitives/overlay.rs:42,68`, `sp42-ui/src/primitives/feedback.rs:152,166`, `sp42-ui/src/lib.rs:17,20` | Modal and ErrorState are constructed by primitive tests at `primitives/tests.rs:415,429`. CSS constants have no Rust consumer. | Preserve the design-system API, aliases and Trunk stylesheet. |
| `sp42-ui/static/style.css:29,129` | No local CSS consumer of `--text-muted`. The token is documented in repository file `docs/platform/FRONTEND_DESIGN_CONTRACT.md:367`. | Exclude from pruning pending contract review. |
| `sp42-core/Cargo.toml:35–36` | A dev feature exposes fixtures to domain tests that moved out. The remaining facade doctest does not use them. Removing it could uncover cross-crate test assumptions. | Recheck isolated doctests and workspace feature resolution before dropping only this activation. Keep the feature and facade. |

### Exclusions and checkpoint

- Keep macro-registered handlers, Wasm startup, Leptos callbacks, Tauri conventions, Serde fields and build roots. Preserve the ADR-0013 compatibility facade at `crates/sp42-core/src/lib.rs:33–39` and intentional UI re-exports. No confirmed fully rolled-out feature flag, commented-out executable block or orphan ORM entity surfaced. Test fixtures, generated files and the documented historical `attic/` are outside the deletion list.
- **Phase A checks.** Read-only module traversal, conditional compilation checks, exact-name searches, route and asset tracing, and source review. The existing `./scripts/check-design-system.sh` passed in about 0.23 s. It enforces selector naming at lines 162–176 and does not check selector use.
- **Phase A limits.** Aethyme broker and Explore were unavailable. Used a dedicated local branch in a fresh clone. Cargo and Rust were unavailable. No compilation, test execution or runtime DOM coverage was performed. Static caller results are bounded to this checkout.

### #4 B · Regression checks

The CI workflow runs each script with `--self-test` and again against the checkout. The table shows observed counts using the same scripts against the original tree and the cleaned tree. The entire local CI step took 1.08 s, including self-tests. Cargo and Clippy remain separate. Counts measure distinct rules and may overlap.

| Command under `scripts/` | Before | After | Detection boundary |
|---|---:|---:|---|
| `python3 check-rust-modules.py` | 70 | 0 | Conventional Cargo roots, literal file modules, simple path and include forms, direct wasm32 target predicates. No macro expansion. |
| `python3 check-unused-bindings.py` | 71 | 0 | Simple discards, unused type probes and selected lint waivers in rustfmt output. Excludes fallible calls, trait parameters and by-value tuples. |
| `python3 check-unused-css.py` | 23 | 0 | Exact class literals in the browser sources. Keep variant names whole in class builders. A matching string alone cannot establish runtime use. |

### #4 C · Changes and exclusions

- Removed 69 impossible branches and the orphan panel. Its test covered the panel's private summarizer. Live feed classification tests remain. Kept the host entry, Wasm startup and all reviewed public exports.
- Removed the private warm-up, unused diff arguments, stale waivers and discarded values. Kept constructor signature checks in Wasm tests and checked the reported volatile storage type. Replaced an unused lookup at `crates/sp42-assessment/src/ga_appendix.rs:1900` with an assertion that the scan outage fixture omits the dead-link heading.
- Pruned 23 private classes, retaining 269. A local headless Chromium fixture compared computed styles before and after at 390 px and 1440 px in both themes. All 1,076 comparisons matched. Score hover and keyboard focus for inputs, selects and checkboxes passed. This covers CSS fixtures, not a full authenticated browser session.
- Retained test-only and externally visible APIs where callers outside this checkout cannot be ruled out. The fixture feature in the retired domain facade is a dependency question for #13.

### #4 D · Verification and review

- Rust 1.96.0 with wasm32 installed after discovery. `cargo ci-build` passed. `cargo ci-test` passed 1,239 tests including both operator integration tests, with the credentialed live inference smoke test ignored by the repository. Local test servers required permission to bind loopback sockets. The Node wasm-bindgen runner passed all 89 sp42-app library tests under the CI profile.
- `cargo ci-clippy`, Rustfmt, design-system, forbidden-pattern, layering, architecture map, documentation consistency, internal links and whitespace checks passed. Replayed all three new gates against the pre-change worktree and against the cleaned tree. Review found no public signature, route, serialization, callback ordering or fallible-call changes. A second review caught a module-path false positive, now covered by a parent-relative fixture.
- The separate supply-chain check reproduced 26 vulnerabilities on the unchanged lockfile. Audit #13 must clear these before merge. No dependency exceptions were added. Local verification does not substitute for review or green merge checks.
