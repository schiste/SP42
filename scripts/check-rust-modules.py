#!/usr/bin/env python3
"""Check SP42's conventional Cargo targets and out-of-line Rust modules.

Propagate simple wasm32 / non-wasm32 guards from module declarations. Treat
other cfgs as possible, including tests and features. No macro expansion or
general cfg evaluation here. Cargo still checks actual builds.
"""

import argparse
from collections import defaultdict
from os.path import normpath
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
TARGET = re.compile(
    r"(?:build|src/(?:lib|main)|(?:src/bin|tests|examples|benches)/[^/]+(?:/main)?)\.rs"
)
# Skip comments and literals so examples (especially doctests) cannot make
# an orphan reachable or manufacture a contradictory attribute.
TOKEN = re.compile(
    r'//[^\n]*|/\*.*?\*/|\br(\#*)".*?"\1|"(?:[^"\\]|\\.)*"|\'[^\n]\''
    r'|#\s*\[(?P<attr>[^\]]*)\]'
    r'|(?:\bpub(?:\s*\([^)]*\))?\s+)?\bmod\s+(?P<module>\w+)\s*;'
    r'|\binclude!\s*\(\s*"(?P<include>[^"]+)"\s*\)',
    re.DOTALL,
)
WASM, HOST = 1, 2
ARCH = {
    'cfg(target_arch="wasm32")': WASM,
    'cfg(not(target_arch="wasm32"))': HOST,
}


def scan(path, source, is_root):
    """Return external module edges and explicit target constraints."""
    directory = path.parent if is_root or path.name == "mod.rs" else path.with_suffix("")
    edges = []
    guards = []
    end = 0
    mask, override = WASM | HOST, None
    for token in TOKEN.finditer(source):
        if source[end:token.start()].strip():
            mask, override = WASM | HOST, None
        end = token.end()
        if token["attr"] is not None:
            attr = token["attr"]
            arch = ARCH.get("".join(attr.split()))
            if arch:
                mask &= arch
                guards.append((source.count("\n", 0, token.start()) + 1, mask))
            custom = re.fullmatch(r'\s*path\s*=\s*"([^"]+)"\s*', attr)
            if custom:
                override = custom[1]
        elif token["module"] or token["include"]:
            explicit = token["include"] or override
            if explicit:
                edges.append((Path(normpath(path.parent / explicit)), mask))
            else:
                child = directory / token["module"]
                edges.extend([(child.with_suffix(".rs"), mask), (child / "mod.rs", mask)])
            mask, override = WASM | HOST, None
    return edges, guards


def violations(sources, roots):
    graph = {p: scan(p, text, p in roots) for p, text in sources.items()}
    # A module can be shared across roots. Accumulate all targets before
    # reporting a guard that contradicts every path to that module.
    reached = defaultdict(int)
    pending = [(p, WASM | HOST) for p in roots]
    while pending:
        path, targets = pending.pop()
        new = targets & ~reached[path]
        if not new:
            continue
        reached[path] |= new
        for child, guard in graph[path][0]:
            if child in graph:
                pending.append((child, new & guard))
    for path in sorted(graph):
        if not reached[path]:
            yield f"{path}:1: no module path from a Cargo target"
        else:
            for line, guard in graph[path][1]:
                if not guard & reached[path]:
                    yield f"{path}:{line}: cfg conflicts with enclosing target guards"


def self_test():
    lib, main, browser, leaf, orphan = map(
        Path, ["lib.rs", "main.rs", "browser/mod.rs", "browser/leaf.rs", "unused.rs"]
    )
    wasm = '#[cfg(target_arch = "wasm32")]'
    host = '#[cfg(not(target_arch = "wasm32"))]'
    sources = {
        lib: f"{wasm}\npub mod browser;\n// mod unused;",
        main: f"{host}\nfn main() {{}}",
        browser: "#[cfg(test)] pub(crate) mod leaf;",
        leaf: f'// {host}\nconst EXAMPLE: &str = r#"{host} mod unused;"#;',
    }
    roots = {lib, main}
    assert not list(violations(sources, roots))
    sources[leaf] += f"\n{host}\nfn fallback() {{}}"
    sources[orphan] = ""
    assert list(violations(sources, roots)) == [
        "browser/leaf.rs:3: cfg conflicts with enclosing target guards",
        "unused.rs:1: no module path from a Cargo target",
    ]
    sources[main] += f'\n{host}\n#[path = "browser/leaf.rs"] mod shared;\nmod unused;'
    assert not list(violations(sources, roots))
    sources[browser] += '\n#[path = "../shared.rs"] mod shared;'
    sources[Path("shared.rs")] = ""
    assert not list(violations(sources, roots))
    print("Rust module self-test passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    if parser.parse_args().self_test:
        self_test()
        return 0

    tracked = subprocess.check_output(
        ["git", "ls-files", "-z", "--", "*.rs", "Cargo.toml", "*/Cargo.toml"], cwd=ROOT
    )
    files = {Path(p) for p in tracked.decode().split("\0") if p and (ROOT / p).is_file()}
    packages = {p.parent for p in files if p.name == "Cargo.toml"}
    sources = {p: (ROOT / p).read_text(encoding="utf-8") for p in files if p.suffix == ".rs"}
    roots = set()
    for path in sources:
        package = next(parent for parent in path.parents if parent in packages)
        if TARGET.fullmatch(path.relative_to(package).as_posix()):
            roots.add(path)
    errors = list(violations(sources, roots))
    for error in errors:
        print(error, file=sys.stderr)
    print(f"Rust modules: {len(sources)} files, {len(roots)} targets, {len(errors)} violations")
    return int(bool(errors))


if __name__ == "__main__":
    sys.exit(main())
