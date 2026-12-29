#!/usr/bin/env python3
"""Check SP42 production Rust file imports, shell boundaries and dependency cycles.

This supplements Cargo's crate checks. Follow explicit crate:: and super::
references (including grouped imports) to the longest matching source module.
Root composition and test modules are excluded. This does not expand macros.
"""
from collections import defaultdict
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
LITERALS = re.compile(
    r'//[^\n]*|/\*.*?\*/|\br(\#*)".*?"\1|"(?:[^"\\]|\\.)*"|\'[^\n]\'',
    re.S,
)
REFERENCES = re.compile(r'\buse\s+((?:crate|super)::[^;]*);|\b((?:crate|super)::[\w:]+)')


def cycles(edges):
    """Report each edge with a path back to its source, once."""
    for origin in sorted(edges):
        for target in sorted(edges[origin]):
            todo, seen = [target], set()
            while todo:
                node = todo.pop()
                if node == origin:
                    yield origin, target
                    break
                if node not in seen:
                    seen.add(node)
                    todo.extend(edges.get(node, ()))


def paths(tree):
    """Expand a compact Rust use tree, including nested groups."""
    stem, brace, group = tree.partition("{")
    prefix = tuple(part for part in stem.split("::") if part)
    if not brace:
        yield prefix
        return
    depth, start = 0, 0
    for i, char in enumerate(group):
        if depth == 0 and char in ",}":
            if start < i:
                for branch in paths(group[start:i]):
                    yield prefix + branch
            start = i + 1
        depth += (char == "{") - (char == "}")


def production(code):
    masked = LITERALS.sub(lambda match: "\n" * match.group().count("\n"), code)
    return re.split(r"#\[cfg\(test\)\]\s*mod\s+", masked, maxsplit=1)[0]


def imports(modules):
    graph = defaultdict(dict)
    for name, code in modules.items():
        for match in REFERENCES.finditer(code):
            tree = re.sub(r"\s+as\s+\w+", "", match[1] or match[2])
            for parts in paths(re.sub(r"\s+", "", tree)):
                if parts[0] == "crate":
                    dest = parts[1:]
                else:
                    base = name
                    while parts and parts[0] == "super":
                        base, parts = base[:-1], parts[1:]
                    dest = base + parts
                while dest:
                    if dest in modules:
                        if name != dest:
                            graph[name].setdefault(dest, code.count("\n", 0, match.start()) + 1)
                        break
                    dest = dest[:-1]
    return graph


def rules(crate, name):
    if crate == "sp42-app":
        if name[0] != "platform":
            yield r"\bDevAuthBootstrapRequest\s*\{", "view or controller builds a bootstrap request"
        if name[0] == "platform":
            yield r"\bcrate::(?:components|pages|app)\b", "browser adapter imports view"
        if name[0] == "components" or (name[0] == "pages" and
                (len(name) == 2 or name[-1].startswith("view"))):
            yield r"\b(?:get_bytes|post_json|fetch_with_request|fetch_with_str)\s*\(|serde_json::from_", "view owns HTTP or decoding"
            yield r"\b(?:SessionActionExecution|BareUrlApply|ReverifyFinding)Request\s*\{", "view builds a wire action"
    if crate == "sp42-ui":
        yield r"\b(?:sp42_\w+|reqwest|gloo_net)::|\bfetch_with_(?:str|request)\(", "shared UI imports application or network"
    if crate == "sp42-server" and (name[0].endswith("_routes") or name[0] == "revision_artifacts"):
        yield r"\b(?:reqwest|sqlx|diesel|rusqlite|sea_orm)::", "route owns concrete client"


def check(src):
    files = {}
    for path in sorted(src.rglob("*.rs")):
        key = path.relative_to(src).with_suffix("").parts
        if key in {("main",), ("lib",)} or "tests" in key:
            continue
        files[key[:-1] if key[-1] == "mod" else key] = path
    modules = {key: production(path.read_text(encoding="utf-8")) for key, path in files.items()}
    graph = imports(modules)
    for origin, target in cycles(graph):
        yield files[origin], graph[origin][target], "cyclic dependency on " + "::".join(target)
    for name, code in modules.items():
        for pattern, reason in rules(src.parent.name, name):
            for match in re.finditer(pattern, code):
                yield files[name], code.count("\n", 0, match.start()) + 1, reason


def self_test():
    sample = {
        ("a",): "use crate::{b::Thing, c::{Foo, Bar as Other}};",
        ("b",): "use super::a::Data;",
        ("c",): production('// crate::a::Foo\n#[cfg(test)] mod tests { use crate::a::Result; }'),
    }
    graph = imports(sample)
    assert set(graph[("a",)]) == {("b",), ("c",)}
    assert len(list(cycles(graph))) == 2
    assert len(list(cycles({"a": ["b"], "b": ["c"], "c": ["a"]}))) == 3
    assert not list(cycles({"a": ["b"], "b": ["c"]}))
    for crate, name, bad in [
        ("sp42-app", ("platform", "live"), "use crate::components::Filter;"),
        ("sp42-app", ("app",), "let start = DevAuthBootstrapRequest {"),
        ("sp42-app", ("components", "view"), "let dto = BareUrlApplyRequest {"),
        ("sp42-server", ("article_routes",), "use reqwest::Client;"),
        ("sp42-ui", ("button",), "use sp42_patrol::Status;"),
    ]:
        assert any(re.search(pattern, bad) for pattern, _ in rules(crate, name))
    print("Architecture self-test passed")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
    else:
        errors = 0
        for directory in sorted((ROOT / "crates").glob("*/src")):
            for file, line, message in check(directory):
                errors += 1
                print(f"{file.relative_to(ROOT)}:{line}: {message}", file=sys.stderr)
        print(f"Architecture check: {errors} violations")
        sys.exit(int(bool(errors)))
