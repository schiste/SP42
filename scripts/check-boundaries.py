#!/usr/bin/env python3
"""Flag unchecked scalar and JSON conversions at SP42 ingress."""
import argparse
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
RULES = [
    (r"\bas\s+(?:i8|i16|i32|u16|u32)\b", "use checked integer conversion"),
    (r"\bdelimiter\s+as\s+u8\b", "use a byte delimiter"),
    (r"\.parse\s*::\s*<f32>\s*\(", "validate before narrowing to f32"),
    (r'\.pointer\(\s*"/query/pages/0/', "decode the MediaWiki page array"),
    (r"encode_message\([^;]+?\)\.unwrap_or\(payload\)", "reject failed actor rewrites"),
    (r"\bJSON\s*\.\s*parse\s*\(", "use a typed boundary decoder"),
]
TYPED = {"app.rs", "eventstream.rs", "live.rs"}
RAW = r"(?::\s*serde_json::Value\s*=\s*serde_json::from_|serde_json::from_\w+::<serde_json::Value>)"
CHECKS = [(re.compile(rule), message) for rule, message in RULES]


def violations(path, code):
    if path.name == "tests.rs" or "tests" in path.parts:
        return
    code = re.split(r"(?m)^#\[cfg\(test\)\]\s*mod tests\s*\{", code, 1)[0]
    code = re.sub(r"(?m)^[ \t]*//[^\n]*", "", code)
    rules = CHECKS.copy()
    if "sp42-app" in path.parts and path.name in TYPED:
        rules.append((re.compile(RAW), "deserialize a typed browser response"))
    for pattern, message in rules:
        for match in pattern.finditer(code):
            yield code.count("\n", 0, match.start()) + 1, message


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    if parser.parse_args().self_test:
        sample = Path("crates/sp42-app/src/platform/eventstream.rs")
        for text in ['x as i32', 'raw.parse::<f32>()', 'v.pointer("/query/pages/0/id")',
                     'JSON.parse(body)', 'let msg: serde_json::Value = serde_json::from_str(s)?;',
                     'encode_message(&updated).unwrap_or(payload)']:
            assert list(violations(sample, text)), text
        assert not list(violations(sample, "i32::try_from(x)?;\n// x as i32"))
        print("Boundary self-test passed")
        return 0
    paths = subprocess.check_output(
        ["git", "ls-files", "-z", "--", "crates/*.rs", "crates/*.js", "index.html"], cwd=ROOT
    )
    errors = 0
    for item in paths.decode().split("\0"):
        if not item or not (ROOT / item).is_file():
            continue
        for line, message in violations(Path(item), (ROOT / item).read_text(encoding="utf-8")):
            print(f"{item}:{line}: {message}", file=sys.stderr)
            errors += 1
    print(f"Boundary check: {errors} violations")
    return int(bool(errors))


if __name__ == "__main__":
    sys.exit(main())
