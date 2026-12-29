# Contributing to SP42

SP42 is still early-stage software. Contributions are welcome, but changes
should stay aligned with the current architecture, security model, and project
constraints.

## Before You Start

- Read [README.md](README.md)
- Read [docs/STATUS.md](docs/STATUS.md)
- Read [CONSTITUTION.md](CONSTITUTION.md)
- Read [GOVERNANCE.md](GOVERNANCE.md)
- Read [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)
- Review relevant ADRs — see the [docs map](docs/README.md) for their platform vs. domain locations

## Development Expectations

- Keep secrets and personal Wikimedia credentials out of the repository
- Prefer small, focused pull requests
- Do not introduce new warnings
- Respect the layered architecture: **platform** owns reusable
  mechanisms/primitives/frameworks/contracts; **domains** consume them; **shells**
  compose. Reusable-by-design code goes to the platform, not domain→domain — see
  [ADR-0013](docs/platform/adr/0013-layered-platform-domain-architecture.md). The
  layer check (`./scripts/check-layering.sh`) enforces the dependency direction.
- Avoid architecture drift unless the change is explicitly justified
- Open an ADR for changes that affect crate boundaries, auth/session behavior,
  runtime deployment behavior, scoring policy, desktop packaging, or public
  contracts
- Open a PRD for changes that alter operator- or editor-facing behavior
- For crate extraction and ownership boundaries, follow
  [ADR-0004](docs/platform/adr/0004-crate-boundary-collaboration-model.md) and
  [ADR-0013](docs/platform/adr/0013-layered-platform-domain-architecture.md); to
  stand up a new domain, follow
  [docs/process/adding-a-domain.md](docs/process/adding-a-domain.md)

## Local Checks

Run the fast source checks from the repository root with Python 3.11 or newer.
Stage new Rust source files so the tracked-file scans can see them.

When changing permission or revision caching, run the server suite with
local loopback sockets available (`cargo test --profile ci --locked -p sp42-server`).
Cover an already warm entry, a delayed waiter and another wiki or session.
Use the local Wikimedia fixtures for permission denials and transport errors.

```sh
for check in rust-modules unused-bindings unused-css dependency-usage config boundaries normalization architecture lifecycle errors concurrency policies resources fetching payloads hotpaths caches; do
  python3 "scripts/check-$check.py" --self-test || exit 1
  python3 "scripts/check-$check.py" || exit 1
done
npm ci --prefix scripts/cpd --ignore-scripts
python3 scripts/check-policies.py --clones
./scripts/check-wasm-size.sh --self-test
```

The size self-test uses synthetic chunks. Measure the release bundle with
`./scripts/build-web-release.sh && ./scripts/check-wasm-size.sh`. The gate adds
the raw and independently compressed sizes of all Wasm files under the output directory.
After building, run `python3 scripts/check-dependency-usage.py --browser-tree`
to check the cached browser graph for native dependencies.

Install Gitleaks 8.28.0 and run `scripts/check-secrets.sh --self-test` and
`scripts/check-secrets.sh` to scan tracked files. Check the browser output with
`python3 scripts/check-config.py --dist target/dist/sp42-app`. Pass only public
configuration to the browser. The release job supplies fake private settings
to detect accidental embedding of values even when the key is stripped.

Set both `SP42_INFERENCE_URL` and `SP42_INFERENCE_MODELS` to enable citation
verification on the server. With neither set, these routes remain available
and return 503 after the normal authorization and wiki checks. A partial
configuration fails at startup. The inference URL is a plain HTTP(S) base
without embedded credentials, query string or fragment. Supply credentials
separately. Restart the process after changing configuration.

Install the project Git hooks once per clone:

```sh
./scripts/install-git-hooks.sh
```

The repo uses a Husky-compatible local hook layout in `.husky/`. The installer
sets `core.hooksPath=.husky`, so the hooks run automatically:

- `pre-commit`: staged/working-tree whitespace checks, `cargo fmt --all -- --check`,
  the forbidden-pattern guard on added lines (§5.3), pedantic `clippy` on the
  changed crates, docs consistency, the markdown link check, release-tree audit,
  the browser shell's wasm unit tests when `crates/sp42-app/` changed
  (§ below), and `./scripts/check-focused.sh`.
- `commit-msg`: enforces Conventional Commits (§8.1).
- `pre-push`: release-tree audit, the markdown link check, the layer check
  (ADR-0013 dependency direction), `./scripts/ci-all.sh`, the supply-chain gate
  (`cargo deny` + `cargo audit`), the coverage gate (`sp42-core` ≥90% lines and a
  workspace floor, excl. `xtask`), and the forbidden-pattern guard over the pushed
  range.

These gates need a few extra tools installed once (all Rust):

```sh
cargo install --locked cargo-deny cargo-audit cargo-llvm-cov wasm-pack
```

The browser shell's unit tests are `wasm`-only: `sp42-app`'s modules are
`#[cfg(target_arch = "wasm32")]`, so the host test run cannot compile them. They
execute separately:

```sh
cargo ci-wasm-clippy
./scripts/check-wasm-tests.sh
```

The Clippy alias covers the Wasm application and its tests with warnings denied.
The test script runs them through `wasm-bindgen-test` under the Node runner. It uses
`--release` deliberately — the debug wasm is ~180 MB and the runner exhausts the
disk parsing it. If you touch anything under `crates/sp42-app/`, run it before
opening a pull request; `pre-commit` does this for you when `wasm-pack` is
installed. See [ADR-0034](docs/platform/adr/0034-execute-browser-shell-tests.md).

The markdown link check is a deterministic, internal-links-only scan (Python 3,
no extra install; external URL liveness is intentionally out of scope). CI also
runs the optimized wasm bundle + size ceiling on every PR (its inputs can't be
path-enumerated), a path-filtered desktop (Tauri) build-check, and a weekly
`cargo-mutants` mutation-testing report.

The same gates run in CI on every non-draft pull request (see
`.github/workflows/ci.yml`), which additionally executes the browser shell's wasm
unit tests and enforces the wasm bundle-size ceiling against the optimized build.
The wasm-size gate is CI/release-only — it is not in `pre-push`, which would
otherwise force an optimized rebuild on every push.

Run `./scripts/check-supply-chain.sh` to check the workspace and the separate
Tauri lockfile. Both must pass the vulnerability and yanked-package checks.
The root workspace also runs the license, source and dependency policy in
`deny.toml`. Its two remaining advisory exceptions cover Leptos build-time
macros (`paste` and `proc-macro-error2`). See
[issue #63](https://github.com/schiste/SP42/issues/63) for the review criteria.

Documentation-only changes (every modified file is `.md`, `.log`, or `.txt`)
skip the compile-heavy steps: `pre-commit` still runs the whitespace and docs
consistency checks and `pre-push` runs the docs consistency check, but the
focused build, release-tree audit, and `ci-all` are skipped. Any non-docs file
in the change runs the full checks.

For an emergency one-off bypass, set `SP42_SKIP_GIT_HOOKS=1`.

Run the focused local check before opening a pull request:

```sh
cargo fmt --all
./scripts/check-focused.sh
```

If your change touches the browser app or runtime config, also run:

```sh
rustup target add wasm32-unknown-unknown
./scripts/check-wasm-tests.sh   # executes the browser shell's unit tests
./scripts/build-frontend.sh
```

If your change touches the server or local dev flow, run:

```sh
./scripts/dev-local.sh --smoke
```

If your change touches deployment packaging, run the relevant package build:

```sh
./scripts/build-web-release.sh
./scripts/package-vps.sh
```

If your change touches desktop packaging, run the fastest native check for your
platform:

```sh
./scripts/build-desktop.sh --platform macos --debug
```

Maintainers may run the full CI-shaped check before merge:

```sh
./scripts/ci-all.sh
```

### Build artifacts self-heal

A Rust workspace with several profiles (and a per-worktree `build-dir`) grows a
large `target/` fast, and Cargo's cache GC only prunes the global `~/.cargo`
cache — never your project `target/`. So the heavy local builds self-heal: both
`./scripts/ci-all.sh` and the `pre-push` hook end by running
`./scripts/clean-house.sh --auto`, which bounds `target/` (drops the disposable
`doc`/`llvm-cov` trees, prunes stale per-worktree build dirs, and sheds the
duplicate `debug` profile once over budget) while keeping the active profile's
cache warm. Run it by hand any time, too.

Tuning (env):

- `SP42_KEEP_ARTIFACTS=1` — skip the self-heal entirely (keep everything).
- `SP42_TARGET_CAP_GB=N` — target-size budget (default 8).
- `SP42_BUILD_STALE_DAYS=N` — age before a per-worktree build tree is pruned (default 3).

Prefer the `cargo ci-*` aliases over plain `cargo build`/`test` — a stray `dev`
(debug) build creates a whole second copy of `target/`. Optionally install
[`cargo-sweep`](https://github.com/holmgr/cargo-sweep) (`cargo install
cargo-sweep`); the self-heal uses it as a size-capped last resort when present.
`./scripts/clean-house.sh --purge-target` wipes `target/` entirely (cold rebuild
next).

## Credentials and Local Auth

If you use the local Wikimedia development bridge:

- keep credentials in `.env.wikimedia.local`
- never commit that file
- never paste raw access tokens into code, docs, issues, or PRs
- redact cookies, CSRF tokens, and authorization headers from logs

### Wikimedia OAuth login (ADR-0014)

SP42 requires logging in with a Wikimedia account. To run the real login locally:

1. Register an OAuth 2.0 consumer at
   [`Special:OAuthConsumerRegistration`](https://meta.wikimedia.org/wiki/Special:OAuthConsumerRegistration/propose/oauth2)
   — owner-only is enough for your own account; a non-owner-only (general)
   consumer is needed for other people to log in (and requires Wikimedia
   approval). Set the callback to `{public_base_url}/auth/callback` (locally,
   `http://localhost:4173/auth/callback`) and request `basic` plus the action
   grants you need (patrol/rollback/edit).
2. Put the credentials in `.env.wikimedia.local`:
   ```
   WIKIMEDIA_CLIENT_APPLICATION_KEY=<consumer key>
   WIKIMEDIA_CLIENT_APPLICATION_SECRET=<consumer secret>
   ```
3. Run `./scripts/dev-local.sh` and click "Log in with your Wikimedia account".
   In `local` deployment mode a `WIKIMEDIA_ACCESS_TOKEN` still enables the
   secondary dev-token bootstrap button.

### Working with any Wikimedia project

SP42 resolves **any** Wikimedia project from an embedded authoritative SiteMatrix
snapshot (`crates/sp42-wiki/data/wikimedia-sites.json`) — use the wiki picker in
the header (e.g. `dewiki`, `commonswiki`, `eswiktionary`) or a `?wiki=<dbname>`
URL. Hand-tuned `configs/*.yaml` wikis still win; everything else uses the
universal default scoring policy. Refresh the embedded list when Wikimedia adds
or renames projects:

```sh
./scripts/sync-wikis.sh
```

## Pull Requests

A good PR should include:

- a clear problem statement
- the smallest reasonable implementation
- validation notes listing the checks run, or a clear reason a check was not run
- any documentation updates required by the change
- an ADR link when the change affects architecture or protected behavior

External contributors should not need repository secrets, release credentials,
Wikimedia Cloud VPS access, or code-signing credentials for normal development.
Those remain maintainer-only.

## Issue Selection

Good first issues should be self-contained and should not require production
credentials, Wikimedia Cloud VPS access, signing certificates, or architectural
authority. Ask in the issue before starting larger work.
