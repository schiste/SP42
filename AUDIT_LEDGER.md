# SP42 audit ledger

Baseline `schiste/SP42` · `main` · `e57d72fbe3f48507413c2801418caa015507706a`

Work on one topic at a time in the order below. Check an item only after **A** (read-only discovery and design), **B** (a static gate under two seconds with a failing example), **C** (remediation in batches of 3–5 files) and **D** (type checks, unit and integration tests, gate and diff review). Preserve routes, wire formats, data schemas and public APIs. Review diffs for contract changes, races and hidden errors before committing.

Green topics go directly to a worker. For Yellow topics, scope each turn to one directory or module and use maximum effort for discovery, then extra high for patching. For Red topics, record the proposed transitions or interfaces and obtain frontier planner or human review before a lightweight worker proceeds beyond A.

## Wave 1 · Subtract first

- [x] #4 Dead code, zombie exports and orphan artifacts — Green · A–D verified at `ec8f6e7`
- [x] #13 Bundle, dependency and supply-chain bloat — Green · A–D verified at `03d13e9`

## Wave 2 · Trust and architectural boundaries

- [x] #11 Configuration hygiene and secret isolation — Green · A–D verified at `0f6ebc2`
- [x] #5 Type safety and boundary validation — Green · A–D verified at `db6a017`
- [x] #12 Redundant defensive checks — Green · A–D verified at `2f2c8b1`
- [x] #14 Architectural layer violations — Red · A–D verified at `6f935b1`

## Wave 3 · Domain correctness and concurrency

- [x] #1 Implicit state machines and lifecycle flags — Red · A–D verified at `bda7b48`
- [x] #7 Error swallowing and silent failures — Green · A–D verified at `eb9dd8e`
- [x] #8 Races and concurrency hazards — Red · A–D verified at `98b2c11`
- [x] #9 Duplicate business logic and semantic drift — Red · A–D verified at `a4ba9ae`

## Wave 4 · Latency, CPU and memory

- [x] #2 Memory leaks and resource cleanup — Yellow · A–D verified at `5eb610a`
- [x] #3 Data fetching, I/O cascades and sequential async work — Yellow · A–D verified at `ee4d0d0`
- [x] #6 Over-fetching and payload bloat — Green · A–D verified at `cfb6463`
- [x] #10 CPU hotspots and render thrashing — Yellow · A–D verified at `7cf359f`
- [x] #15 Cache invalidation, stampedes and memory bounds — Yellow · A–D verified at `8d99424` and in the revocation follow-up below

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

## #13 · Bundle, dependencies and supply chain

### A · Manifest at ec8f6e7

| Location | Finding and risk | Proposed action |
|---|---|---|
| `Cargo.lock:21,2418,2440,2742,2839,2903,3099,4357,4697,4706` | RustSec reports 26 advisories covering ammonia, quinn-proto, quinn-udp, rmcp, rustls, rustls-webpki, serde_json, url and both webpki root packages. Exposure varies by enabled feature. | Apply targeted patched releases and rerun both existing security tools. |
| `Cargo.lock:103,863,2260,2497,2826,4035`, `deny.toml:21–24` | Yanked pin-project-lite and unsoundness warnings. The rand exemption now has a patched release. | Refresh affected packages and retire the obsolete exception. Preserve license policy. |
| `crates/sp42-mcp/Cargo.toml:13,25,29` | Version 2 excludes the patched 3.x SDK. Unnecessary tracing and duplicate dev Tokio declarations. | Keep the stdio transport, compare actual tool schemas, preserve the public API and trim redundant imports. |
| `crates/sp42-desktop/src-tauri/Cargo.lock:346,2251,2263,2395,2728,3637,3974`, `scripts/check-supply-chain.sh:24–25` | Separate lock outside the audit. Seven vulnerabilities across cookie, quick-xml (via plist), serde_json and url, plus an obsolete Tokio and yanked pin-project-lite. | Audit both locks and update the affected chains. |
| `Cargo.toml:66`, `scripts/check-wasm-size.sh:41–52` | Unreferenced NodeFilter and TreeWalker bindings. The budget loop measures only the last matching bundle and omits nested chunks. | Remove unnecessary features, sum deployed Wasm bytes and regression-test multiple chunks without raising ceilings. |
| `crates/sp42-core/Cargo.toml:12–21,24–29,36`, `src/lib.rs:4` in that crate | Redundant dependencies and fixture activation on the re-export facade. Intra-doc link relies on an otherwise unused import. | Preserve both public re-exports, adjust the doc link and trim the manifest. |
| Under `crates/`, `sp42-cli/Cargo.toml:12,25,30`, `sp42-desktop/Cargo.toml:17–18`, `sp42-devtools/Cargo.toml:16`, `sp42-inference/Cargo.toml:14–15,18`, `sp42-patrol/Cargo.toml:18` | Unused direct edges widen the build graph. | Check consumer names and isolated builds, remove unused edges and regenerate the architecture map. |
| Under `crates/`, `sp42-fetch/Cargo.toml:19`, `sp42-reporting/Cargo.toml:19,21`, `sp42-platform/Cargo.toml:19–20,28–29` | Duplicate Tokio, unused dev libraries, test-only futures and unused production imports. | Drop unused declarations and move test-only imports to dev dependencies. |

Preserve security engines and required compatibility facades. No JS package tree, editor, PDF or chart import was found. The native-only sanitizer must stay off the browser graph.

### #13 B · Regression checks

- The new dependency check found 36 declarations across 10 crates in 0.40 s. Its fixtures cover dev-only use, renamed crates, build dependencies, comments and intentionally different feature sets. It checks conventional manifest sections, without expanding macros or resolving names.
- The Wasm budget now sums all deployed chunks, including nested files, and compresses each with deterministic headers. Its self-test covers missing bundles, single and multiple files, raw and gzip overflow and attempts to raise the recorded ceilings. No ceiling was increased.
- Both lockfiles now have a vulnerability and yanked-release check. A cached RustSec scan of both locks took 0.35 s without network or yanked queries. The full online checks and release build run separately. The desktop scan caught an additional yanked `field-offset` release after the first refresh.

### #13 C · Changes

- Workspace security patch extracted for separate review in [#199](https://github.com/schiste/SP42/pull/199). Updated the Tauri lock in the following batch. Removed the obsolete rand advisory waiver. No new exceptions. The root and desktop reported zero vulnerabilities or yanked releases on recheck. Unmaintained warnings remain for chrono, paste, pin-utils, proc-macro-error2 and unsafe-libyaml in the workspace, and unsafe-libyaml on desktop.
- Upgraded the MCP SDK to 3.17.1 with explicit stdio features. Compared the old and new binaries using local JSON-RPC handshakes and discovery. All four protocol versions (2024-11-05, 2025-03-26, 2025-06-18 and 2025-11-25) returned identical initialization and tool listings. The new stdio regression test passed on both binaries.
- Removed 29 unused normal dependencies, four unused dev declarations and two redundant dev Tokio entries. Moved platform futures to tests and removed unused NodeFilter and TreeWalker bindings. Regenerated the architecture map. The fast dependency check now reports zero across 23 manifests.

### #13 D · Verification and review

- The resolved Wasm dependency graph passed the offline browser restriction in 0.74 s. A synthetic tree with repeated Rustls and Axum entries failed as expected. The source scan ran in 0.34 s. Neither check requires a network connection after the dependency cache is populated.
- All ten changed workspace crates compiled with their own test targets in isolation. Workspace CI build, Clippy, strict rustdoc, formatting, architecture, design, links and documentation checks passed. Host tests passed 1,240 with one ignored live inference test. The Wasm runner passed 89. The expanded stdio test exercised all four protocol versions. A second review compared the rejected Parsoid override on both MCP binaries and found identical error responses. No changes to the facade exports, shared types or transport ordering.
- `index.html:28` disabled release Wasm optimization. With the patched dependencies the previous raw ceiling failed locally (3,490,411 bytes) and on the first GitHub run of #199 (3,495,272). The first experiment stripped symbols before binding generation. Its browser smoke tests passed but it changed generated imports and exports. Discarded that approach.
- Trunk 0.22.3 with Binaryen 131 after binding generation reduced the packaged release from 3,490,411 to 1,789,016 bytes raw and from 913,028 to 676,042 bytes gzip. All 33 generated exports matched. The only import removed was the unused `createElementNS` binding. The same six mobile/light and desktop/dark Chromium smoke paths passed with local fixture responses. Reduced aggregate ceilings to 1,835,008 raw and 720,896 gzip. The result remains above the Constitution's 800 KB / 400 KB goal. No A+ claim.
- Dead-code batches are [#200](https://github.com/schiste/SP42/pull/200) through [#206](https://github.com/schiste/SP42/pull/206). The dependency batches build on their combined tree with #199. Local results are distinct from CI, project lead approval and merge status.

## #11 · Configuration and secret isolation

### A · Manifest at 03d13e9

The full tracked snapshot passed Gitleaks 8.28.0 (6.65 MB). No private value was confirmed in the browser release. Remaining issues concern runtime exposure, configuration validation and repeated reads. File paths below start in `crates/`.

| Location | Risk | Proposed action |
|---|---|---|
| `sp42-server/src/auth_routes.rs:347–353,444–446`, `action_routes.rs:72–77`, `main.rs:931–950` | Traces include session cookie identifiers and personal data. | Keep event names, operation status and safe numeric metadata. |
| `sp42-server/src/local_env.rs:9–14`, `state.rs:77–111`, `runtime_adapters.rs:53–56` | Derived Debug includes credentials. | Remove unnecessary derives or mask sensitive fields. |
| `sp42-server/src/wikimedia_capabilities.rs:105–131,342–416`, `oauth_runtime.rs:197–234` | Token and profile failures copy remote response text into reports or errors. | Keep stage and status, test with sentinel values. |
| `sp42-server/src/deployment.rs:80–90,137–149`, `oauth_runtime.rs:73–96`, `main.rs:291–304` | Unchecked public URL components, repeated environment read, raw URL in errors and logs. | Validate before binding, reuse the startup value and constrain forwarded protocol. |
| `sp42-server/src/ingestion_supervisor.rs:16–40`, `wikimedia_capabilities.rs:28–41`, `main.rs:1167–1179` | Bad poll values silently default, worker list can be empty, override URLs are parsed late. | Parse once, reject malformed settings and retain loopback test fixtures. |
| `sp42-server/src/static_assets.rs:32,87`, `routes.rs:52`, `runtime_adapters.rs:42`, `citation_routes.rs:309–323,409–422` | Multiple config reads on request paths. | Share startup paths and configured clients, keep optional features disabled when absent. |
| `sp42-app/build.rs:22–50`, `src/platform/auth.rs:35–39,123–132,327–350`, `src/app.rs:237–250,288–318` | Public OAuth inputs read in auth code. Preview displays callback data. Saved secrets remain in form state. | Isolate public inputs, redact preview and clear successfully submitted values. |
| `sp42-app/src/platform/http.rs:59–67`, `src/lib.rs:34–38,58–59`, `sp42-desktop/src-tauri/src/desktop.rs:66–85,189–210` | Raw errors reach diagnostics and unchecked URLs reach public config. | Avoid raw bodies and reject userinfo, queries and fragments. |
| `sp42-fetch/src/client.rs:168,204–226,268`, `sp42-mcp/src/http.rs:26`, `src/server.rs:219`, `src/verify.rs:89` | Duplicate private-address flag reads and sensitive URLs in errors. | Use one strict opt-in and sanitize failures. |
| `sp42-inference/src/lib.rs:184,195,227–233`, `sp42-cli/src/main.rs:38,897,3241–3254` | Unvalidated provider URL, duplicate config and raw review errors. | Validate at construction, share provider configuration, retain actionable refusal guidance. |
| `sp42-coordination/src/runtime.rs:105–107,139–141,173–175,206–209,242–244,274–276,295` | Usernames, free text and messages in traces. | Log safe event and numeric metadata. |
| `sp42-types/src/model.rs:204–217`, `transport.rs:17–33`, `sp42-platform/src/oauth.rs:28–55`, `action_contracts.rs:11–38`, `dev_auth.rs:34–44`, `wiki_storage.rs:133–139` | Candidate Debug exposures on public types. | Check actual fields, retain Debug trait and serialization contracts. |

Exclude build metadata, smoke tests, public Wikimedia client IDs, deliberate protocol URLs, test fixtures and dedicated startup parsers. Screen the browser output for private settings without mistaking setup instructions for actual credentials. Wave 1 coverage completed at 93.38% for platform-independent code, 64.54% for the server and 84.27% for the workspace excluding xtask.

### #11 B · Regression checks

- The initial source check identified 30 environment reads and sensitive trace fields in 0.19 s. A scan of the packaged release flagged private setting names in two setup messages in 0.14 s. They were instructions, with no evidence of an embedded value. Synthetic tests include an unauthorized browser build variable, a credential trace, and a binary file containing a private prefix.
- Gitleaks checks a temporary copy of tracked files including working tree edits. The negative control uses a synthetic pattern and a distinct failure code. This check covers the current snapshot, not Git history.

### #11 C · Changes

- Moved public OAuth build inputs to browser config, changed setup guidance to omit private variable names, removed raw callback parameters and restricted window diagnostics. On successful save, clear submitted credentials only when the operator has not since edited them. Validate desktop endpoint URLs before injection.
- Moved inference and source-fetch settings to native config modules. The CLI and MCP share their respective parsers. Only the exact value `1` opts into private-address fetching. Errors omit remote bodies, query strings and provider data. Redacted credential-bearing Debug output while retaining the public field types and Serde representation.
- Server startup now validates supervisor settings, endpoint overrides and optional citation clients before binding. Absence of both required inference variables keeps verification disabled with the existing 503 path. Partial inference configuration now fails fast. Paths are read once. The configured callback base takes priority over loopback fallback and forwarded schemes are constrained. Removed session identifiers and free-form coordination data from logs.
- Tests use explicit disabled verification in fixtures rather than changing the process environment. The isolated MCP child inherits the coverage output path only. CI checks the Gitleaks archive digest and sends synthetic private settings into the browser build for detection in the release scan.

### #11 D · Verification and review

- Passed the workspace build, Clippy, formatting, 1,262 host tests and 92 Wasm tests. One live inference test still requires credentials. Seven invalid startup scenarios failed before bind without echoing the sentinel. Reviewed authentication ordering, public route and Serde contracts, success-only credential clearing and absence of raw upstream errors. Checked 18 credential-bearing Debug implementations. Individual configuration errors now use safe descriptions.
- The source and built artifact checks now report zero in 0.23 s and 0.10 s. Gitleaks detected its synthetic token and passed the tracked snapshot in 1.68 s on a warm run. Under concurrent compilation the full snapshot scan took 4.54 s. The separate syntax checks remain below two seconds. Trunk produced 1,790,164 raw and 677,009 gzip bytes. Six Chromium paths passed with local fixtures. Native Tauri needs the GitHub Linux build environment.

## #5 · Type safety and boundary validation

### A · Manifest at 0f6ebc2

Rust already uses concrete request types, Serde, denied warnings and pedantic Clippy. Focus on values that pass syntactic decoding but break a domain invariant. Paths start in `crates/`.

| Location | Risk | Proposed action |
|---|---|---|
| `sp42-app/src/platform/eventstream.rs:29–73`, `pages/patrol/eventstream_controller.rs:149` | Wrapping namespace, byte delta and timestamp conversions. A missing prior revision drops new pages. | Deserialize a wire record and check numeric boundaries before creating events. |
| `sp42-app/src/platform/auth.rs:115–131,184–189`, `app.rs:249–252` | An empty response can appear to be a guest session or successful save. | Require session flags and a positive save acknowledgement with a file name. |
| `sp42-app/src/platform/live.rs:32–45`, `app.rs:524–536`, `platform/pwa.rs:647–668` | Filtering invalid elements creates partial lists. Unknown service worker messages can alter cache state. | Decode complete lists and restrict message variants before mutation. |
| `sp42-server/src/coordination.rs:81–103,292–303`, `main.rs:1099–1127`, `sp42-coordination/src/state.rs:87–90` | Rejected frames can reach subscribers and affect presence. Actor encoding falls back to original bytes. | Validate room and review session before bookkeeping, reject rewrite failure and retain invalid-frame metrics. |
| `sp42-server/src/action_routes.rs:271–318,1004–1047` | A later invalid patrol ID can fail after earlier writes. Invalid undo range reaches token fetching. | Check all IDs and the undo interval before executing any action. |
| `sp42-server/src/main.rs:824–842`, `citation_routes.rs:254–270`, `revision_artifacts.rs:503–522,559–584` | JSON pointer lookups accept object keys in place of arrays. Malformed sections are silently omitted. | Use typed projections, positive resolved IDs, checked section indices and both supported HTML forms. |
| `sp42-platform/src/liftwing.rs:95–96,148–160`, `media_diff.rs:238,247,310,350` | Rounding before range checks admits invalid probabilities. Character delimiter casts truncate. | Validate before narrowing. Express delimiters as bytes. |
| `sp42-platform/src/wikibase.rs:669–689,714–735` | Malformed wrappers and null entries create empty entities. A redirect can inherit the wrong identity. | Require object entries, preserve the resolved identity and check claims. |
| `sp42-citation/src/citation/search_inside.rs:165–189,354–365`, `openlibrary.rs:146–147,431–450` | Malformed results appear to be clean misses, potentially producing a false unsupported verdict. | Distinguish invalid responses from explicit unindexed, empty and missing records. |

Preserve zero as the documented latest-revision sentinel where supported. Exclude typed callback conversions, alternate history wire forms, dynamic metadata and Parsoid selectors with actual property guards. No TypeScript, SQL or GraphQL layer was found. Keep public primitive wire IDs and narrow at the point of use.

### #5 B · Regression checks

- The boundary scan reproduced 11 violations in 0.23 s. It detects unchecked integer casts, premature float narrowing, untyped browser responses in the affected adapters, raw JavaScript parsing, MediaWiki page array pointer shortcuts and actor rewrite fallbacks. Fixtures include malformed and permitted forms. Unit tests cover semantic checks that cannot be inferred from syntax.

### #5 C · Changes

- Typed event, list, session and save-acknowledgement records replace browser property filtering. Validate revision IDs, timestamp conversion and byte deltas. An initial session failure displays a retry action. Unknown worker messages cannot change cache information.
- Validate the selected score as a finite in-range number before converting to the public f32 type. Preserve sparse Wikibase payloads and redirects. Distinguish invalid catalog and search records from clean misses.
- Project MediaWiki pages and revisions into typed arrays. Keep the existing missing-content and missing-revision codes. Accept integer and decimal-string section indices and both supported HTML formats. Retain the HTML sanitizer. Skip transcluded template sections explicitly.
- Validate all patrol IDs and undo ordering before requesting capabilities or mutating a wiki. Preserve the session, CSRF and permission checks. Decode and rewrite coordination messages once, reject mismatched room and nested review identities before presence tracking and relay, and count rejected frames in the existing invalid-message counter.
- [ADR-0035](docs/platform/adr/0035-validate-runtime-inputs-at-the-edge.md) records the configuration and input validation decisions for maintainer review.

### #5 D · Verification and review

- Passed the workspace build and 1,274 host tests with the credentialed live inference test ignored. All 100 browser tests passed, including a rerun with the final positive revision and nonblank title constraints. Clippy, formatting, static checks, Gitleaks, architecture, design and docs gates passed. The new scan returned zero findings.
- The packaged browser measured 1,809,815 bytes raw and 683,420 gzip. Six browser paths passed with fixtures. A separate Chromium test returned a malformed session, verified the setup form stayed hidden, clicked Retry and reached the workspace after a valid second response.
- Diff review confirmed the permission mapping, session and CSRF checks, accepted wire representations and missing-data codes. Rejected frames do not reach peers. A mixed valid and malformed list now fails as a unit. The first Clippy run flagged markup in a new doc comment. Corrected it and reran successfully.

## #12 · Normalize once at the boundary

### A · Manifest at db6a017

Paths start in `crates/`. Preserve actual optional values, guest sessions, missing previous revisions, optional metadata, layout padding, permission checks and the second reopen check under a write lock.

| Location | Risk | Proposed action |
|---|---|---|
| `sp42-server/src/action_routes.rs:62,247–451,535–569,1015–1133` | Execution discards validation, reconstructs required fields with defaults and checks undo, node and concern values twice. | Return validated action variants with required fields. Keep empty replacement as an intentional deletion. |
| `sp42-server/src/review_routes.rs:185–197,229–249` | A second lookup under the same lock can substitute empty history. | Use the selected entry for snapshot, findings and chat. |
| `sp42-server/src/live_queue.rs:285–300,411–421` | A failed queue rebuild appears to be a healthy empty queue. | Propagate the scoring failure as on the recent-changes path. |
| `sp42-server/src/local_env.rs:155–157` | Read failures can appear to be a new empty credentials file. | Handle only a missing file as empty. |
| `sp42-app/src/components/diff_viewer.rs:1041–1048,1251–1263` | An unreadable textarea turns into a deletion request. The line splitter already returns at least one line. | Abort missing-input dispatch with feedback, retain intentionally blank edits and remove redundant padding. |
| `sp42-app/src/pages/patrol/view_components.rs:348–444`, `components/queue_column.rs:25–33`, `components/media_diff_gallery.rs:13–55`, `pages/patrol/queue_controller.rs:107–133` | Duplicate empty checks hide loaded-empty queues. Group maximum defaults to zero despite a known member. | Normalize queue and media states in the parent and seed the maximum with a real entry. |
| `sp42-live/src/recent_changes.rs:306–380`, `stream_ingestor.rs:268–335` | Timestamp parsers repeat digit checks then default failures to zero. | Decode bounded components once, retaining fractional precision and malformed-input rejection. |
| `sp42-platform/src/media_diff.rs:451–474`, `wikitext_editor.rs:142–149`, `sp42-citation/src/citation/enrich.rs:50–109`, `voting.rs:119–138` | Validated lines, bounded check-digit indices and fixed tallies fall back to fabricated values. | Use direct selection and bounded weights. |
| `sp42-platform/src/scoring_engine.rs:249,281,385–414`, `sp42-cli/src/main.rs:3775–3798` | Invalid denominators, conversion failures and missing selected data become zero. | Encode positive scales, saturate once and decode the selected row once. |

### B · Fallback checks

The new `scripts/check-normalization.py` found 28 matches in 14 files in 0.064 s, including the selected revision and session history checks. Its self-test rejects missing required inputs while allowing optional summaries. These checks cover known Rust fallback patterns. Clippy with warnings denied provides the broader type-aware lint.

### #12 C · Changes

- Required fields now travel in six typed action variants. Execution keeps the original response shape, authorization, edit base revision, token order and action log. An absent literal replacement means deletion. Node edits still require an explicit replacement, which may be empty.
- One session entry supplies the review snapshot, findings and chat. The early reopen screen and the write-locked check both remain. Invalid supervisor scoring now reaches the existing error path. Only a missing local credential file starts empty.
- A missing textarea prevents dispatch and shows feedback. Empty text can still delete a span. The queue distinguishes initial load, completed empty, refresh and error. The parent passes a nonempty media report. A real queue item seeds the group score.
- Both feeds share one bounded UTC parser. Weighted scoring uses a compile-time positive denominator and one saturating conversion. Check digits, voting and media parsing consume known inputs directly. CLI summaries distinguish invalid selections from absent selections and zero scores.

### #12 D · Verification and review

- The normalization check fell from 28 matches to zero in 0.055 s. All seven Python checks, browser dependency tree, Gitleaks, layering, design system, architecture map, links, doc consistency, forbidden patterns and formatting passed. The focused supervisor regression returns a scoring error with inconsistent bounds.
- Review caught an error-contract change for whitespace-only selections. Tests now preserve the legacy execution error, HTTP status, token order and anchor refusal precedence, distinct from empty or missing selections. Neither selection order nor lock boundaries changed. The new shared parser rejects malformed inputs, including junk after sub-millisecond digits.
- All 104 Wasm tests passed, including unavailable input versus explicit deletion, empty queue state, refresh and error. The optimized browser smoke build measured 1,816,503 bytes raw and 685,458 gzip. Its private-config scan passed. At 390 px and 1,440 px Chromium rendered Article, Citations and the Patrol queue error using fixtures. The subsequent ISBN conversion refinement passed targeted tests and the Wasm suite.
- After the lint fixes the final workspace build, all 1,287 host tests including both operator integration tests and strict Clippy passed. One optional live credential test remained ignored by the repository.

## #14 · Architectural layer boundaries

### A · Manifest and interface review at 2f2c8b1

The existing Cargo metadata layer check passes. A separate read-only traversal of explicit Rust imports found 54 edges participating in cycles, all inside crates. Paths below start at `crates/<crate>/src/` except the gate itself. Lines describe the discovery snapshot. Grouped lines identify one side of each edge.

| Location | Defect and risk | Proposed boundary |
|---|---|---|
| `scripts/check-layering.sh:95–122`, `sp42-ui/Cargo.toml:11–13` | Untyped external dependencies escape layer checks. A concrete network or ORM dependency could enter domain crates. Shared UI currently has only Leptos and web-sys. | Keep the ADR-0013 map and enforce concrete transport exclusions and shared UI isolation. Check cycles in normal dependency edges separately from test dependencies. |
| `sp42-platform/types.rs:10,142,164,182,205,228,478`, `action_contracts.rs:10–11`, `wikitext_editor.rs:16`, `scoring_policy.rs:9` | Contracts depend on types that import the contracts and policy. | Move concern data into a private module and policy-backed defaults alongside policy construction. Re-export existing names at the same paths. |
| `sp42-patrol/operator_summary.rs:8`, `patrol_session_digest.rs:5,17–36` | Summary and digest own one another's inputs. | Share three data types via a private module. |
| `sp42-citation/citation/{extract.rs:4,page.rs:5,42,enrich.rs:28,openlibrary.rs:29,36}` | Page extraction and lookup adapters depend on their callers' contracts. | Move request and candidate data to a private contract module, retaining exports. |
| `sp42-server/config.rs:7–8`, `deployment.rs:79`, `state.rs:14,19,31`, `wikimedia_capabilities.rs:15`, `oauth_runtime.rs:9,210` | Config and auth transport couple lower-level startup state back to sessions. | Put URL parsing with config and the authenticated response reader with runtime adapters. |
| `sp42-server/state.rs:15,17–18`, `review_routes.rs:39,54–59`, `revision_artifacts.rs:18,27–46`, `live_queue.rs:27,34,93,163`, `ingestion_supervisor.rs:10,208`, `session_runtime.rs:13`, `runtime_status.rs:21–22,27,263` | App state imports the handlers using it. Status, queue and session code form feedback loops. | State owns cache records, review entries and supervisor snapshots. Bootstrap status belongs with session state. |
| `sp42-server/action_routes.rs:31,147`, `storage_routes.rs:17,19,714,737`, `live_queue.rs:26,41–55` | Action feedback and context data couple three handlers in both directions. | Extract pure feedback and give storage ownership of public context inputs. |
| `sp42-server/citation_routes.rs:80–103,129,215`, `review_routes.rs:34`, `revision_artifacts.rs:370,404,456,482,516,582,616–686` | Two route modules own concrete SDK calls. Review imports a citation handler for page lookup. | Use separate anonymous Citoid and authenticated wiki read interfaces, share latest-revision lookup and preserve transport retry policy. |
| `sp42-app/platform/live.rs:4,10–15`, `components/filter_bar.rs:14,30–43`, `components/rendered_hunk_preview.rs:6,107` | The platform imports a widget for its query encoder, while widgets depend on the platform. | The live adapter owns the query and wire tests. Keep view callbacks typed. |
| `sp42-app/pages/citation.rs:660,766,898,1043–1091` | Leaf event closures construct action DTOs and select mutation targets. | Move request construction and locator selection to private actions and repair modules. Preserve revision binding, source text, legacy ordinal fallback and ambiguity refusal. |

**Planner decision.** Approved the above private interfaces before implementation. Keep the existing public paths, trait implementations and Serde attributes. The Citoid interface returns optional metadata by contract and carries no bearer token. Wiki reads retain their fallible byte response and the caller's token. Handlers retain sequence, pacing, authorization and error mapping. State extraction must move existing locks and data together without adding lock acquisitions. The browser shared layer remains presentation-only.

**Exclusions.** Cargo rejects ordinary crate cycles. The explicit import graph complements this for production files outside composition roots, without claiming macro expansion or dynamic dispatch coverage. ADR-0013 retains the migration facade. ADR-0024 explicitly uses injected HTTP ports. No direct SQL/ORM, shared UI network client, concrete SDK import in domain code or deep cross-feature import was found. Dedicated HTTP implementations and route registration are intentional.

### #14 B · Boundary checks

The architecture gate reported 69 violations in 0.221 s. Those comprise 54 cyclic file edges, ten direct client references across two routes, four wire request constructors and one widget dependency. Self-tests cover grouped imports, acyclic chains, a three-node cycle and transport, presentation and DTO regressions. The extended Cargo metadata gate passed in 0.197 s. Synthetic manifests failed when shared UI imported workspace types or a domain imported reqwest.

### #14 C · Changes and decisions

- Added private contracts for platform concerns, citation inputs and patrol summary data with the original public re-exports. The five scoring defaults still use the same compiled policy.
- Extracted config parsing, auth response decoding, shared state records, supervisor lookup and action feedback. Moved public storage inputs to storage. The new `CitoidLookup` and `WikiQuery` ports separate anonymous and authenticated reads, and both review and verification now use the same latest-revision reader.
- Moved the query encoder and its tests out of the filter widget. Citation commands bind the original source and reviewed revision. The preview and apply action use the same prepared repair.
- Proposed [ADR-0036](docs/platform/adr/0036-module-boundaries.md). Restored the required machine-readable title format on ADR-0035 so the generated architecture index includes both proposals.

### #14 D · Verification and review

- The architecture gate reached zero in 0.19 s. The workspace build, 1,288 host tests including both operator integrations, 108 Wasm tests and strict Clippy passed. One live smoke test remains ignored. The transport fixture exercised a 503 retry, bearer header continuity and an anonymous lookup using the same pool. Browser tests cover original source vs archive, ordinal fallback, replacement text, concern fields and ambiguous repairs.
- Review traced the moved records, public imports, Serde derives, constructors and default policy references. The supervisor read still takes one read lock and clones its snapshot. The route and timing of capability checks, CSRF, base revision, sanitizer, metadata timeout and Citoid pacing are unchanged. Metadata remains best effort. Authenticated read errors retain the retry decision and propagate to callers.
- Independent diff review found one more constructor in the citation view. The extended gate caught that site and two matching payloads at `sp42-app/src/{app.rs:204,pages/citation.rs:121,pages/patrol/load_controller.rs:75}`. Local bootstrap input could diverge between surfaces. One private auth helper now supplies the original empty username, empty scopes and absent expiry. Local deployment checks and result handling remain at each call site. The three additional findings fell to zero.
- All eight static gates, strict rustdoc, formatting, Gitleaks, forbidden-pattern, architecture and documentation checks passed. The final adapter change passed 108 Wasm tests again. Optimized Wasm measured 1,814,428 bytes raw and 684,991 gzip. Private-config scan and Chromium with local fixtures passed at both widths.

## #1 · State machines and lifecycle flags

### A · Manifest and transition design at 6f935b1

Paths below start at `crates/<crate>/src/`. Private states drive transitions. Preserve public DTOs, error variants, routes, timestamps, labels and serialization. A failed transition must not commit a side effect. Keep already independent UI switches, DOM booleans, historical success timestamps and platform capability flags. No step-index wizard, payment webhook, persistent order columns or terminal ordering contract for race corrections surfaced.

| Location | Defect and risk | Approved transitions |
|---|---|---|
| `sp42-server/action_routes.rs:162–195,378–400`, `citation_routes.rs:448–465,503–539`, `sp42-platform/action_executor.rs:326–329,431–443` | Successful HTTP transport can still report no change. Both edit paths patrol anyway and session history drops the refusal. | Saving + error → failed. No change → unchanged, local history for session actions, no patrol or public audit. Confirmed change → saved with existing follow-up actions. |
| `sp42-server/auth_routes.rs:157–176`, `session_runtime.rs:282–301,319–330,359–369`, `runtime_status.rs:164` | Idle expiry can outlast an upstream deadline until touch. | Create, observe or touch → earliest idle, absolute and token deadline. Only touch advances last use. Expired → inactive. |
| `sp42-platform/review_session.rs:228–249,295–359,652–658`, `sp42-server/review_routes.rs:493–511` | An agent can end a session with pending feedback, but instructions claim the operator closed it. Missing closer can bypass the gate. | Open + queue → feedback. End → ended by first closer. Drain once before returning ended. Missing closer on ended → operator. Reopen by invitation for operator, otherwise normal resume. |
| `sp42-coordination/client.rs:158–182`, `runtime.rs:33,71,290–299` | Status reports closed while reads and sends still mutate state. | Open + close or EOF → closed. Closed read → EOF. Closed write → existing transport error without I/O. |
| `sp42-live/stream_runtime.rs:86–104,173–193` | A failed drain can advance the cursor past edits it never returns. | Stage edits and counts. Limit or EOF → commit once. Failure → retain checkpoint and counts for reconnect. |
| `sp42-app/pages/article.rs:22–48,90–118`, `pages/citation.rs:50–148,203–231`, `app.rs:29–63,261–303,344–372` | Stale actionable results during loading, stale setup feedback and successful identity changes ignored. | Idle, ready or failed + submit → loading. Only loading may resolve to ready or failed. Authenticated identity/scope change → refresh workspace. Preserve stable probes and transient failure behavior. |
| `sp42-app/pages/citation.rs:239–244,322–328,386–391,567–679,771–791,980–1074` | An applied repair remains actionable. Group changes drop the reverified revision. | Idle panel + action → working → close on success or retry on refusal. Prepared repair → applying → applied or back to ready. Reject duplicate dispatch, close or switch while working. Bind per-finding revision to the loaded report and original use site. |
| `sp42-app/pages/patrol/revision_artifacts.rs:17–31,130–159,243–363,477–498`, `load_controller.rs:84,103,129–153`, `view_components.rs:421–479` | A missing selection can leave a spinner running. Cached, stale and fresh text/entity results compete with separate loading flags. | Select → cached ready, pending or empty. Matching completion → text, entity, empty or failed. Clear → empty. Ignore obsolete completions. Media has an independent load state. |
| `sp42-app/components/rendered_hunk_preview.rs:25–133`, `components/diff_viewer.rs:619–654`, `pages/patrol/action_controller.rs:36–40,95–153` | Separate loading, data and error maps allow stale preview errors. A manual pending flag can disagree with the dispatched action. | Absent or failed preview + expand → pending → ready or failed. Collapse only changes visibility. Dispatch patrol only from idle and derive busy state from the active action. |

**Planner review.** Approved the table before edits. In Rust, use exhaustive matches and typed refusal results on illegal commands. A stale completion is a discarded event, never a second write. Existing public errors remain the boundary mapping. Prefer private enums over new persisted fields.

### #1 B · Lifecycle check

The checker rejected 15 sites in 0.297 s, including the related local session constructor at `sp42-server/auth_routes.rs:325`. Its empty upstream deadline is intentional. Both constructors can use the same deadline calculation. Synthetic tests exercise three lifecycle flags, distinct scopes, independent form attributes, manual loading flags and eager stream checkpoints. The Rust compiler checks enum matches for exhaustiveness. Transition tests exercise the allowed events and rejected operations.

### #1 C · Nine implementation batches

1. Wiki saves require a successful edit and a nonzero new revision before patrol. A no-change response records local history without a patrol or public audit.
2. Session constructors and touches share a deadline calculation. Reads enforce expiry without extending the session.
3. Review closure keeps the first actor, including when a final batch of feedback is waiting.
4. A closed coordination transport cannot send or apply more messages.
5. The stream runtime stages a batch until its checkpoint succeeds. Smaller reads commit only the delivered prefix. Reconnecting can replay already staged edits and filters.
6. Article, citation and setup requests use a single load state. Session probes distinguish a changed identity or scope from an unchanged session.
7. Citation actions bind to the reviewed revision and keep successful repairs terminal across regrouping.
8. Patrol artifacts use the wiki and revision pair, and accept a completion only for the active request.
9. Preview failures can retry on expansion. Pending patrol status comes from the action itself.

### #1 D · Verification and review

- All 15 findings cleared. The lifecycle gate took 0.63 s. The workspace build, 1,302 host tests, 116 Wasm tests and strict Clippy passed. One live test remained ignored. The optimized Wasm measured 1,812,020 bytes raw and 688,417 gzip. The distribution scan passed. Local Chromium fixtures checked both themes, all three workspaces and malformed session → retry → ready.
- Review traced the session and save response shapes, final feedback ownership, idempotent close, stale UI completions and interrupted stream writes. Replaying a filtered prefix could rewind the cursor after a smaller retry. A regression test now covers that sequence. Staged data lives in memory until commit. Recovery after process loss still depends on upstream replay and storage durability. No public route, event, storage key or response type changed.

## #7 · Error swallowing and silent failures

### #7 A · Discovery at `bda7b48`

Paths below omit `crates/` and each crate's `src/`. Rust already denies unused must-use values and futures via workspace warnings and strict Clippy. Explicit discards, detached tasks, error-to-default conversions and logs need additional checks. This checkout has no SQL client or JavaScript promise layer in the application modules. The service worker has a separate fetch and lifecycle surface.

| Location | Failure and risk | Proposed handling |
| --- | --- | --- |
| `sp42-server/local_env.rs:27–45,154–158,228–235`, `auth_routes.rs:430` | Unreadable credential file falls through to another identity. Failed mode changes report success. | Fall through only on missing files. Restrict a handle before writing, propagate failure and withhold paths. |
| `sp42-server/static_assets.rs:147–166`, `runtime_adapters.rs:60–64` | Read failures become 404 and tracing may silently fail to start. | Distinguish missing assets, report failed setup. |
| `sp42-server/wiki_reads.rs:44–48,146–194`, `revision_artifacts.rs:39–105,409–415`, `operator_live.rs:49` | Raw upstream bodies and URLs can reach public errors. Optional metadata failures vanish. | Keep status, attempts and operation, emit redacted diagnostics for optional failures. |
| `sp42-server/main.rs:256,414–473`, `ingestion_supervisor.rs:22` | A conflict reread loses its error, a dead socket writer can leave the reader running, a dead poller can look active. | Warn without losing the conflict. Observe both socket halves and worker exits. |
| `sp42-server/live_queue.rs:414–422,464–487`, `action_routes.rs:650–671` | Missing scores, workbenches or token failures are invisible. | Propagate score failure, warn for optional enrichment and secondary patrol. |
| `sp42-platform/action_executor.rs:409–420` | Error body previews can be forwarded to the public ledger through `sp42-server/action_routes.rs:226–244,962–966` and `storage_routes.rs:752–754`. | Withhold body and transport details. Preserve status, API code and retry classification. |
| `sp42-wiki/registry.rs:48–61,223–237` | Invalid local configuration looks like a valid default. | Preserve missing or empty implicit directory fallback. Report invalid files. |
| `sp42-live/live_operator.rs:395–396,463–471` and `sp42-platform/review_workbench.rs:125–131` | Request generation failure still permits a recommendation. | Mark unavailable and retain the reason. |
| `sp42-coordination/runtime.rs:95–293`, `state.rs:87–90` | A rejected wiki message is reported as successful. | Check before transmit and on receive, use existing invalid-frame error. |
| `sp42-citation/citation/page.rs:266–285,820`, `verify.rs:971–978,1020–1022,1131`, `openlibrary.rs:472–479` | Optional archive, scan and vote failures are indistinguishable from absent results in diagnostics. | Log operation only. Preserve the documented degraded outcomes. |
| `sp42-app/app.rs:165,186,215,415,428,546–549,608`, `platform/auth.rs:156`, `platform/config.rs:38` | Failed bootstrap, logout, navigation and refresh are invisible. | Inline errors, refresh only on success and report capability failures safely. |
| `sp42-app/pages/patrol/action_controller.rs:103–129`, `revision_artifacts.rs:144,292–386`, `pages/citation.rs:681–686,797–802,915–920`, `platform/http.rs:62–67` | Empty refusals, hidden warnings, assumed patrol success and raw HTTP diagnostics. | Derive feedback from the actual outcome. Keep queue removals after acceptance only. |
| `sp42-app/pages/patrol.rs:54–60`, `pages/patrol/view_components.rs:263–417` | Failed refresh with existing rows or missing namespace defaults is hard to see. | Keep rows and expose retry or status. |
| `sp42-app/components/diff_viewer.rs:1180–1193`, `platform/pwa.rs:583–586`, `lib.rs:59` | Failed fragment construction can lose original text. Manifest or status publication may silently fail. | Complete construction before replacing content and diagnose failures. |
| `sp42-cli/main.rs:2951–2959,3662`, `sp42-mcp/wikidata.rs:78–83` | Heartbeat flush errors are ignored and a broken stderr can abort work. A bridge transport error can include the URL. Label fallback loses its reason. | Check writes, retain the result of the original request, redact transport details and diagnose optional labels without changing stdout. |

**Exclusions.** Coordination preview consumes a boolean for synthetic messages. Recovery of a malformed batch line's optional ID follows a reported schema error. Infallible formatting into String, unsupported browser features, local theme preference persistence, expected long-poll expiry and cancelled one-shot receivers are separate from failed business operations. Leptos handles fallible view data locally. Its error boundary cannot catch Wasm traps.

The service worker at `crates/sp42-app/static/sw.js:49–54,136–215` drops four cache writes. Storage errors can turn a valid network response into an offline result, and a cached hit can outlive its refresh task. Observe the writes, tie refresh to the fetch event, and keep a valid response on cache failure. Exercise rejection paths with Node's built-in test runner.

### #7 B · Failure checks

The gate identified 55 sites in 0.78 s. This includes a dropped URL hash update at `sp42-app/pages/patrol/revision_artifacts.rs:413`. Synthetic failures cover discarded tasks, writes, response details, empty handlers and unchecked promises. Negative examples include an observed cache write, a propagated error and the intentional long-poll timeout. Test-only mock servers and the existing successful action preview are excluded.

### #7 C · Remediation

- CLI progress stops on a broken stream without replaying the command or losing its primary result. Bridge errors strip URLs. MCP reports the failed label lookup stage through a filtered stderr subscriber. Stdout remains reserved for the protocol.
- The registry distinguishes missing defaults from invalid configuration. An unbuildable action gets an unavailable preflight. Cross-wiki coordination fails before sending or counting a message. Failed wiki actions omit unstructured upstream bodies. Optional citation recovery records the operation and error class.
- Credential loading and permission changes can fail before setup reports success. Static asset reads separate absence from I/O failures. Supervised pollers mark a stopped worker inactive. Socket halves stop together. Scoring failure propagates, optional enrichment warns, and secondary patrol failure is attached to the existing warnings field after a confirmed save.
- Session and mutation feedback distinguishes rejection, retry and partial success. Existing rows stay visible when a queue refresh fails. Failed fragment construction leaves original text in place. HTTP and panic diagnostics omit arbitrary provider or user content.
- Service worker refreshes use the fetch event lifetime. Cache failures leave successful network responses intact and emit operation-only diagnostics. There is no storage write for HEAD or partial responses.

### #7 D · Verification and review

- Failure gate zero in 0.87 s. The workspace build, strict Clippy, 1,317 host tests including both operator integrations, 118 Wasm tests and eight Node service worker cases passed. One live test remained ignored. The distribution scan passed at 1,828,128 bytes raw and 694,261 gzip. Local Chromium fixtures checked both layouts and themes, session retry and a failed logout followed by success. A private sentinel stayed out of both the page and the console.
- Review traced error conversion at the HTTP, MCP and UI boundaries, task ownership, retained queue rows and accepted-only updates. Both token and patrol request failure preserve the accepted edit and add a safe warning to response and history. Failed pollers leave on-demand reads available. Existing successful action previews, structured MediaWiki API codes and info, and the published runtime inspection field remain intact. Private response bodies are omitted on transport or unsuccessful HTTP status errors.

## #8 · Races and concurrency hazards

### #8 A · Discovery and target design at `eb9dd8e`

Paths omit `crates/` and each Rust crate's `src/`. SP42 has file and MediaWiki persistence, no SQL payment, webhook or database cron path. These interfaces retain the public API, caller-supplied revisions, existing error shapes and file names.

| Location | Race and risk | Proposed synchronization |
| --- | --- | --- |
| `sp42-server/action_routes.rs:57–95,282–341`, `citation_routes.rs:475–500` | Identical concurrent requests can repeat upstream actions and append duplicate history. | Reserve the session, operation and exact validated input before token or write awaits. Return a conflict for a duplicate in flight. Drop the reservation on every exit. Keep the existing save base revision. |
| `sp42-server/storage_routes.rs:50–78,114–145,909–948`, `session_runtime.rs:88–98`, `main.rs:355–369` | A second credential lookup after CSRF can change authority during logout. | Derive the write context from the same validated snapshot. Keep caller CAS rules. |
| `sp42-server/storage_routes.rs:716–795` | Concurrent ledger appends lose an entry on conflict or overwrite the document with a missing base. | Serialize per document, require a positive revision, and reread and merge only on an explicit version conflict with a bounded retry count. Do not retry ambiguous failures. |
| `sp42-server/review_routes.rs:176–206`, `sp42-platform/review_session.rs:280–285` | A slow open can repin the session after a newer open and discard findings. | Order same-key opens before resolving the revision. Recheck closure at commit. Preserve intentional historical review. |
| `sp42-server/local_env.rs:145–158,226–240`, `auth_routes.rs:414` | Two credential writes can lose fields or expose a partial file. | Lock across read, merge and replace. Use exclusive private sibling files and run blocking I/O off the async executor. |
| `sp42-types/traits.rs:186,221–239` | Process-local names permit two FileStorage instances to truncate the same temporary file across processes. | Exclusively create each sibling, retry collisions, close before atomic rename and clean only owned temporary files. |
| `sp42-server/live_queue.rs:296–355`, `ingestion_supervisor.rs:216–227`, `runtime_status.rs:246`, `sp42-live/backlog_runtime.rs:79,128–154` | Concurrent polls and manual filters overwrite the shared continuation. | Serialize shared initialize → fetch → checkpoint per root and wiki across processes. Give filtered and paginated reads isolated state. |
| `sp42-desktop/src-tauri/src/desktop.rs:103–106,133–164`, `sp42-server/main.rs:300–351` | The window can contact a missing or unrelated listener before its child binds. | Wait for a bounded, child-specific post-bind readiness signal. Handle termination and timeout before opening the window. Remote mode stays independent. |
| `sp42-app/app.rs:61–105,241–258,454–459,567`, `platform/auth.rs:141–145,210–268,312–315`, `platform/http.rs:43–50,174–185` | A stale session probe or background status response can overwrite identity or CSRF after logout. A 401 on the probe can re-enter refresh. | Cancel superseded probes and commit only the current result. Fence token updates across session changes. A confirmed change must close the old view even on a failed follow-up. Do not recursively retry a session 401. |
| `sp42-app/pages/patrol/load_controller.rs:50–154`, `view_components.rs:100–109,338,438`, `eventstream_controller.rs:29–45` | Overlapping filters consume the wrong selection flag, replace newer rows or erase live events. | Capture load mode and selection before awaiting. Cancel replaced reads, guard every completion and preserve live arrivals. |
| `sp42-app/pages/patrol/action_controller.rs:90–122,182–197,230–260`, `revision_artifacts.rs:292–405` | Group and selection can change between submission and completion. Separate edit and patrol paths overlap. | Synchronously reserve one shared mutation slot, snapshot submitted IDs and note, then reconcile only those IDs and unchanged inputs. |
| `sp42-app/pages/patrol/revision_artifacts.rs:126–150,229–282`, `components/rendered_hunk_preview.rs:71–103` | A replaced read or old prefetch can repopulate invalidated entries. | Abort replaceable reads on disposal and reject stale cache fills. Keep existing active request tickets. |
| `sp42-app/pages/citation.rs:76–85,188–201,516,589–607,676–689,792–804,899–922`, `citation/actions.rs:139–195` | Reverification can recreate a sibling's unlocked card. Failed session lookups can start a second local login. | Hold a report-wide claim until the operation completes. Distinguish an unavailable session check from a confirmed anonymous session. |

**Planner review.** Approved this design for implementation. In-process reservations cover overlapping work. They cannot establish exactly-once delivery after an ambiguous upstream failure, a process restart or across independent replicas. The external service controls final write preconditions. Never hold a session map guard over I/O. Use bounded or released key sets, scoped cancellation for reads and a synchronous claim for writes. Test ten overlapping submissions, different keys, reverse completions and release on cancellation. Existing atomic feedback drains, consumed OAuth states, single-owner event reducers, local toggles and serialized page submissions need no duplicate lock.

### #8 B · Concurrency checks

The static check rejected 22 sites in 0.12 s. These include the unscoped wiki-suggestion effect at `sp42-app/app.rs:470` and all three write credential lookups. Self-tests reject an asynchronous find followed by an unguarded update, late guard acquisition, an unscoped effect setter and a nonexclusive temporary file. Dynamic tests must verify exclusion and cancellation because syntax alone cannot establish those properties.

### #8 C–D · Concurrency and startup

- Checkpoint writers use exclusive same-directory temporary files. File locks span credential updates and shared wiki cursor polls. The stable lock files stay in place to avoid races between opens. Filtered polling keeps independent state. Local credential setup now refuses to overwrite a symlink or nonregular file. The desktop waits for its own child to confirm the bind before showing the window.
- Review opens serialize before fetching revisions. The server rejects overlapping identical writes for a session, pins the verified credentials and orders audit appends by wiki and title. Only explicit revision conflicts allow up to two renewed merge attempts. No retry follows an ambiguous failure. This does not provide durable or cross-replica idempotency.
- Reads cancel on replacement and view disposal. Session probes, queue filters, selection changes, recent arrivals and prefetches guard publication. A shared synchronous claim covers toolbar, shortcut, inline, tag and repair submissions. Only submitted rows and unchanged inputs are cleared.
- The regular release initially measured 1,842,971 raw bytes. Binaryen function merging with reference types and Wasm GC reduced it to 1,751,030 raw and 704,218 gzip within unchanged ceilings. Tested current Chromium and Node 24. Older WebViews without Wasm GC support may reject this output. No change to HTTP routes, public schemas or persisted formats.
- All 1,331 host and 128 Wasm tests passed, with one live test ignored. Each ten-request action and repair race produced one upstream save and nine conflicts. Ten concurrent ledger appends preserved an outside edit. Ten filtered polls left the shared checkpoint intact. Real bind success, occupied port, cancellation and two readiness unit tests passed. A Chromium fixture saw nine aborts, one logout for ten clicks, no stale identity and no recursive 401. Retry, light mobile and dark desktop smoke checks passed.
- Locked build, strict Clippy, formatting, static checks (22 to zero for concurrency, 0.11 s), release configuration and diff review passed. Review checked cancellation while waiting, credential changes and error propagation. Full GTK packaging and lead review remain separate checks.

## #9 A · Shared business policies

Snapshot `98b2c11`. Locations below omit `crates/sp42-` and the crate's `src/`. A jscpd 5.5.0 discovery run at 60 tokens and 2% found 231 pairs at 3.1% including fixtures. Production Rust contained 94 pairs at 1.89% of lines. This passes the threshold but misses semantic differences. Check the rules below separately.

| Location | Drift and impact | Target interface |
|---|---|---|
| `cli/main.rs:2849–2881,2989–3026,3078–3115,3151–3175,3206–3213` | Four bootstraps. The action POST only sends a cookie, unlike the page and repair commands. | One private bridge session constructor and authenticated POST builder. Require both credentials before sending. Keep public proposals separate. |
| `server/action_routes.rs:62–67`, `citation_routes.rs:204–209,318–323,481–486`, `review_routes.rs:89–99`, `session_runtime.rs:90–104` | Touching the session before checking CSRF extends idle lifetime on refusal. | Require checked snapshot before updating last seen or reserving writes. Preserve existing status and refusal reasons. |
| `server/auth_routes.rs:251–266,443–462`, `oauth_runtime.rs:117–174` | Separate logout implementations and authorization grants can drift. | Share checked removal and grant construction, preserve pending callback and distinct responses. |
| `server/action_routes.rs:119–143,171–191,966–984`, `citation_routes.rs:463–473,519–545` | Permission denial and no-change success classification duplicated in history and responses. | One edit check and execution summary, retain route-specific preview and refusal text. |
| `server/citation_routes.rs:212–246,332–355`, `review_routes.rs:115–147` | Repeated pin and read steps risk mixing revisions. | Share revision resolution and extraction while preserving explicit revision, URL and latest rules for each command. |
| `server/main.rs:667–747`, `storage_routes.rs:152–217` | Two projections of public logical document names. | Reuse a public subset mapping without extending public access. |
| `app/components/action_bar.rs:22–39,58–86`, `pages/patrol/{view_components.rs:545,keyboard_controller.rs:18,action_controller.rs:62}` | Raw rights or stale preflight can enable an action for a different revision. Keyboard dispatch skips the UI decision. | One current-revision preflight for rendering and submission. Honor server denials and use the domain builder on selection changes. |
| `live/live_operator.rs:83,89,125–130,189–199`, `app/platform/live.rs:28–38`, `server/live_queue.rs:48` | Two flags fail to round-trip. Tag and continuation delimiters can introduce extra query fields. | One encoded query renderer preserving keys, supported separators and explicit user choices. |
| `live/recent_changes.rs:264,288`, `stream_ingestor.rs:150,226`, `app/pages/patrol/eventstream_controller.rs:73,133–156`, `platform/types.rs:51–59` | Numeric usernames and IPv6 misclassified. A large addition is reported as removal, and temporary users as anonymous. | Standard editor conversion and one delta calculation. Preserve entity exemption and existing weights. |
| `app/pages/patrol/{action_controller.rs:168,queue_controller.rs:146}`, `components/{context_header.rs:45,queue_column.rs:35}`, `platform/review_workbench.rs:207` | Handwritten labels can repeat the temporary marker. | Use stable editor label and retain one role indicator. |
| `platform/diff_engine.rs:952,1131`, `article_inventory.rs:247`, `media_diff.rs:304–385` | An all-equals line can panic while slicing a heading. Independent scanners can disagree about nesting and move matches. | Private checked heading, top-level delimiter and normalized hunk helpers. |
| `platform/training_data.rs:73–78`, `review_workbench.rs:91–112`, `patrol/{operator_summary.rs:65,patrol_session_digest.rs:74,228,patrol_scenario_report.rs:474,shell_state.rs:293,323}`, `reporting/debug_snapshot.rs:196`, `devtools/surface.rs:431`, `app/inspector.rs:78`, `cli/main.rs:2437` | Multiline quoted notes overcount training rows. | Count records from the paired JSONL or the canonical summary. Test quoted newlines. |
| `patrol/operator_summary.rs:45,109,249`, `patrol_session_digest.rs:54,118,244`, `shell_state.rs:70` | Repeated selection, summary and severity logic. | Reuse the operator projection and preserve distinct report headings. |
| `types/timestamp.rs:82–109`, `assessment/ga_appendix.rs:86,560,655`, `citation/bare_url_repair.rs:301`, `server/storage_routes.rs:702`, `action_routes.rs:371,616,749–798` | Four UTC conversions and a second clock can choose different dates. Source and archive annotations also repeat. | Use the canonical civil date and injected execution time. Keep public wrappers, locale and per-report presentation. |
| `app/components/{patrol_scenario_panel.rs:272,patrol_session_digest_panel.rs:135,shell_state_panel.rs:178,diff_viewer.rs:963,1086,1328,rendered_highlight.rs:93}` | Independent severity labels and selection insertion logic. | Shared presentation decisions, selection handler and newline splitter. |
| `app/pages/{article.rs:324,citation.rs:1208,patrol/view_components.rs:562}`, `components/filter_bar.rs:321`, `platform/{live.rs:49,85,article.rs:15,coordination.rs:252,debug.rs:88}` | Repeated input handling and typed GET decoding can diverge on absent input and transport failures. | Shared typed adapters, preserve request-specific labels and specialized parsers. |

**Planner review.** Approved private helpers, existing shared methods and a standard conversion on the existing editor type. No changed published exports or wire models. Keep independent DTO shapes, primitive prop builders, simple layout wrappers, test fixtures, intentional second reads before writes, inverse timestamp parsing and separate SSE/WebSocket events. No billing, JavaScript date or currency formatting policy found. Test permission denial, clock boundaries, filter round trips, editor classification, malformed headings and multiline training labels.

### #9 B · Policy and copy detection

The combined run on production sources took 0.58 s and rejected 34 policy sites. A synthetic duplicate pair failed jscpd at 50% against the 2% limit. The check omits test modules, preserves production items after inline tests, and checks for ad-hoc browser formatters. CI tooling uses jscpd 5.5.0 (MIT) from an isolated npm lock with lifecycle scripts disabled. The tool uses one platform-specific binary on Linux. It does not enter the application bundle.

### #9 A–B addendum · CLI runtime

A real loopback check showed a second form of drift in `cli/main.rs:1733,1741,2619,2710`. Verify and review entered Tokio, while bare URL, action and report paths used a fixture executor. The action command exited 101 with a missing-reactor panic before reaching the bridge. Apply one runtime constructor to network commands, restrict fixture execution to offline previews and exercise the real CLI against a local two-step bridge.

### #9 C–D · Shared policies

- The CLI now binds a checked cookie and CSRF header to one bridge, with credentials redacted and redirects disabled on authenticated calls. The actual command passed the two-request integration fixture. An unavailable loopback bridge now exits 1 with a normal diagnostic. Anonymous read-only proposals still work separately.
- The server checks CSRF before refreshing idle time, shares grant and logout rules, classifies save outcomes once and pins revisions before extraction. Public storage resolution uses an explicit subset of logical keys. No training documents became public. Shared dates use injected time, including leap-day and signed-calendar tests.
- Patrol keyboard and toolbar decisions use the same revision. Filter tests exercise all four flag combinations plus reserved delimiters through Axum. Numeric names, IPv6, temporary users and additions now produce the correct quick signals. Browser reads, inputs, selection and status displays share the relevant adapters. A checked heading parser handles all-equals rows. Summary builders count generated records independently of quoted newlines in CSV.
- The 34 policy findings and four executor findings are clear. jscpd measured 66 pairs and 1.29% duplicated production lines in 0.65 s including the policy scan. Independent UI prop declarations, report shapes and fixture data remain separate. The benchmark excludes tests. The CLI integration fixture exercises real sockets.
- Passed 1,347 host and 134 Wasm tests with one live test ignored. Current Chromium passed session races, retry and workspace smoke tests. Release size was 1,765,024 raw and 711,049 gzip bytes. Diff review checked route-specific error codes, authorization timing, cancellation, selection and explicit revision precedence.

## #2 A · Resource lifetimes

Snapshot `a4ba9ae`. Each directory was inspected separately. Paths are relative to the named crate. Keep command futures and poll subscriptions scoped, close transports on the last owner, and do not cancel submitted writes on view changes.

| Module and location | Resource at risk | Target |
|---|---|---|
| `sp42-server/src/main.rs:366–380`, `ingestion_supervisor.rs:21–34,61–70` | Termination signals interrupt HTTP writes and poll workers. | Install signal receivers before announcing readiness. Stop intake, notify workers and sockets, wait for a bounded drain and surface failures. |
| `sp42-server/src/main.rs:450–525`, `coordination.rs:130–160,361–370` | A stalled socket or cancellation before disconnect can prevent room eviction. | Bound sends, track liveness and release a per-connection registration even on cancellation. |
| `sp42-server/src/tests.rs:114–120,3927`, `citation_routes.rs:549`, `parsoid_editor.rs:622` | Test credentials and detached mock listeners outlive their fixtures. | Scoped directory and task owners, release on failure too. |
| `sp42-desktop/src-tauri/src/desktop.rs:121–124,155–160,180–203` | Confirmed termination leaves the child and stdin in state. A vetoable exit request kills a running backend. | Retire the matching generation only, stop on final exit and startup failure. Test delayed termination, duplicate stop and cancelled exit. |
| `sp42-app/src/platform/runtime.rs:219–228,280–286,323–325,347–353,490–545`, `platform/eventstream.rs:120–122` | Dropping a clone closes the shared connection. Closing JS transports with handlers still attached risks use of freed callbacks. | Last-owner lease, unregister before close even on reconnect. Check pending event queues for bounds. |
| `sp42-app/src/platform/runtime.rs:24–77` | Dropping a GET receiver leaves its network task running through body decode. | Check cancellation before dispatch and race it through body consumption. Keep writes independent. |
| `sp42-app/src/platform/pwa.rs:618–628,699–706`, `app.rs:107–117,183–191`, `platform/http.rs:18–28` | Listeners can leak even on failed registration. Unauthorized and visibility callbacks can target a disposed owner. | Retain exact event handles. Revoke the current callback by identity and remove on cleanup. |
| `sp42-app/src/lib.rs:26–41,57–58,81,89`, `main.rs:3` | Either entry can mount and forget a root. Diagnostic startup work is detached. | Idempotent startup, own the unmount handle, scope bootstrap. Preserve both exported paths. |

Reviewed the CLI heartbeat and intentional repeating long poll, fetch timeouts, shared UI and MCP. No extra long-lived listener or unowned file handle found there. Declarative events, scoped request futures and lock sidecars are intentional. The revision caches at `sp42-server/src/revision_artifacts.rs:189,248,270,328` and `sp42-app/src/pages/patrol/revision_artifacts.rs:71,119,294` belong to #15. Also carry the review registry at `sp42-server/src/review_routes.rs:163,456` into that retention review. Pending feedback and explicit reopen rules cannot be lost to eviction.

### #2 B · Resource check

The first production and fixture scan reported 23 sites in 0.38 s. Injected missing observer, Blob, callback and listener teardown, raw pipe use and ungraceful server startup all failed. The static check detects obvious missing cleanup in each adapter. Runtime tests must verify exact handle identity and ordering.

### #2 C · Ownership and shutdown

- The server handles SIGINT and SIGTERM before advertising readiness. A shared 30-second budget covers HTTP, supervisor tasks and upgraded sockets. The final runtime shutdown allows one more second. A 55-second review poll now wakes on shutdown and rechecks feedback. WebSockets use 30-second protocol pings, a 90-second inbound deadline and a five-second send bound. Dropping the receiver releases the room on cancellation.
- The desktop releases a confirmed dead child only when its generation matches. Cancelled exit requests leave the child running. Auth fixture directories and mock listeners have scoped owners. Tokio's signal feature brings in signal-hook-registry 1.4.8. The tests reuse tempfile from the existing lock.
- The shell keeps one mount. Its callbacks and reads stop on final page hide. Back/forward-cache suspension preserves the view. EventSource and WebSocket clones share ownership. Reconnect and final disposal clear handlers before close. Each queue is limited to 1,024 entries with an explicit overflow signal. Abandoned GETs stop even while reading a body. Submitted writes stay independent.
- Two further checks caught the permanent loading-shell listener at `index.html:66` and the long poll at `sp42-server/src/review_routes.rs:388`. Startup now listens once. The service worker retains its own lifetime listeners. The resource gate reports zero. The Node warning self-test reproduces an excessive listener count and verifies a failing process.

### #2 D · Verification

1,357 host tests passed, one live test ignored. All 140 Wasm tests passed with the Node warning hook, together with the service worker suite and seven standalone desktop checks. SIGINT and SIGTERM each closed an upgraded socket and completed an accepted POST before exit. A mock listener released its port in the original runtime. Five Chromium mount cycles with ten entry calls each showed exactly one listener per watched event, zero after disposal and no teardown on simulated back/forward suspension. Session races, retry and workspace smoke tests passed. Release 1,769,271 raw and 712,182 gzip bytes. Host Clippy, dependency, configuration and security checks passed. The extra cross-target Wasm Clippy pass reported pre-existing pedantic and documentation findings outside the cleanup changes. Diff review checked close ordering, stale monitor generations, pending writes, explicit timeout errors and unchanged HTTP responses.

## Wave 4 · #3 · Fetching and asynchronous work

### A · Discovery at `5eb610a`

Paths relative to `crates/`. Each row shows the critical dependency and the risk of independent or repeated I/O.

| Module and line | Finding and risk | Proposed change |
| --- | --- | --- |
| `sp42-cli/src/main.rs:1084–1104,2732–2783` | Nine independent diagnostic GETs incur nine round trips. JSONL cases would multiply inference concurrency if naively joined. | Overlap the fixed GET set, preserve first error in endpoint order. Keep the shared model panel within its configured cap. |
| `sp42-app/src/platform/bootstrap.rs:17–52` | Four diagnostic reads wait for PWA initialization and each other. | Join under the root read ticket, preserve ordered diagnostics. Test overlapping request spans. |
| `sp42-app/src/pages/patrol/revision_artifacts.rs:130–164,226–252` | Unbounded serial queue prefetch overlaps the selected pair. | Bound speculative reads, deduplicate complete pairs and retain cancellation. |
| `sp42-app/src/pages/citation.rs:730,919–926` | Each open panel refetches all proposals for a revision. | Share lazy, revision-scoped reads across sibling rows, expire on writes and allow retries. |
| `sp42-server/src/auth_routes.rs:138–158`, `wikimedia_capabilities.rs:126–128` | Profile is repeated and token and rights reads are serialized. | Reuse the validated identity and overlap independent reads after success. |
| `sp42-server/src/storage_routes.rs:433–480,561–583` | Loading preferences, registry and rules waits for unrelated reads. | Join with separate notes. Keep team selection after registry and conflict rereads after writes. |
| `sp42-server/src/live_queue.rs:129–133,439–451,483–491`, `revision_artifacts.rs:206–221` | Risk blocks the diff, a missing pair can be requested twice, rendering sides serialize. | Load the pair once alongside scoring, join before/after, keep section lookup before HTML. |
| `sp42-server/src/runtime_status.rs:178,235–239,297–306`, `session_runtime.rs:129–136` | Repeated readiness, coordination and session snapshots can disagree. | Reuse request-local values, join unrelated reads only. |
| `sp42-server/src/citation_routes.rs:122–126,584–641`, `parsoid_editor.rs:281–289` | Duplicate URL requests consume rate quota and independent edit preparation is serialized. | Deduplicate including misses and pace distinct calls. Overlap independent read-only work, preserve token checks before writes in `action_routes.rs:359–406,608–610`. |
| `sp42-citation/src/citation/concurrency.rs:27–31`, `page.rs:814–822,919–969` | A slow first result holds completed slots. Whole chunks block ready work. | Refill slots on completion and restore input order, respecting page and book concurrency caps. |
| `sp42-citation/src/citation/page.rs:265–267,328–340,706,958`, `openlibrary.rs:427–448`, `search_inside.rs:314` | Repeated book, archive or metadata requests and repeated overflow sources. | Share per-page lookups, keep distinct claims, archive priority and body memory bounds. |

There is no SQL ORM in these request paths. Count network calls instead. Exclusions include send → decode, auth → conditional reads, stream checkpoints, rate limits, ordered first-hit search, Wikidata statement → label lookup, credential and token preconditions, fixture-only in-memory previews and write/readback. Cross-request cache misses belong to #15.

### B · Regression gate

`scripts/check-fetching.py` found 18 sites in 0.14 s. It detects ordered buffering, recognized independent read pairs, fetch loops and direct transport in leaves. The self-test distinguishes looped reads from an ordered cursor and response decoding. Review loop exceptions individually, including socket sends, upstream pacing, retry and first-hit selection. Use integration counters for actual concurrency and request multiplicity.

### C · Changes and additional review

- Expanded the check to include looped awaits inside callbacks and reads under unfamiliar names. The original tree has 22 matches under this rule. An independent CLI review also found `sp42-cli/src/main.rs:736–745` waiting for irrelevant standard input before server diagnostics. The additional check failed on the actual dispatch before the fix.
- The CLI issues its nine report requests together and returns ordered errors. The browser joins diagnostic reads under one cancellation owner and limits speculative diffs to eight distinct unselected candidates with two workers. Sibling repair panels share reads per report and revision. Successful edits invalidate previews. Failures remain retryable.
- Server sign-in reuses the callback identity, checks rights and tokens concurrently and keeps the original error priority. Live views reuse session, room and supervisor data. Only the initial document reads overlap. Team selection still requires the registry. Creation, conflict resolution and patrolling keep their write order. Fetch a missing revision pair once alongside optional scoring. Join the two rendering sides and independent Parsoid inputs. Citoid keeps its pacing for distinct URLs, including failures.
- Page verification refills completed slots immediately and restores input order. Each primary source feeds all its own claims. Web and book work share the page limit, with at most three book slots. The single-slot schedule remains sequential. Archives and scan bodies share the 64 MiB retention budget. When that budget is exhausted, a later fallback may need to refetch an unretained response. No cache crosses requests.

### D · Verification and review

The final rule found 23 sites on the original tree and zero after remediation (0.13 s). The old bundle stalled at one diagnostic in the Chrome barrier test. The new bundle reached all four endpoints before any response. Nine CLI endpoints overlap with stdin held open. The profile, storage, revision and citation tests check call counts, overlap, single-slot scheduling and fallback order. All 1,370 host and 148 Wasm tests passed, with one credentialed live integration ignored. Workspace build, Clippy, service worker, security and static checks passed.

The first release exceeded the gzip limit by 868 bytes. Replacing the prefetch scheduler with two workers left only 79 bytes of headroom. Starting Binaryen at `-O1` before function merging and the final `-Oz` reduced the same input from 1,788,008 raw / 720,817 gzip bytes to 1,554,835 / 655,052. No ceilings changed. All 33 generated exports and 170 imports matched. Chromium passed overlapping reads, mount teardown, authentication races, retry and all workspace tabs at both screen sizes. Diff review covered stable error priority, stale panel completion, request cancellation, public contracts, ordered writes and the intentional removal of the standard-input dependency for `preview server-report`.

## Wave 4 · #6 · Payload size and projection

### A · Discovery at `ee4d0d0`

Paths relative to `crates/`. No SQL, ORM, GraphQL fragments or SSR hydration scripts were found. Test real byte boundaries, retained collection sizes and remote request counts. Do not silently truncate any published list.

| Site | Defect and risk | Proposed fix |
| --- | --- | --- |
| `sp42-fetch/src/client.rs:231–279`, `sp42-server/src/runtime_adapters.rs:49–53,115–132`, `wiki_reads.rs:53,160` | Only guarded source fetches enforce declared and streamed byte limits. Auth, Citoid and wiki adapters can buffer and copy arbitrary bodies. | Reuse a checked collector, preserve status handling, never retry uncertain writes. |
| `sp42-cli/src/bridge.rs:47`, `main.rs:2818,2879,2921,3002,3065,3125,3133,3381` | Unbounded bridge JSON, including nine simultaneous report responses. | Bound successful and refusal bodies before typed decoding. Retain the report's complete JSON representation. |
| `sp42-server/src/revision_artifacts.rs:109–160,250–325,370` | Cold media and text requests also enrich entity labels. | Defer enrichment until the content report needs it, keep label failure fallback. |
| `sp42-server/src/coordination.rs:187–193,285–300`, `live_queue.rs:299–303,384,410,931`, `state.rs:37`, `runtime_status.rs:293` | Count-only reads build whole rooms. Ranking duplicates events just to retain a cursor. Filtered reads and status clone supervisor queues. | Count by reference, materialize only selected room details, separate status and continuation from event ownership. |
| `sp42-server/src/action_routes.rs:172,741,763,858`, `action_feedback.rs:36`, `wiki_reads.rs:113` | Raw preview text can reflect upstream credentials. | Limit the UTF-8 work and protect sensitive fields without changing preview keys. |
| `sp42-app/src/platform/http.rs:182–194`, `platform/runtime.rs:94` | Unbounded successful and failed fetch buffering. | Bound actual bytes, cancel excess reads and preserve status and 401 handling. |
| `sp42-app/src/pages/patrol/load_controller.rs:164–192`, `pages/patrol.rs:108,130`, `patrol/view_components.rs:167,287,543`, `patrol/action_controller.rs:113` | The merged queue and cached diffs remain in full view copies. | Retain only consumed view fields. Borrow totals and identity. |
| `sp42-app/src/pages/article.rs:23,94,135–150,278,306`, `pages/citation.rs:187,249–274,322,424` | Full inventories and evidence copied repeatedly for truncated previews or sorting. | Project inventory totals and visible prefixes, move findings into presentation groups. |
| `sp42-app/src/platform/debug.rs:92–108,132–151,191`, `platform/auth.rs:387–425`, `pages/citation/repair.rs:91–96` | Generic JSON intermediates and unused proposal fields. | Decode only needed fields where partial decoding preserves boundary validation. |
| `sp42-app/src/pages/patrol/eventstream_controller.rs:31–45`, `patrol/queue_controller.rs:27–74`, `platform/eventstream.rs:81–146`, `components/diff_viewer.rs:489,546,609` | Duplicate event data, eager highlights for collapsed hunks. | Borrow queue and stream fields, delay presentation work until expansion. Recheck render costs in #10. |
| `sp42-citation/src/citation/verify.rs:691–712,775–799,1215–1224`, `page/sources.rs:182–206`, `page.rs:779–783`, `search_inside.rs:424–440` | Unused page audit votes retained, full source converted into characters for a 700-character excerpt, matches cloned before truncation to eight. | Keep votes for standalone results. Use UTF-8 windows and limit after filtering but before cloning. |
| `sp42-platform/src/wikibase.rs:597–638,713–772`, `sp42-mcp/src/wikidata.rs:56–68` | Main slot text copied from JSON. A single statement lookup hydrates unrelated entity details. | Move slot text and select requested claim data locally. Keep required reference snaks and fallback labels. |

Exclude bounded history, normalized queue limits, explicit complete inspection and review APIs, required full write inputs, intentional hover prefetch and consumed recent-change properties. Adding mandatory pagination or changing the Wikidata response flavor would break contracts.

### B · Regression gate

`scripts/check-payloads.py` found 31 sites in 0.19 s, including two more view copies in `components/patrol_scenario_panel.rs:21` and `components/patrol_session_digest_panel.rs:16` and an event clone in `sp42-server/src/ingestion_supervisor.rs:242`. Synthetic unbounded ORM, SQL, response, collection and view examples failed. Projected and bounded cases passed.

### C · Changes

- Auth and metadata have a 1 MiB budget. Documents and CLI reports have a 32 MiB per-response budget. The browser streams decoded success bodies up to 32 MiB and refusal details up to 64 KiB. Large responses fail explicitly. Oversized refusals keep their status, including 401. The untrusted source limit remains 8 MiB. The transport fixture now owns its response tasks and releases unused redirect listeners.
- Server room counts use borrowed data, queue status shares immutable snapshots, and pair loading delays label resolution until the content endpoint requests it. Credential-bearing preview strings are redacted before receipt, history or feedback. Revision text moves out of the parsed tree. The MCP projection preserves complete references from the requested statement.
- Page verification skips model audit records discarded by page reports. Standalone verification keeps them. Source excerpts slice bounded UTF-8 windows. Book snippets select the first eight matching hits. No published response fields changed.
- Browser adapters decode typed objects directly. Patrol retains a projection while the queue and artifact caches own their data. Inventory previews keep totals and at most 16 strings or 12 references/media entries. Citation cards borrow ordered findings. The repair view validates and drops declined entries. Display-time highlighting and event-loop costs are tracked separately in #10.

### D · Verification and review

The final gate also detects label resolution in the shared revision loader. It found 32 matches on the original tree and zero after remediation (0.17 s). All 1,384 host and 152 Wasm tests passed, with one live test ignored. Workspace build, Clippy, service worker, supply chain and static gates passed. Release size was 1,528,480 raw and 643,383 gzip bytes. Chromium cancelled a response with an understated length after crossing 32 MiB and recovered on retry. A three-verdict report preserved group order, totals, action ordinal and cancellation. Mount, authentication and two-size smoke fixtures also passed.

Review checked authorization, no second POST after a large receipt, no credential reflection in tested previews, deferred labels, UTF-8 boundaries, cursor and selection parity, and preservation of full standalone votes. Tests cover chunked, truncated and oversized input, including a large 401. The new limits reject oversized responses rather than returning partial JSON. The client must still receive the complete public wire representation. The projections reduce retained state.

## Wave 4 · #10 · CPU and render costs

### A · Discovery at `cfb6463`

Paths relative to `crates/`. Scope each worker to one source folder. Exclude startup-only initialization, small bounded leaves and precompiled regular expressions.

| Module and lines | Cost and risk | Proposed change |
| --- | --- | --- |
| `sp42-platform/src/diff_engine.rs:418–443,513,1231,1331–1386`, `article_inventory.rs:96–132,283` | Repeated case folding of the remaining article can process about 10 GB for a 100 kB plain string. Notes re-extract references. | Fold once, keep monotone byte offsets and reuse extraction. Test mixed Unicode and malformed input. |
| `sp42-platform/src/diff_engine.rs:313,324,349–369,525–548,858,953,1072–1089,1142–1165` | Unbounded diff and n-gram costs, repeated heading scans and rebuilt move word bags. | Bound detail work while preserving both source texts. Index headings and signatures, preserve duplicate-word semantics. |
| `sp42-platform/src/wikibase.rs:945–956,1749–1775`, `review_session.rs:465–473` | Repeated property and marker scans. Statement matching repeatedly searches unmatched statements. | First ordinal map and ordered keyed candidates, with GUID priority and duplicate tests. |
| `sp42-platform/src/training_data.rs:34–70`, `wiki_storage.rs:356–395` | Per-row serialization and copied storage values. | Write to one buffer, compare exact bytes including escaping and newline behavior. |
| `sp42-citation/src/citation/locate_quote.rs:179–220,297–333`, `verify.rs:544–566,1002` | The 50-window limit does not bound the full LCS matrix for long quotes. Repeated normalization and numeric-token scans magnify the cost. | Rolling rows with stable span tie-breaking, indexed numeric membership and reuse prepared source data. Preserve match thresholds. |
| `sp42-server/src/static_assets.rs:76–91,133`, `live_queue.rs:598,622,718–755` | Synchronous existence probes and repeated trust scans on request paths. | Async reads with missing-only fallback. Index trusted contributors per source and keep source order. |
| `sp42-server/src/revision_artifacts.rs:288–335,515,588`, `parsoid_editor.rs:63,163–254,270,287,319`, `wiki_response.rs:159` | Parsing, full diffs and DOM operations block the async executor. | Bounded CPU work outside request locks. Keep permits through cancellation. Test progress of independent requests. |
| `sp42-server/src/operator_live.rs:36–42`, `revision_artifacts.rs:43–181`, `citation_routes.rs:224,322`, `main.rs:773,818`, `review_routes.rs:106,183` | Large JSON encoding and document analysis can monopolize worker threads. | Move heavy serialization or analysis off the executor. Preserve response bodies, content types, status and nulls. |
| `sp42-server/src/coordination.rs:23–27,128–149,327–344`, `socket.rs:97–121`, `session_runtime.rs:96–99,148–167,293–329`, `main.rs:1036,1055` | Frame cloning per subscriber and repeated full expiry scans. | Share immutable frames and amortize sweeps with exact authorization and count checks. |
| `sp42-app/src/pages/patrol.rs:127–147`, `patrol/revision_artifacts.rs:258–269`, `patrol/view_components.rs:408,480–508` | Unrelated changes republish selection, recreate the grid and can reset the editor. | Separate auth, selection metadata and revision-pair dependencies. Test that live arrivals leave the editor intact. |
| `sp42-app/src/pages/patrol/queue_controller.rs:95–119`, `eventstream_controller.rs:31–45`, `keyboard_controller.rs:26,36`, `components/queue_column.rs:29–112` | Quadratic grouping and up to 200 rows copied or reconstructed on prepend. | Ordered tuple index, update only on accepted events and use stable keyed rows with current metadata. |
| `sp42-app/src/components/diff_viewer.rs:254–291,489–490,546–547,609–620,842–915,1256,1329`, `rendered_hunk_preview.rs:65–83`, `rendered_highlight.rs:60–71,198` | Eager collapsed preview work, broad invalidation and repeated suffix searches. | Lazy per-hunk projections, share immutable rows, cap initial render sizes, retain the next match per phrase. |
| `sp42-app/src/pages/citation.rs:181–211,239–274,326–354`, `citation/report.rs:25–35`, `components/entity_diff_viewer.rs:36–54`, `media_diff_gallery.rs:21–101` | Large reports construct all rows including collapsed groups. | Render in bounded windows with all rows reachable, keeping group counts and order. |

No forced layout read/write interleaving was found. Rust's regex engine avoids backtracking and the citation patterns inspected are already lazy statics. The inventory previews now cap their own row counts.

Additional traces in the same modules

| Module and lines | Cost and risk | Proposed change |
| --- | --- | --- |
| `sp42-server/src/operation_locks.rs:13,41–45,68–75,98–105`, `review_routes.rs:203–208`, `coordination.rs:219–228`, `static_assets.rs:114–115` | Repeated payload hashing and sorting under locks, repeated encoding of constant wiki IDs. | Precompute hash but keep exact equality, sort snapshots after unlock and share immutable bytes. |
| `sp42-citation/src/citation/extract.rs:139–141,169,250–266`, `locate_quote.rs:100–108`, `verify.rs:691–698` | Repeated sentence and prefix scans and redundant source preparation. | Use ordered sentence offsets, incremental fragment cursors and one verification-local source. |

### B · Static gate

`scripts/check-hotpaths.py` took 0.12 s for the initial scan. Six negative controls and three safe examples passed. The first 18 reports included two single-actor insert checks in `storage_routes.rs:302,316`. Those scans run once per document so the repeated trust lookup rule applies to live queue ranking. The corrected baseline is 16. Rendering counts, cancellation and match equivalence require runtime tests.

### C · Changes and regression evidence

- `sp42-citation/src/citation/` reuses lazy source normalization across repair, verdict assembly and audit output. Each candidate window stores one row of spans. A bounded reference implementation checked 16,129 sequence pairs, including duplicates and backtrace ties. All 359 citation tests passed. Exact hits bypass source preparation. The 50-anchor, 85% and numeric-token rules are unchanged.
- `sp42-ui/src/primitives/` accepts reactive headings and inspector visibility, and mounts an opted-in collapsed disclosure on first toggle. `sp42-app/src/` uses keyed append-only pages for immutable report rows. A 102-finding Chromium test correctly failed against the preceding build with 101 active and one collapsed card already rendered. It requires 30 and zero, reaches the last row, then checks the identity and content of an open editor.
- `sp42-platform/src/` indexes marker and statement lookup, serializes borrowed storage payloads and eliminates suffix case folding. For pairs above 512 KiB or 4,096 detail tokens, compare the changed middle after stripping common edges. Oversized replacements may have coarser hints. All original changed text remains available.
- `sp42-server/src/` indexes trust and deadlines, shares frame bytes, limits blocking work and moves expensive processing off the async executor. A running CPU task keeps its permit if the caller disconnects. Exact key equality remains authoritative after hashing.

### D · Verification and review

The hot path gate fell from 16 to zero in 0.10 s. The CSS gate now recognizes Leptos reactive class directives and still rejects commented examples. All other source checks, clone detection (1.25% of lines), secret scan, dependency checks and eight service worker tests passed. Host Clippy caught a 25,464-byte future. After boxing the offloaded JSON work the host build, 1,408 tests and strict workspace Clippy passed, with one live test ignored. All 161 Wasm tests passed, including repeated-arrival and 200-row selection tests. Release size was 1,592,312 bytes raw and 668,761 gzip. Chromium reached all 102 findings with the same editor node and unsaved draft, plus passed the previous overlap, stream-limit, session and disposal tests. Review checked exact score and trust ordering, expiration at equality, cancellation ownership, cold/warm JSON shapes and quote evidence offsets.

A separate strict Wasm-target Clippy run outside the existing CI suite still reports 132 findings across the app plus a target-dependent file-drop lint in `sp42-types`. Track these for correction before the final grade assessment.

## Audit #15 · Cache invalidation, stampedes and memory bounds

### A · Discovery at `7cf359f`

Paths below are relative to `crates/` except for the root HTML. Investigate one module per worker. No GraphQL query client, IndexedDB store or SPA tenant client exists. Authorization is enforced by Wikimedia for the current credential. A shared revision ID does not imply the same access rights.

| Location | Defect or risk | Design |
| --- | --- | --- |
| `sp42-server/src/revision_artifacts.rs:41–114,221–230,284–329,463–474`, `wiki_reads.rs:135–138`, `state.rs:138–140,201–202` | High. Cached text, media, entity data and rendered sections were shared across credentials. Five-minute hit checks never reclaim unrelated keys. Concurrent misses repeat reads. | Scope values and in-flight work to a session generation or the local principal, wiki, pair and optional hunk. Bound entries and weight. Fence old fills on removal, release waits after failure and never retain errors. |
| `sp42-server/src/auth_routes.rs:252–268,451–455`, `session_runtime.rs:162–181,306–324`, `revision_artifacts.rs:174–198,452–460` | Logout/rotation leaves cached content, a failed label lookup freezes raw IDs. | Tie retention to session lifetime and let failed enrichment recover without losing raw-ID output. Historical revisions use new keys after saves. |
| `sp42-server/src/main.rs:849–881,916–971,1034–1076`, `state.rs:257`, `action_routes.rs:84–86,278–312` | Probes race, stale grants survive permission rejection and failures are cached for 30 s. Negative elapsed times extend freshness. | Coalesce per subject and wiki, order explicit refreshes, purge revoked grants, bound the session set and reject future timestamps. Preserve local-only fallback. |
| `sp42-app/src/pages/patrol/revision_artifacts.rs:66–77,96–132,155–222,285–356,404–465`, `action_controller.rs:239–273` | Distinct pairs survive queue turnover without an entry or byte cap. Only text invalidates on inline writes. | Bound successful fills, keep active oversized results visible, invalidate both maps on accepted actions and discard late prefetches. Keep foreground/prefetch coalescing. |
| `sp42-app/src/components/rendered_hunk_preview.rs:63–75,92–134`, `diff_viewer.rs:165` | Every closed preview retains heavy HTML including late completions. | Bound retained closed previews and errors without evicting visible work. Test reopening after collapse and concurrent siblings. |
| `sp42-app/src/app.rs:38–50,92–161,453–457`, `platform/config.rs:36–50`, `lib.rs:78–95`, `platform/runtime.rs:141–193` | Logout remounts the workspace and switching wikis reloads. No proven leak from these flows. Check retained diagnostics, back/forward restore and legacy unversioned bytes. | Test owner cleanup and identity changes. Keep legacy decoding and never persist credentials. |
| `sp42-app/static/sw.js:4–29,41–48,93–151,163–202`, `index.html:43–60` | GET fallback caches arbitrary same-origin routes, redirects and query strings. Reads span unrelated cache names. Activation and local cleanup delete unrelated data. | Explicit same-origin shell list, bounded hashed assets, current namespace only, no private or dynamic response reads or writes. Retire prior SP42 caches only. |
| `sp42-ui/src/theme.rs:11,125–135,147–159`, `index.html:17–25` | Unversioned preference, ignored storage errors and duplicate boot decoding. | Preserve the exported key and legacy theme tokens, version the saved preference and use the same fallback before first paint. Keep this non-user-specific device preference through logout. |
| `sp42-platform/src/user_analyzer.rs:61–112`, `lib.rs:186` | Exported entry-bounded LRU lacks revision and wiki context. No production caller found. | Keep legacy methods, add explicit scoped access and invalidation without a runtime clock dependency. |
| `sp42-types/src/traits.rs:28–37,137–178,245–274`, `timestamp.rs:15–46` | No shared eviction primitive. `MemoryStorage` has an explicit durable-until-remove contract. | Share an entry, byte and age bounded helper with caller-injected time. Do not evict underlying storage. |

Review sessions (`review_routes.rs:152–184`) are live state, including durable-in-process end decisions and pending feedback. Do not silently evict them. Citation page reads, repair proposals and Open Library lane discovery are request/owner scoped. Static wiki identifiers and the embedded policy are immutable. No incident or past disclosure was observed.

Trace additions. `sp42-server/src/auth_routes.rs:151–189` also seeds failed probes. `live_queue.rs:134–164,403–407,461` must use the same session owner as direct routes and check supervisor freshness. `sp42-app/src/pages/patrol/load_controller.rs:189–219` can seed a removed pair on refresh. `app.rs:64–89,115–117` retains workspace data if an unauthorized recheck fails. Test these cases without losing a valid session on a transient background failure.

### B · Static gate

`scripts/check-caches.py` took 0.19 s on the original code and identified 16 sites. Seven synthetic violations and four permitted cases passed. The rules distinguish module caches from local indexes, restrict browser writes and flag unsafe worker defaults. Runtime verification must prove isolation, invalidation and coalescing.

### C · Changes

- Server keys include an opaque sign-in generation, wiki, revision pair and optional hunk. Local credentials have a distinct owner. The shared five-minute store caps pairs at 96 entries and 48 MiB and previews at 128 entries and 16 MiB. Byte weights estimate retained data from serialized content and reserved label space. They do not measure total process memory. Oversized responses still render. Failed entity labels can be retried.
- Capability probes retain successful results for up to 30 seconds, 16 reports and 512 KiB per session. A forced refresh supersedes a regular read. Concurrent misses share work. Logout, replacement and expiry retire the owner. An upstream permission denial revokes the wiki grant and associated revisions. An epoch change cancels pending reads for that session, including other wikis, without evicting their grants. Late responses are checked through encoding.
- The browser retains at most 16 reports per kind (8 MiB content and 2 MiB media) and eight closed previews (2 MiB) for up to five minutes. Accepted actions evict text and media together. Session changes and failed required rechecks retire workspace state. Preference and byte storage have legacy decoding and versioned writes. Theme is a device preference.
- The worker isolates public shell paths and at most 12 hashed bundle files. Credentialed preloads, authorization, dynamic requests and private or redirected responses cannot seed storage. Activation purges only earlier SP42 shell versions.
- The public risk cache keeps existing instance-scoped methods for compatibility. Use one instance per wiki with those methods. New callers can key by wiki and revision and invalidate a subject explicitly. There were no production callers to migrate.

### D · Verification and review

All 16 static findings cleared (0.56 s on the repeat run). The workspace build, strict host Clippy, formatting, secrets and supply-chain gates, other audit checks and 1,428 host tests passed. One live credential test remained ignored. All 170 Wasm tests and 14 worker tests passed. Optimized release measured 1,604,407 bytes raw and 674,335 gzip, within the enforced budget but above the constitutional target.

The new Chromium test failed on the previous worker because it deleted another application's cache. With the new worker two synthetic identities shared only public shell assets. Separate browser fixtures checked forced reauthorization failure, restored and switched accounts, draft disposal, ten rapid logout attempts, retry and existing performance and payload scenarios. Server checks included ten simultaneous readers, denial during warm enrichment, retry after failure, expiry, logout during a delayed fill, explicit refresh order, rotation and a second login. Inspection covered purge and commit lock order, late fills, weak denial callbacks, supervisor freshness, owner disposal, legacy keys and unchanged wire contracts. Miss-only boxed providers keep nested server futures below Clippy's limit.

A stricter Wasm-target Clippy run outside the existing CI suite found 145 app diagnostics plus a target-specific checkpoint warning. They remain open for the final verification pass.

## Final verification · Browser lint and diagnostic coverage

### Evidence and gate

The host workspace lint skips the Wasm-gated shell. A strict Wasm run at the cache checkpoint found 145 diagnostics in the app, including tests. Running with dependencies also exposed an unnecessary explicit drop on Wasm at `crates/sp42-types/src/traits/atomic_file.rs:27`. Preserve file closure before rename on native systems by using lexical scope. In the app, split lengthy functions and reduce argument groups, simplify unnecessary clones and branches and document errors at public boundaries. Keep component attributes, wire booleans and event ownership stable. Locations are relative to `crates/sp42-app/src`. Repeated lines indicate separate diagnostics.

- `app.rs:165`
- `components/action_bar.rs:13`
- `components/context_header.rs:17,108`
- `components/diff_viewer.rs:74,77,86,153,279,307,411,491,642,684,699,1007,1020,1096,1096,1148`
- `components/filter_bar.rs:27,313`
- `components/inspector_feed.rs:85`
- `components/media_diff_gallery.rs:114`
- `components/patrol_scenario_panel.rs:185`
- `components/patrol_session_digest_panel.rs:71,144,260`
- `components/queue_column.rs:87,96,263,263`
- `components/rendered_highlight.rs:34,96,110,178,184,194`
- `components/rendered_hunk_preview.rs:17,229,249,267,278,327`
- `components/shell_state_panel.rs:12`
- `components/style.rs:9`
- `pages/article.rs:26`
- `pages/citation.rs:93,102,216,366,368,476,942,1235,1260`
- `pages/patrol.rs:30`
- `pages/patrol/action_controller.rs:43,106,241`
- `pages/patrol/keyboard_controller.rs:5,6,58`
- `pages/patrol/load_controller.rs:80,205`
- `pages/patrol/queue_controller.rs:158`
- `pages/patrol/revision_artifacts.rs:336,559,675,703,724,725,743,754,755,778,795`
- `pages/patrol/view_components.rs:303,355,496`
- `platform/article.rs:7`
- `platform/auth.rs:32,143,180,217,230,243,267,284,298,308,323`
- `platform/bootstrap.rs:242`
- `platform/citation.rs:21`
- `platform/coordination.rs:189,202,215,228,254,264,276,286`
- `platform/debug.rs:93,103,113,123,171,231,396`
- `platform/eventstream.rs:1,4,9,11,29,80,81,110,110,129,143`
- `platform/globals.rs:29,41,42,48,67`
- `platform/live.rs:19,41,60,80,90,100,110`
- `platform/mod.rs:21`
- `platform/pwa.rs:42,535,567,620,662,703,796,829,847,868`
- `platform/runtime.rs:349,392`

A separate privacy review found that `pages/patrol/eventstream_controller.rs:58–63` logs the performer and title of each queued edit, potentially including IP addresses. Remove per-edit identifying diagnostics. Extend the configuration gate to detect sensitive fields inside browser console calls. Add a strict Wasm Clippy CI job step as a compiler backstop alongside the fast static checks.

### Changes and browser verification

The new fast check caught one actual browser log in 0.25 s. The stricter compiler run failed on the checkpoint drop before reaching the app. Both now pass, including the browser library, its tests and dependency graph. The public root component carries `#[must_use]`. Leptos removes this attribute from its generated hidden function, confirmed with a minimal macro expansion. Three targeted lint expectations cover that generated function and independent public flags on `StreamEvent` and `PwaEnvironmentStatus`. They fail on obsolete expectations. There are no crate-wide exemptions.

Shared helpers keep filter continuation resets, action ownership, error propagation, ordered history aliases and server query strings. The stream log now reports only a score. A new filter regression test brings Wasm to 171 passed. All 14 worker tests passed. The recurring Chrome report test now also switches accounts while a draft is open, checks the old editor is detached, verifies five session diagnostics are absent and requires one POST from ten logout clicks. The full loopback suite passed against the release. The other static checks passed, with 1.20% duplicated production lines.

Trunk and Binaryen produced 1,600,118 raw and 672,611 gzip bytes. The release gate now permits at most 1,703,936 raw and 704,512 gzip across all Wasm chunks. This is a regression limit, still above the constitutional goal.

The native build, 1,428 host tests (one credentialed test ignored), strict workspace Clippy, documentation with warnings denied, secret and supply-chain scans passed. Diff review checked filter event timing, stale response handling, wire flags, closure ownership and checkpoint cleanup. A separate server review found additional permission invalidation paths under #15. Keep that item open through the follow-up.

## #15 · Independent review follow-up

### A · Outstanding cases identified at 8d99424

All locations below are in `crates/sp42-server/src/`. Local review used the completed cache baseline. These are control-flow findings, with no report of an actual disclosure.

| Location | Defect or risk | Design |
| --- | --- | --- |
| `main.rs:914–965`, `action_routes.rs:84–99`, `citation_routes.rs:457–466` | High. A waiter on a completed probe can receive a stale positive grant after logout, even when the initializer performed its own validity check. | Recheck expiry and grant validity for every recipient. Test a stalled waiter across retirement. |
| `revision_artifacts.rs:262,327–340,386–393`, `wiki_reads.rs:123–175` | High. A denial on another pair or during label enrichment bypasses the grant invalidator. Earlier data can remain reusable. | Observe HTTP status and top-level MediaWiki error codes on scoped reads. Preserve fallback for transient label failures and test eviction of previously warm entries. |
| `page_reads.rs:27`, `operator_live.rs:61`, `ingestion_supervisor.rs:221` | The latest revision, recent changes and local supervisor create clients without denial callbacks. | Attach the matching owner. The supervisor uses the local credential, never a browser user. A refusal by the separate optional Lift Wing scoring service does not indicate revoked MediaWiki grants. |
| `runtime_adapters.rs:33–54,99–134`, `wikimedia_capabilities.rs:121–138`, `main.rs:920–945` | High. A failed forced probe does not revoke earlier artifacts. A simultaneous token denial can be hidden behind another error. | Detect denials before converting transport errors to strings. Observe both concurrent reads without logging user data. |
| `state.rs:196–211,440–445`, `main.rs:889–893` | Medium. A session-wide permission epoch cancels unrelated wikis. Revocation starts after the purge. | Scope revocation to one wiki, coordinate request admission with purges, and leave the session-wide fence for logout. |
| `flights.rs:97–107` | Concurrent final cancellations can both observe multiple Arc owners and strand an unfinished key. | Track waiters explicitly under the registry lock. Test simultaneous cancellation and replacement. |

### B · Extended gate

The four additional cache checks found eight sites in 0.22 s on the reviewed server. Synthetic examples also failed as expected. Dynamic tests must cover revocation while a result is already available and concurrent cancellation.

### C · Changes

Every probe recipient rechecks its sign-in and wiki grant before accepting a result. The bounded registry permits 128 wiki grants and 64 KiB of estimated entry weight per owner for five minutes. Each grant has a unique process-local identifier. Renewal cannot join an old probe or revision fill. Revocation retires the grant before purging associated reports, revisions and hunks. Sign-out retires all of them. The local token keeps its own single-report health view and cannot supply a browser user's grant.

Read clients observe 401/403 before awaiting a body. On successful HTTP responses only a typed top-level permission error revokes access. This includes token responses even if the parallel userinfo request fails. It excludes incidental page text and transient label outages. A supervisor snapshot cannot be reused after its own credential loses the grant. Runtime inspection borrows only status fields. Waiter accounting happens under the same registry lock as removal.

### D · Verification and review

The delayed-waiter test reproduced a positive grant after logout on the earlier code. The regression and all 13 focused tests passed on the fixed server. Coverage includes cancellation, denied label lookup versus transient retry, fresh reads after revocation, overlapping token and userinfo errors, another wiki and another sign-in. A separate transport suite of 13 tests passed. The full workspace build, 1,439 host tests, both strict Clippy targets, rustdoc with warnings denied, formatting, secrets, links and static checks passed. The live inference smoke test requires external credentials and remains ignored. The eight findings cleared in 0.20 s. The unchanged browser tree passed 171 Wasm tests, 14 worker tests and the release Chromium fixtures.

Review checked registry and value lock ordering, eviction on expiry and rollback, grants held across awaits, callback lifetime, direct and live final response checks, sanitized errors and compatibility of HTTP payloads. In-flight work already accepted by an upstream system cannot be recalled. No claim is made about other replicas or provider-side consistency.

## Verification record

Checked items record completion of phases A–D. Consult the commit and workflow history for merge and remote check status. A green check is evidence for its tested scope. The repository has no A+ grading rubric. Open limits include the constitutional size target, unmaintained transitive crates recorded under #13 and the credentialed live smoke test. These results do not certify every possible input, race or deployment.

The first cache checkpoint's GitHub coverage run measured 94.52% of platform-independent lines, 82.09% of server lines and 89.41% of workspace lines. Those figures predate the final browser and server follow-ups.
