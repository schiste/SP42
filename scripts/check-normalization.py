#!/usr/bin/env python3
"""Prevent false defaults in SP42's normalized data paths."""
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
RULES = [
    (r".+\.rs", r"payload\.(?:title|selected_text|target_user)\s*(?:\.clone\(\))?\s*\.unwrap_or_default\(\)", "required action value"),
    (r"review_routes\.rs", r"store\s*\.get\(&key\)\s*\.map\(\|entry\|[^;]+?\.unwrap_or_default\(\)", "session history"),
    (r"main\.rs", r'json_u64\(item, &\["event", "rev_id"\]\)\s*\.unwrap_or_default\(\)', "selected revision"),
    (r"live_queue\.rs", r"build_ranked_queue_with_policy\([^;]+?\)\s*\.unwrap_or_default\(\)", "queue scoring result"),
    (r"local_env\.rs", r"read_to_string\([^;]+?\)\s*\.unwrap_or_default\(\)", "credential file"),
    (r"diff_viewer\.rs", r"HtmlTextAreaElement[^;]+?\.unwrap_or_default\(\)", "missing textarea"),
    (r"queue_controller\.rs", r"\.max\(\)\s*\.unwrap_or\(0\)", "group maximum"),
    (r"recent_changes\.rs|stream_ingestor\.rs|.*timestamp.*\.rs", r"(?:to_digit\(10\)|try_from\((?:month|day|scale)\))\.unwrap_or\(0\)", "timestamp component"),
    (r"wikitext_editor\.rs|enrich\.rs", r"u32::try_from\(i\)\.unwrap_or\(0\)", "bounded index"),
    (r"voting\.rs", r"counts\.iter\(\)\.copied\(\)\.max\(\)\.unwrap_or\(0\)", "tally maximum"),
    (r"scoring_engine\.rs", r"if denominator <= 0\s*\{\s*return 0;", "scale denominator"),
    (r"media_diff\.rs", r'\.find\(\|line\| !line\.trim\(\)\.is_empty\(\)\)\s*\.unwrap_or\(""\)', "nonempty line"),
]


def findings(path, code):
    for module, pattern, subject in RULES:
        if re.fullmatch(module, path.name):
            for match in re.finditer(pattern, code):
                yield code.count("\n", 0, match.start()) + 1, subject


def main():
    if sys.argv[1:] == ["--self-test"]:
        example = Path("action_routes.rs")
        assert list(findings(example, "payload.title.clone().unwrap_or_default()"))
        assert not list(findings(example, "payload.summary.clone().unwrap_or_default()"))
        assert list(findings(Path("live_queue.rs"), "build_ranked_queue_with_policy(a, b, c)\n.unwrap_or_default()"))
        print("Normalization self-test passed")
        return 0
    files = subprocess.check_output(["git", "ls-files", "-z", "--", "crates/*.rs"], cwd=ROOT)
    errors = 0
    for name in files.decode().split("\0"):
        path = ROOT / name
        if path.is_file():
            for line, subject in findings(path, path.read_text(encoding="utf-8")):
                errors += 1
                print(f"{name}:{line}: unsafe default for {subject}", file=sys.stderr)
    print(f"Normalization check: {errors} violations")
    return int(bool(errors))


if __name__ == "__main__":
    sys.exit(main())
