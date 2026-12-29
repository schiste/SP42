#!/usr/bin/env python3
"""Check parallel lifecycle flags and known unsafe transition shortcuts in Rust."""
from pathlib import Path
import re
import runpy
import sys

ROOT = Path(__file__).resolve().parents[1]
production = runpy.run_path(str(ROOT / "scripts/check-architecture.py"))["production"]
SCOPE = re.compile(r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:fn|struct)\s+\w+")
FLAGS = re.compile(
    r"\b((?:is_)?(?:loading|loaded|running|failed|pending|processed|submitting|"
    r"success|succeeded|completed|finished|busy|saving|saved|error))\s*"
    r"(?:\s*:\s*bool\b|,\s*set_\w+\)\s*=\s*signal\((?:true|false)\))"
)
SHORTCUTS = [
    ("sp42-app/src/pages/", r"let\s+\((?:\w+_)?(?:loading|busy|action_pending),\s*set_\w+\)\s*=\s*signal\((?:true|false)\)", "parallel operation flag"),
    ("rendered_hunk_preview.rs", r"loading:\s*ReadSignal<HashSet<usize>>", "independent preview flags"),
    ("sp42-coordination/src/runtime.rs", r"(?m)^\s*stream_closed:\s*bool", "duplicate close state"),
    ("stream_runtime.rs", r"match self\.next_actionable_event\(\)\.await\?", "per-event commit in batch drain"),
    ("auth_routes.rs", r"expires_at_ms:\s*Some\(current_ms \+ SESSION_IDLE_TIMEOUT_MS\)", "unbounded token deadline"),
]


def findings(path, code):
    code = production(code)
    scopes = [m.start() for m in SCOPE.finditer(code)] + [len(code)]
    for start, end in zip(scopes, scopes[1:]):
        if len(set(FLAGS.findall(code[start:end]))) >= 3:
            yield code.count("\n", 0, start) + 1, "three or more lifecycle booleans"
    if "sp42-server/src/" in path:
        for call in re.finditer(r"\bpatrol_original_edit_if_possible\s*\(", code):
            before = code[max(0, call.start() - 150):call.start()]
            if not re.search(r"(?:\bfn\s+|SaveOutcome::Saved\s*\{[^}]*\}\s*=>\s*\{?\s*)$", before):
                yield code.count("\n", 0, call.start()) + 1, "patrol without validated save outcome"
    for area, pattern, message in SHORTCUTS:
        if area in path:
            for match in re.finditer(pattern, code):
                yield code.count("\n", 0, match.start()) + 1, message


def main():
    if sys.argv[1:] == ["--self-test"]:
        assert list(findings("x.rs", "struct Job { is_pending: bool, is_processed: bool, is_failed: bool }"))
        assert not list(findings("x.rs", "struct Form { disabled: bool, read_only: bool, visible: bool }"))
        assert not list(findings("x.rs", "fn a(pending: bool, failed: bool) {}\nfn b(saved: bool) {}"))
        assert list(findings("sp42-app/src/pages/x.rs", "let (loading, set_loading) = signal(false);"))
        assert list(findings("stream_runtime.rs", "match self.next_actionable_event().await? {"))
        path = "sp42-server/src/example.rs"
        call = "patrol_original_edit_if_possible(client, wiki, revision).await"
        assert list(findings(path, call))
        assert not list(findings(path, "SaveOutcome::Saved { .. } => " + call))
        print("Lifecycle self-test passed")
        return 0
    count = 0
    for path in sorted((ROOT / "crates").glob("*/src/**/*.rs")):
        name = path.relative_to(ROOT).as_posix()
        if path.name == "tests.rs":
            continue
        for line, issue in findings(name, path.read_text(encoding="utf-8")):
            print(f"{name}:{line}: {issue}", file=sys.stderr)
            count += 1
    print(f"Lifecycle check: {count} violations")
    return int(bool(count))


if __name__ == "__main__":
    sys.exit(main())
