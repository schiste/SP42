#!/usr/bin/env bash
# Wasm size gate (CONSTITUTION Article 5.2: "Regression blocks").
#
# Enforces a no-regression CEILING on the OPTIMIZED browser bundle. The caller
# must have produced an optimized build first (./scripts/build-web-release.sh);
# the ci-profile wasm is unoptimized and must NOT be measured here.
#
# The Constitution's aspirational target is 800KB raw / 400KB gzip. The current
# Leptos baseline is far above that, so this gate freezes the present size (plus
# small headroom) and blocks growth. Ratchet the ceilings DOWN as the bundle
# shrinks; never up without a recorded decision.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

dist="${1:-target/dist/sp42-app}"
# Ceilings (bytes). The article-level citation-review surface (per-finding
# evidence quote, source excerpt, Citoid metadata, grouped/color-coded cards)
# lands the optimized bundle at ~3.0 MiB raw / ~744 KiB gzip. Two recorded
# decisions stack on top (Art. 5.2):
#   - The citation repair/insertion action-row surface (PRD-0014: per-finding
#     edit/fix/flag/re-verify controls and their inline panels) adds ~6 KiB
#     gzip (ceiling 848 KiB).
#   - The entity-diff surface (PR #119 + the slim-report follow-up) first
#     landed at ~860 KiB gzip; shipping the pre-rendered EntityDiffReport
#     instead of the full wikibase model on the wire recovered ~28 KiB gzip
#     (measured), for a 860 KiB ceiling on its own.
# With BOTH surfaces in one bundle CI measures 866.2 KiB gzip — the two
# increases are additive, so the merged ceiling is their sum plus small
# headroom: 872 KiB (recorded decision, Art. 5.2). Ratchet back DOWN as the
# bundle shrinks (e.g. moving inline styles to CSS), never up without a
# recorded decision.
# PR #147 (book-citation grounding): the Books report section and its types
# render in the browser Citations tab, growing the measured bundle to
# 3461702 raw / 908535 gzip in CI. Recorded decision (Art. 5.2): ceilings
# move to the next 64-KiB multiples above those measurements.
# Audit 13 enables Binaryen size optimization after binding generation.
# Trunk measures 1,789,016 raw / 676,042 gzip. Round up to the next
# 64 KiB boundary to allow for build differences across environments.
# Following the payload and startup work, the cache checkpoint measured
# 1,604,407 raw and 674,335 gzip. Keep headroom for runner differences.
readonly raw_ceiling=1703936   # 1664 KiB
readonly gzip_ceiling=704512   # 688 KiB

if [[ "$dist" == "--self-test" ]]; then
  fixture="$(mktemp -d)"
  trap 'rm -rf -- "$fixture"' EXIT

  expect_result() {
    local output actual=0
    output="$(SP42_WASM_MAX_RAW_BYTES="$1" SP42_WASM_MAX_GZIP_BYTES="$2" \
      "$repo_root/scripts/check-wasm-size.sh" "$fixture" 2>&1)" || actual=$?
    if [[ "$actual" != "$3" || "$output" != *"$4"* ]]; then
      printf 'Expected status %s and %s, got %s:\n%s\n' "$3" "$4" "$actual" "$output" >&2
      exit 1
    fi
  }

  expect_result 16 56 1 'no .wasm'
  # Minimal Wasm modules. Each is 8 raw bytes and 28 gzip bytes without
  # filename or timestamp. Both thresholds must apply across all chunks.
  printf '\0asm\1\0\0\0' > "$fixture/z.wasm"
  expect_result 8 28 0 'check passed'
  mkdir "$fixture/lazy chunks"
  cp "$fixture/z.wasm" "$fixture/lazy chunks/a.wasm"
  expect_result 16 56 0 'check passed'
  expect_result 15 56 1 'raw size regressed'
  expect_result 16 55 1 'gzip size regressed'
  cp "$fixture/z.wasm" "$fixture/a.wasm"
  expect_result 23 84 1 'raw size regressed'
  expect_result "$((raw_ceiling + 1))" 84 2 'Wasm budgets'
  expect_result 24 "$((gzip_ceiling + 1))" 2 'Wasm budgets'
  printf 'SP42 aggregate Wasm size self-test passed.\n'
  exit 0
fi

# Local checks may use tighter budgets, never raise the recorded CI limits.
max_raw="${SP42_WASM_MAX_RAW_BYTES:-$raw_ceiling}"
max_gz="${SP42_WASM_MAX_GZIP_BYTES:-$gzip_ceiling}"
if ! [[ "$max_raw" =~ ^[0-9]{1,7}$ && "$max_gz" =~ ^[0-9]{1,7}$ ]] ||
   (( 10#$max_raw > raw_ceiling || 10#$max_gz > gzip_ceiling )); then
  printf 'Wasm budgets must be whole bytes up to %s raw and %s gzip.\n' "$raw_ceiling" "$gzip_ceiling" >&2
  exit 2
fi

# Each file is served independently. Sum compressed sizes per file, with
# reproducible headers. pipefail also propagates traversal and gzip failures.
find -H "$dist" -type f -name '*.wasm' -print0 | {
  raw=0
  gz=0
  files=0
  while IFS= read -r -d '' wasm; do
    bytes="$(wc -c < "$wasm")"
    compressed="$(gzip -n -6 -c < "$wasm" | wc -c)"
    raw=$((raw + bytes))
    gz=$((gz + compressed))
    files=$((files + 1))
  done
  if (( files == 0 )); then
    printf 'SP42 wasm-size check: no .wasm under %s.\n  build first: ./scripts/build-web-release.sh\n' "$dist" >&2
    exit 1
  fi

  printf '\n== wasm bundle size ==\n  files: %s under %s\n  raw : %s bytes (ceiling %s)\n  gzip: %s bytes (ceiling %s)\n' \
    "$files" "$dist" "$raw" "$max_raw" "$gz" "$max_gz"

  status=0
  (( raw > 10#$max_raw )) && { printf 'FAIL: raw size regressed past ceiling.\n' >&2; status=1; }
  (( gz > 10#$max_gz )) && { printf 'FAIL: gzip size regressed past ceiling.\n' >&2; status=1; }
  if (( status != 0 )); then
    printf '\nSP42 wasm-size check FAILED (Article 5.2: regression blocks).\n' >&2
    exit 1
  fi
}
printf '\nSP42 wasm-size check passed.\n'
