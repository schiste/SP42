#!/usr/bin/env python3
"""Check synchronization at SP42's mutation and publication sites in rustfmt output."""
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
FUNCTION = re.compile(r"(?m)^(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+(\w+)\b")
# File suffix, operation, required preceding guard, diagnostic. Scope ordering
# checks to one function so an unrelated lock elsewhere cannot mask a regression.
ORDER = [
    ("action_routes.rs", "capability_report_for_session(", "reserve_mutation(", "unreserved action"),
    ("citation_routes.rs", "execute_bare_url_apply(", "reserve_mutation(", "unreserved repair"),
    ("review_routes.rs", "resolve_open_target(", "lock_open(", "unordered review open"),
    ("live_queue.rs", ".poll(", "lock_poll(", "unguarded shared cursor"),
    ("ingestion_supervisor.rs", ".poll(", "lock_poll(", "unguarded supervisor cursor"),
    ("local_env.rs", "read_credential_file(", "lock_credentials(", "unguarded credential merge"),
    ("desktop.rs", "create_main_window(app,", "wait_for_sidecar(", "unconfirmed sidecar"),
]
RULES = [
    ("traits.rs", r"fs::write\(&temp_path,", "nonexclusive checkpoint temporary"),
    ("local_env.rs", r"\bfile\.set_len\(0\)", "in-place credential truncation"),
    ("storage_routes.rs", r"baserevid:\s*resolved\.loaded\.revision_id,", "optional audit base revision"),
    ("storage_routes.rs", r"require_session_csrf\([^;]*;(?:(?!\n\})[\s\S]){0,1100}?authenticated_wiki_context\(",
     "second credential lookup for write"),
    ("load_controller.rs", r"\bselection_only_refetch:\s*ReadSignal", "shared mutable reload mode"),
    ("action_controller.rs", r"let\s+revs_to_remove\s*=\s*group_rev_ids\s*\.get_untracked", "reread group after write"),
    ("app.rs", r"match\s+fetch_auth_session\(\)\.await", "unguarded session publication"),
    ("auth.rs", r"(?m)^\s*remember_csrf_token\((?:session|status)\.", "unconditional token update"),
    ("citation.rs", r"!\s*matches!\(\s*fetch_dev_auth_session_status\(\)\.await", "bootstrap after failed probe"),
]
RULES = [(suffix, re.compile(p), reason) for suffix, p, reason in RULES]


def findings(path, source):
    def line(pos):
        return source.count("\n", 0, pos) + 1

    source = re.sub(r"(?m)^[ \t]*//[^\n]*", "", source)
    for suffix, pattern, message in RULES:
        if path.endswith(suffix):
            for m in pattern.finditer(source):
                yield line(m.start()), message

    ordered = [rule for rule in ORDER if path.endswith(rule[0])]
    if not ordered and not ("find(" in source and "update(" in source or "Effect::new" in source):
        return
    for fn in FUNCTION.finditer(source):
        end = source.find("\n}", fn.end())
        body = source[fn.end():end if end >= 0 else None]
        for _, call, guard, issue in ordered:
            pos = body.find(call)
            if pos >= 0 and guard not in body[:pos]:
                yield line(fn.end() + pos), issue
        if re.search(r"\.find\([^;]*\.await[^;]*;[^}]*\.update\(", body) and not re.search(
            r"\b(?:transaction|begin|lock|for_update)\(", body
        ):
            yield line(fn.start()), "async find then update without transaction"
        if "Effect::new" in body:
            for m in re.finditer(r"Effect::new\([^;]{0,500}?spawn_local\(async move \{([^}]{0,1200})", body):
                task = m[1]
                if re.search(r"\.await[^}]*?\.set\(", task) and not re.search(
                    r"\b(?:abortable|is_current|is_disposed|spawn_local_scoped|AbortController)\b", task
                ):
                    yield line(fn.end() + m.start()), "unscoped async Effect setter"


def self_test():
    assert list(findings("demo.rs", "fn save() { db.find(id).await?; db.update(row).await?; }"))
    assert not list(findings("demo.rs", "fn save() { db.begin(); db.find(id).await?; db.update(row); }"))
    assert list(findings("ui.rs", "fn ui() { Effect::new(|| spawn_local(async move { let v = fetch().await; value.set(v); })); }"))
    for path, call, guard, _ in ORDER:
        assert list(findings(path, f"fn f() {{ {call}); {guard}); }}"))
        assert not list(findings(path, f"fn f() {{ {guard}); {call}); }}"))
    assert list(findings("traits.rs", "fs::write(&temp_path, bytes)?;"))
    print("Concurrency self-test passed")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        sys.exit(0)
    count = 0
    for file in sorted((ROOT / "crates").glob("*/src/**/*.rs")) + sorted((ROOT / "crates").glob("*/src-tauri/src/**/*.rs")):
        path = file.relative_to(ROOT).as_posix()
        if "target" in file.parts or file.name.endswith("tests.rs"):
            continue
        for number, message in findings(path, file.read_text(encoding="utf-8")):
            print(f"{path}:{number}: {message}", file=sys.stderr)
            count += 1
    print(f"Concurrency: {count} violations")
    sys.exit(int(bool(count)))
