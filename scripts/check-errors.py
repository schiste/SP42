#!/usr/bin/env python3
"""Check discarded failures in rustfmt output and service workers, alongside Clippy."""
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
# Keep newlines so diagnostics still point to the source after masking comments.
COMMENTS = re.compile(r"(?m)^\s*//[^\n]*|/\*[\s\S]*?\*/")
RUST = {
    "discarded awaited failure": r"\.await\s*\.ok\(\)|let\s+_\s*=(?!\s*tokio::time::timeout\([^;]*\bnotified\(\)\s*\)\.await;)\s*[^;{}]*?\.await\s*;",
    "empty error arm": r"\bErr\(\s*_\w*\s*\)\s*=>\s*\{\s*\}",
    "unobserved task": r"(?m)^\s*(?:let\s+_\s*=\s*)?tokio::(?:task::)?spawn\(",
    "discarded IO or startup result": r"let\s+_\s*=\s*(?:(?:std::)?fs::(?:set_permissions|write|rename)|tracing_subscriber::|(?:std::)?io::stderr\(\)\.flush)",
    "discarded browser operation": r"let\s+_\s*=\s*[^;{}]{0,125}?(?:set_href|set_hash|add_event_listener_with_callback|append_child|replace_child|publish_window_status_lines|(?:mark|link)\.set_attribute)\(",
    "failure turned into default": r"(?:score_edit_with_context|build_session_action_execution_requests|parse_labels)\([^;{}]*?\)\s*\.(?:ok|unwrap_or_default|unwrap_or_else)\(",
    "ignored registry error": r"\bErr\(_\)\s*=>\s*Self::embedded_default\(",
    "ignored label lookup failure": r"\bErr\(_\)\s*=>\s*WikibaseLabels::default\(",
    "missing refusal feedback": r"\bresponse\.message\s*\.unwrap_or_default\(\)",
    "unconfirmed patrol": r"\+ patrolled rev",
    "raw bridge error": r'(?:bridge|verify-page|bare-url|review sessions)[^"\n]{0,40}request failed: \{error\}',
    "raw response in error": r"(?<!let response_preview = )\b(?:summarize_response_body|truncate_response_body)\(&(?:(?:response\.)?body)\)",
    "ignored namespace failure": r"if\s+let\s+Ok\([^;{}=]*\)\s*=\s*[\w:]*fetch_wiki_namespace_defaults\(",
    "rejected event reported as success": r"rejected by local coordination state[^}]{0,180}\}\s*Ok\(",
}
JS = {
    "silent catch": r"\bcatch\s*(?:\([^)]*\))?\s*\{\s*\}|\.catch\(\s*\([^)]*\)\s*=>\s*\{\s*\}\s*\)",
    "floating cache write": r"(?m)(?:^|[;{}])\s*(?:[\w.]+\.(?:put|addAll|delete)|fetch)\s*\(",
}
RULES = {kind: [(label, re.compile(p)) for label, p in rules.items()]
         for kind, rules in [(".rs", RUST), (".js", JS)]}


def violations(source, kind):
    code = COMMENTS.sub(lambda m: "\n" * m[0].count("\n"), source)
    if kind == ".rs":
        code = re.sub(r"(?ms)^#\[cfg\(test\)\]\s*mod \w+\s*\{.*?^\}",
                      lambda m: "\n" * m[0].count("\n"), code)
    for label, pattern in RULES[kind]:
        for match in pattern.finditer(code):
            offset = match.start() + len(match[0]) - len(match[0].lstrip())
            yield code.count("\n", 0, offset) + 1, label


def self_test():
    bad = ["let _ = save().await;", "let _ = tokio::time::timeout(d, save()).await;", "fetch().await\n.ok()?", "Err(_) => {}",
           "tokio::spawn(job());", "let _ = fs::set_permissions(path, mode);",
           "let _ = root.append_child(node);", "score_edit_with_context(a,b,c).ok()",
           "response.message.unwrap_or_default()", "summarize_response_body(&response.body)"]
    bad.append('format!("bridge request failed: {error}")')
    for sample in bad:
        assert list(violations(sample, ".rs")), sample
    assert not list(violations("let _ = tokio::time::timeout(d, notified()).await;", ".rs"))
    assert not list(violations("let result = save().await?;\n// let _ = job().await;", ".rs"))
    for sample in ["catch (_) {\n // ignored\n}", ".catch(() => {})", "cache.put(req, value);",
                   "if (ok) { fetch(path); }"]:
        assert list(violations(sample, ".js")), sample
    assert not list(violations("try { await cache.put(k, v); } catch (e) { throw e; }", ".js"))
    print("Failure handling self-test passed")


def main():
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        return 0
    count = 0
    crates = ROOT / "crates"
    for glob in ("*/src/**/*.rs", "*/static/**/*.js"):
        for path in sorted(crates.glob(glob)):
            if path.name.endswith("tests.rs") or "tests" in path.parts:
                continue
            for line, label in violations(path.read_text(encoding="utf-8"), path.suffix):
                print(f"{path.relative_to(ROOT)}:{line}: {label}", file=sys.stderr)
                count += 1
    print(f"Failure handling: {count} violations")
    return int(bool(count))


if __name__ == "__main__":
    sys.exit(main())
