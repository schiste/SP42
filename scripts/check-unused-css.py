#!/usr/bin/env python3
"""Flag private SP42 CSS classes without a literal in the web shell.

This is a source check. Keep complete tokens in class builders (including
variants). A matching literal does not prove a component renders at runtime.
"""

import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
STYLE = Path("crates/sp42-ui/static/style.css")
CLASS = re.compile(r"\.(sp42-[\w-]+)")
CSS_NON_SELECTOR = re.compile(r"""/\*.*?\*/|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'""", re.S)
HTML_CLASS = re.compile(r"""\sclass\s*=\s*(["'])(.*?)\1""", re.S)
# Rust/JS comments and literals are matched together so // in URLs is harmless.
RUST = re.compile(r'//[^\n]*|/\*.*?\*/|"((?:\\.|[^"\\])*)"', re.S)
JS = re.compile(RUST.pattern + r"""|'((?:\\.|[^'\\])*)'|`((?:\\.|[^`\\])*)`""", re.S)
TEST_MODULE = re.compile(r"^#\[cfg\(test\)\]\s*mod \w+\s*\{.*?^\}", re.M | re.S)


def literals(path, source):
    if path.suffix == ".html":
        source = re.sub(r"<!--.*?-->", "", source, flags=re.S)
        for match in HTML_CLASS.finditer(source):
            yield from match[2].split()
    else:
        if path.suffix == ".rs":
            if path.name == "tests.rs" or "tests" in path.parts:
                return
            source = TEST_MODULE.sub("", source)
            # Leptos also accepts unquoted reactive class directives.
            yield from re.findall(r"\bclass:(sp42-[\w-]+)\s*=", RUST.sub("", source))
        pattern = JS if path.suffix == ".js" else RUST
        for match in pattern.finditer(source):
            if match.lastindex:
                yield from match[match.lastindex].split()


def selectors(css):
    # Preserve line numbers in diagnostics, including after multiline comments.
    css = CSS_NON_SELECTOR.sub(lambda m: "\n" * m[0].count("\n"), css)
    lines = {}
    for number, line in enumerate(css.splitlines(), 1):
        for name in CLASS.findall(line):
            lines.setdefault(name, []).append(number)
    return lines


def unused(css, sources):
    names = selectors(css)
    for path, source in sources:
        for token in literals(path, source):
            names.pop(token, None)
    return names


def web_sources():
    yield ROOT / "index.html"
    yield ROOT / "crates/sp42-ui/static/offline.html"
    yield ROOT / "crates/sp42-app/static/sw.js"
    for crate in ("sp42-ui", "sp42-app"):
        yield from (ROOT / "crates" / crate / "src").rglob("*.rs")


def self_test():
    css = """/* .sp42-comment
    */
    .sp42-input:focus-visible, .sp42-gone:hover { content: ".sp42-string"; }
    @media (max-width: 500px) { .sp42-input-lg.sp42-active .sp42-gone {} }
    .sp42-shell, .sp42-test-only, .sp42-live {}"""
    sources = [
        (Path("index.html"), '<main class="sp42-shell">'),
        (Path("ui.rs"), '''"sp42-input-lg sp42-active" class:sp42-live=active // class:sp42-gone=hidden
#[cfg(test)]
mod tests {
    const SAMPLE: &str = "sp42-test-only";
}'''),
    ]
    expected = {"sp42-input": [3], "sp42-gone": [3, 4], "sp42-test-only": [5]}
    failures = unused(css, sources)
    if failures != expected:
        raise SystemExit(f"expected {expected}, found {failures}")
    sources.append((Path("ui.rs"), '"sp42-input sp42-gone sp42-test-only"'))
    if unused(css, sources):
        raise SystemExit("valid class literals were rejected")
    print("Unused CSS self-test passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    if parser.parse_args().self_test:
        self_test()
        return 0

    sources = ((p.relative_to(ROOT), p.read_text(encoding="utf-8")) for p in web_sources())
    failures = unused((ROOT / STYLE).read_text(encoding="utf-8"), sources)
    for name, lines in failures.items():
        for line in lines:
            print(f"{STYLE}:{line}: no class literal for .{name}", file=sys.stderr)
    print(f"Unused private CSS classes: {len(failures)}")
    return int(bool(failures))


if __name__ == "__main__":
    sys.exit(main())
