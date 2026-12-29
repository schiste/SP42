#!/usr/bin/env bash
# Only scan the tracked snapshot. This excludes build caches, user-specific
# dotenv files and unrelated untracked work. Never print candidate secrets.
set -euo pipefail
cd "$(dirname "$0")/.."
snapshot=$(mktemp -d)
trap 'rm -rf -- "$snapshot"' EXIT

if [[ ${1:-} == --self-test ]]; then
  # Synthetic GitHub-format token constructed at runtime. Check the finding
  # exit code separately so a scanner failure cannot satisfy the fixture.
  printf 'token = "ghp_%s%s"\n' K8wa6mNhP0djMbG5Zg 1yJZ7oXn6Iw4vs5Qh2 > "$snapshot/fixture.txt"
  status=0
  gitleaks dir --redact=100 --no-banner --exit-code 23 "$snapshot" || status=$?
  [[ $status == 23 ]] || { echo "Gitleaks missed synthetic token or failed ($status)" >&2; exit 1; }
  exit 0
fi

git ls-files -z | tar --null -T - -cf - | tar -xf - -C "$snapshot"
gitleaks dir --redact=100 --no-banner "$snapshot"
