#!/usr/bin/env python3
"""Check direct Cargo dependency usage in conventional SP42 targets.

Use crate paths and imports, not incidental field names or prose. Inspect
normal, dev and build tables separately. This check does not expand macros,
resolve names, or evaluate target-specific dependency tables. Rustdoc checks
links. Cargo verifies the actual feature sets and generated code.
"""
import argparse
from collections import defaultdict
from pathlib import Path
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
LITERAL = re.compile(
    r'//[^\n]*|/\*.*?\*/|\br(\#*)".*?"\1|"(?:[^"\\]|\\.)*"|\'[^\n]\'', re.S
)
CRATE = re.compile(r"\b(\w+)\s*::|\b(?:use|extern\s+crate)\s+(\w+)")
TEST = re.compile(r"#\s*\[\s*(?:cfg\s*\(\s*test\s*\)|test)\s*\]")
NORMAL, DEV, BUILD = "dependencies", "dev-dependencies", "build-dependencies"
BROWSER_EXCLUSIONS = {
    "ammonia", "axum", "clap", "genai", "html5ever", "reqwest", "rmcp", "rustls", "tauri",
}


def browser_violations(tree):
    packages = {line.split()[0] for line in tree.splitlines() if line.strip()}
    return sorted(packages & BROWSER_EXCLUSIONS)


def browser_check():
    # Inspect the resolved target graph, excluding host proc macros and tests.
    tree = subprocess.check_output(
        ["cargo", "tree", "--locked", "--offline", "-p", "sp42-app",
         "--target", "wasm32-unknown-unknown", "-e", "normal,no-proc-macro",
         "--prefix", "none", "--format", "{p}"], cwd=ROOT, text=True
    )
    errors = browser_violations(tree)
    for package in errors:
        print(f"sp42-app: unexpected native dependency on browser path: {package}", file=sys.stderr)
    print(f"Browser dependency check: {len(errors)} violations")
    return int(bool(errors))


def crates(code):
    return {path or imported for path, imported in CRATE.findall(code)}


def production(code):
    """Skip each cfg(test) item without discarding production code after it."""
    cursor = 0
    while match := TEST.search(code, cursor):
        yield code[cursor:match.start()]
        depth = 0
        for token in re.finditer(r"[{};]", code[match.end():]):
            depth += (token[0] == "{") - (token[0] == "}")
            if not depth:
                cursor = match.end() + token.end()
                break
        else:
            break
    yield code[cursor:]


def usage(sources):
    used = defaultdict(set)
    for path, source in sources.items():
        code = LITERAL.sub(" ", source)
        if path == Path("build.rs"):
            used[BUILD].update(crates(code))
        elif path.parts[0] in {"tests", "examples", "benches"} or path.name == "tests.rs":
            used[DEV].update(crates(code))
        else:
            used[NORMAL].update(crates(" ".join(production(code))))
            used[DEV].update(crates(code))
    return used


def redundant(normal, dev):
    """An extra dev feature can be intentional, even on a shared crate."""
    if not isinstance(normal, dict) or not isinstance(dev, dict):
        return normal == dev
    base = dict(normal)
    extra = dict(dev)
    features = set(base.pop("features", []))
    required = set(extra.pop("features", []))
    return base == extra and required <= features


def violations(manifest, sources):
    data = tomllib.loads(manifest)
    used = usage(sources)
    normal = data.get(NORMAL, {})
    section = ""
    for number, line in enumerate(manifest.splitlines(), 1):
        if line.strip().startswith("["):
            section = line.strip()[1:].partition("]")[0]
        if section not in {NORMAL, DEV, BUILD}:
            continue
        entry = re.match(r"\s*([\w-]+)(?:\.workspace)?\s*=", line)
        if not entry:
            continue
        key = entry[1]
        name = key.replace("-", "_")
        if section == DEV and key in normal and redundant(normal[key], data[DEV][key]):
            yield number, f"{key} duplicates the normal dependency"
        elif name not in used[section]:
            if section == NORMAL and name in used[DEV]:
                yield number, f"{key} only used by tests or examples, move to [{DEV}]"
            else:
                hint = ""
                if section == NORMAL and any(f"[`{name}`]" in text for text in sources.values()):
                    hint = " (check rustdoc link)"
                yield number, f"{key} has no Rust use in [{section}]{hint}"


def self_test():
    assert browser_violations("rustls v1\naxum v0 (*)\nrustls v1 (*)") == ["axum", "rustls"]
    assert not browser_violations("axum-macros v1\nweb-sys v0.3")
    manifest = """[dependencies]
empty = "1"
test-utils.workspace = true
live = { workspace = true, features = ["io"] }
alias = { package = "renamed", version = "1" }
[dev-dependencies]
live.workspace = true
alias = { package = "renamed", version = "1", features = ["extra"] }
[build-dependencies]
maker = "1"
"""
    sources = {
        Path("src/lib.rs"): '''
// use empty::ignored;
#[cfg(test)]
mod tests { fn check() { test_utils::run(); } }
pub use alias as api;
fn run() { live::start("empty::no"); }
''',
        Path("build.rs"): "fn main() { maker::build(); }",
    }
    assert [n for n, _ in violations(manifest, sources)] == [2, 3, 7]
    fixed = manifest.replace('empty = "1"\n', '').replace(
        "test-utils.workspace = true\n", ""
    ).replace("live.workspace", "test-utils.workspace")
    assert not list(violations(fixed, sources))
    print("Dependency usage self-test passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--browser-tree", action="store_true", help="check the cached Wasm dependency graph")
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return 0
    if args.browser_tree:
        return browser_check()
    raw = subprocess.check_output(
        ["git", "ls-files", "-z", "--", "*.rs", "*/Cargo.toml", "Cargo.toml"], cwd=ROOT
    )
    paths = [Path(p) for p in raw.decode().split("\0") if p and (ROOT / p).is_file()]
    packages = {p.parent: {} for p in paths if p.name == "Cargo.toml"}
    for path in paths:
        if path.suffix == ".rs":
            package = next(parent for parent in path.parents if parent in packages)
            packages[package][path.relative_to(package)] = (ROOT / path).read_text(encoding="utf-8")
    errors = 0
    for package, sources in sorted(packages.items()):
        path = package / "Cargo.toml"
        for line, message in violations((ROOT / path).read_text(encoding="utf-8"), sources):
            print(f"{path}:{line}: {message}", file=sys.stderr)
            errors += 1
    print(f"Dependency usage: {len(packages)} manifests, {errors} violations")
    return int(bool(errors))


if __name__ == "__main__":
    sys.exit(main())
