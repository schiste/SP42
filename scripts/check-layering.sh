#!/usr/bin/env bash
# Layer check (ADR-0013). Reads `cargo metadata` and fails on any workspace edge
# that violates the platform/domain/shell dependency direction:
#
#     platform ◄─ domains ◄─ shells
#
#   - platform crates must NOT depend on a domain or shell crate
#   - domain crates must NOT depend on a shell crate (domain→domain is allowed)
#   - shells may depend on anything
#
# Each crate is mapped to a layer by name below. Once crates are relocated into
# crates/{platform,domains,shells}/ (migration phase 5) this can switch to a
# folder-based tag; until then the explicit map is the single source of truth and
# encodes the TARGET taxonomy so new violations are caught during migration.
#
# `sp42-core` is the documented hybrid exemption: it is being split into
# sp42-platform + sp42-patrol + sp42-citation (ADR-0013). Until that lands it is
# exempt both as a dependency source and target. Remove the exemption when it is
# retired (migration phase 5/6).
#
# Default is ENFORCE (exit non-zero on violation). Set SP42_LAYER_ENFORCE=0 for a
# non-failing (warn) run.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

command -v cargo >/dev/null 2>&1 || {
  printf 'SP42 layer check: `cargo` not found on PATH.\n' >&2
  exit 1
}

SP42_LAYER_ENFORCE="${SP42_LAYER_ENFORCE:-1}" python3 - <<'PY'
import json, os, subprocess, sys

enforce = os.environ.get("SP42_LAYER_ENFORCE", "1") == "1"

meta = json.loads(
    subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--no-deps"])
)
members = {p["name"]: p for p in meta["packages"]}

# Target taxonomy (ADR-0013). Update this map as crates are extracted/relocated.
LAYER = {
    # platform
    "sp42-types": "platform",
    "sp42-platform": "platform",
    "sp42-coordination": "platform",
    "sp42-wiki": "platform",
    "sp42-inference": "platform",
    "sp42-live": "platform",
    "sp42-parsoid": "platform",
    "sp42-reporting": "platform",
    "sp42-fetch": "platform",
    # sp42-ui is platform, not a shell: it is a reusable, presentation-only
    # component library (leptos + medium-independent semantic types), consumed
    # by the app/desktop shells — a second-consumer-by-design mechanism, the
    # platform test. Classifying it platform also mechanically enforces ADR-0005's
    # core rule that sp42-ui takes NO domain dependency (a domain-typed widget
    # like ActionBar lives in the shell, not here). See ADR-0005, issue #128.
    "sp42-ui": "platform",
    # shells
    "sp42-cli": "shell",
    "sp42-app": "shell",
    "sp42-desktop": "shell",
    "sp42-server": "shell",
    "sp42-devtools": "shell",
    "sp42-mcp": "shell",
    # tooling (exempt)
    "xtask": "tooling",
    # domains
    "sp42-assessment": "domain",
    "sp42-citation": "domain",
    "sp42-patrol": "domain",
    # hybrid — all code extracted; sp42-core is now a pure re-export facade,
    # retired in the relocation slice. Kept exempt until then.
    "sp42-core": "hybrid",
}

# Lower rank = lower layer. A crate may depend only on layers at or below its own
# rank; depending on a HIGHER layer is the violation.
RANK = {"platform": 0, "domain": 1, "shell": 2}
EXEMPT_AS_SOURCE = {"tooling", "hybrid"}
EXEMPT_AS_TARGET = {"tooling", "hybrid"}

# sp42-core is a re-export facade (ADR-0013): it re-exports the *domain* crates
# so that `sp42_core::*` keeps resolving while dependents are retargeted. That
# makes a rank comparison meaningless in both directions — it necessarily sits
# above the domains it re-exports, which no rank can express.
#
# So instead of exempting it from checking, the one invariant that actually
# matters is enforced: a facade must not reach into a shell. Nothing about a
# re-export barrel needs application code, and a facade that pulls in a shell
# would invert the dependency direction in a way no consumer could see.
# Previously it was in EXEMPT_AS_SOURCE, which meant *nothing* about its outgoing
# dependencies was checked.
HYBRID = "hybrid"
FORBIDDEN_FOR_HYBRID = {"shell"}

violations, notes = [], []
for name in sorted(members):
    src = LAYER.get(name)
    if src is None:
        notes.append(f"untagged crate (add to LAYER map): {name}")
        continue
    for dep in members[name]["dependencies"]:
        dname = dep["name"]
        if dep["kind"] is None:
            if name == "sp42-ui" and dname in members:
                violations.append(f"{name} -> {dname} [shared UI must be independent]")
            if (src == "domain" or name == "sp42-ui") and dname in {
                "reqwest", "hyper", "axum", "sqlx", "diesel", "rusqlite", "sea-orm", "gloo-net"
            }:
                violations.append(f"{name} -> {dname} [use a platform port]")
        if dname not in members:
            continue  # external crate
        dst = LAYER.get(dname)
        if dst is None:
            continue
        if src in EXEMPT_AS_SOURCE:
            # Rank comparison does not apply. `xtask` is build tooling and may
            # reference anything; a re-export facade may not reach a shell.
            if src == HYBRID and dst in FORBIDDEN_FOR_HYBRID:
                violations.append(
                    f"{name} ({src}) -> {dname} ({dst})"
                    f"  [forbidden: a re-export facade must not depend on a {dst}]"
                )
            continue
        if dst in EXEMPT_AS_TARGET:
            continue
        if RANK[dst] > RANK[src]:
            violations.append(
                f"{name} ({src}) -> {dname} ({dst})"
                f"  [forbidden: {src} must not depend on {dst}]"
            )

print("== SP42 layer check (ADR-0013) ==")
print("  layers: platform <- domains <- shells")
print("  exemptions: sp42-core (hybrid re-export facade), xtask (tooling)")
print("  hybrid rule: a facade may not depend on a shell")
for n in notes:
    print("  note:", n)

if notes and enforce:
    print("\n  every workspace crate must be tagged in the LAYER map.", file=sys.stderr)
    sys.exit(1)

if violations:
    print(f"\n  {len(violations)} layering violation(s):")
    for v in violations:
        print("   x", v)
    if enforce:
        print("\nSP42 layer check failed.", file=sys.stderr)
        sys.exit(1)
    print("\n  (warn mode: not failing — set SP42_LAYER_ENFORCE=1 to enforce)")
else:
    print("\n  no layering violations.")
print("\nSP42 layer check passed.")
PY
