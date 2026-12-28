#!/usr/bin/env python3
"""Catch no-op Rust bindings and stale lint waivers in rustfmt-formatted code.

Calls, field access, by-value tuples (which can move values), trait imports
and anonymous const signature checks are intentionally outside these rules.
"""
import argparse
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
# Preserve line numbers and ignore examples in comments and strings.
LITERAL = re.compile(
    r'//[^\n]*|/\*.*?\*/|\br(\#*)".*?"\1|"(?:[^"\\]|\\.)*"|\'[^\n]\'', re.S
)
DISCARD = re.compile(
    r"\blet\s+_\s*=\s*(?:"
    r"(?P<local>[a-z]\w*)|(?:\w+::)+[a-z]\w*|"
    r"\(\s*&\w+(?:\s*,\s*&\w+)+\s*,?\s*\))\s*;"
)
# Named, discarded type probes can make unused APIs appear live.
# Keep typed contract checks as anonymous consts in tests.
PROBE = re.compile(
    r"\blet\s+_\w+\s*(?:"
    r":\s*fn\([^;]*?\)\s*(?:->[^;=]*)?=\s*(?:\w+::)+\w+|"
    r"=\s*(?P<unit>[A-Z]\w*))\s*;"
)
WAIVER = re.compile(r"#\[allow\((dead_code|unused_imports|clippy::too_many_lines)\)\]")


def violations(source):
    if "let _" not in source and "#[allow(" not in source:
        return
    code = LITERAL.sub(lambda m: " " + "\n" * m[0].count("\n"), source)
    for match in DISCARD.finditer(code):
        # Only check bare names bound locally. Trait implementations can
        # deliberately ignore parameters fixed by the trait signature.
        name = match["local"]
        if name:
            start = max(0, code.rfind("fn ", 0, match.start()))
            local = code[start : match.start()]
            if not re.search(rf"\b(?:let|for)\s+(?:mut\s+|\(\s*)?{name}\b", local):
                continue
        yield code.count("\n", 0, match.start()) + 1, "discarded binding or function item"

    for match in PROBE.finditer(code):
        unit = match["unit"]
        if unit and (
            not re.search(rf"\bstruct\s+{unit}\s*;", code)
            or re.search(rf"\bDrop\s+for\s+{unit}\b", code)
        ):
            continue
        yield code.count("\n", 0, match.start()) + 1, "unused type probe"

    if "#[allow(" not in code:
        return
    lines = code.splitlines()
    for i, line in enumerate(lines):
        waiver = WAIVER.search(line)
        if not waiver:
            continue
        if waiver[1] == "clippy::too_many_lines":
            # A complete, very short function cannot hit Clippy's 100-line limit.
            # Match the outer closing brace by indentation, ignoring nested blocks.
            indent = line[:waiver.start()]
            if not any(s.rstrip() == indent + "}" for s in lines[i + 1 : i + 41]):
                continue
            yield i + 1, "length waiver on short function"
        else:
            yield i + 1, f"remove {waiver[1]} waiver or use #[expect] for a required exemption"


def self_test():
    sample = r'''
fn render() {
    let count = read();
    let _ = count;
    let _ = ui::render;
    let _ = (&left, &right);
}
#[allow(clippy::too_many_lines)]
fn convert() {
}
#[allow(dead_code)]
struct Action;
#[allow(unused_imports)]
use wasm_bindgen::JsCast;
struct Driver;
fn probe() {
    let _dummy = Driver;
    let _open: fn(&Url) -> Result<Client, Error> = Client::connect;
}
'''
    valid = r'''
// let _ = foo::bar;
const EXAMPLE: &str = r#"let _ = (&x, &y);"#;
use base64::Engine as _;
fn before() { let input = read(); consume(input); }
fn keep(input: u8) {
    let _ = input;
    let _ = socket.close();
    let _ = sender.send(result);
}
#[cfg(test)]
fn check() {
    const _: fn() = crate::run;
}
'''
    failures = sorted(violations(sample))
    if [n for n, _ in failures] != [4, 5, 6, 8, 11, 13, 17, 18] or list(violations(valid)):
        raise SystemExit(f"Unexpected diagnostics: {failures}, {list(violations(valid))}")
    print("Unused binding self-test passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    if parser.parse_args().self_test:
        self_test()
        return 0
    tracked = subprocess.check_output(
        ["git", "ls-files", "-z", "--", "crates/*.rs", "xtask/*.rs"], cwd=ROOT
    )
    count = 0
    for name in tracked.decode().split("\0"):
        path = ROOT / name
        if not path.is_file():
            continue
        for line, reason in sorted(violations(path.read_text(encoding="utf-8"))):
            print(f"{name}:{line}: {reason}", file=sys.stderr)
            count += 1
    print(f"Unused binding and waiver findings: {count}")
    return int(bool(count))


if __name__ == "__main__":
    sys.exit(main())
