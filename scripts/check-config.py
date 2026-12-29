#!/usr/bin/env python3
"""Screen production config reads, trace fields and public browser artifacts."""
import argparse
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
# Each native binary owns its startup configuration. Cargo metadata and
# test-only harnesses are separate from application configuration.
CONFIG = {
    "sp42-server/src/deployment.rs", "sp42-server/src/local_env.rs",
    "sp42-server/src/config.rs", "sp42-app/src/platform/config.rs",
    "sp42-desktop/src-tauri/src/desktop.rs", "sp42-wiki/src/registry.rs",
    "sp42-inference/src/config.rs", "sp42-fetch/src/config.rs",
}
ENV = re.compile(r'\b(?:env\s*::\s*vars?(?:_os)?\s*\(|(?:option_)?env!\s*\(\s*"(?!CARGO_|OUT_DIR))')
LOG = re.compile(r'\b(?:trace|debug|info|warn|error)!\s*\((.*?)\)\s*(?:;|(?=\}))', re.S)
CONSOLE = re.compile(r'\bconsole::(?:log|debug|info|warn|error)(?:_\d+)?\s*\((.*?)\)\s*;', re.S)
BROWSER_PRIVATE = re.compile(r'\b(?:performer|stable_label|title|ip_address)\b')
PRIVATE = re.compile(r'\b(?:session_id|username|actor|winning_actor|access_token|csrf_token|refresh_token|client_secret|authorization|cookie|verifier)\b|\?message\b')
BUILD_ENV = re.compile(r'cargo::?rustc-env=([A-Z_0-9]+)')
PUBLIC = {"SP42_WIKIMEDIA_CLIENT_APPLICATION_KEY", "SP42_WIKIMEDIA_OAUTH_CALLBACK_URL",
          "SP42_API_BASE_URL", "SP42_DEFAULT_WIKI_ID"}
SECRET = re.compile(rb'(?:NEXT_PUBLIC_|VITE_|SP42_|WIKIMEDIA_)[A-Z_0-9]*(?:SECRET|TOKEN|PASSWORD|PRIVATE_KEY|API_KEY)\b|SP42_PRIVATE_INGRESS_CANARY')


def findings(path, code):
    if path.endswith("/tests.rs") or "/tests/" in path:
        return
    # SP42's conventional inline test modules follow production definitions.
    code = re.split(r"(?m)^#\[cfg\(test\)\]\s*mod tests\s*\{", code, 1)[0]
    code = re.sub(r"(?m)^[ \t]*//[^\n]*", lambda m: " " * len(m[0]), code)
    if path == "sp42-app/build.rs":
        for match in BUILD_ENV.finditer(code):
            if match[1] not in PUBLIC:
                yield match.start(), "non-public browser build variable"
    if "/src/" in path:
        for match in ENV.finditer(code):
            if path.startswith("sp42-app/"):
                name = re.match(r'(?:option_)?env!\s*\(\s*"([A-Z_0-9]+)"', code[match.start():])
                if not name or name[1] not in PUBLIC:
                    yield match.start(), "private or unknown browser setting"
            if path not in CONFIG:
                yield match.start(), "environment read outside configuration"
        for match in CONSOLE.finditer(code):
            if PRIVATE.search(match[1]) or BROWSER_PRIVATE.search(match[1]):
                yield match.start(), "sensitive browser console field"
        for match in LOG.finditer(code):
            fields = re.sub(r'"(?:[^"\\]|\\.)*"', '', match[1])
            if PRIVATE.search(fields) or ("sp42-coordination/" in path and re.search(r"\breason\b", fields)):
                yield match.start(), "sensitive tracing field"


def self_test():
    assert list(findings("demo/src/view.rs", 'console::debug(&format!("{}", event.performer.stable_label()));'))
    assert list(findings("demo/src/view.rs", 'console::warn_1(&format!("{username}").into());'))
    assert not list(findings("demo/src/view.rs", 'console::warn("Stream disconnected");'))
    assert len(list(findings("demo/src/view.rs", 'env::var("X"); warn!(%session_id, "failed");'))) == 2
    assert not list(findings("sp42-server/src/config.rs", 'env::var("X"); info!(ok, "actor");'))
    assert list(findings("sp42-app/src/platform/config.rs", 'option_env!("SP42_SECRET")'))
    assert list(findings("sp42-app/build.rs", 'println!("cargo:rustc-env=SP42_SECRET=x");'))
    assert SECRET.search(b'\0asm\0VITE_SERVICE_TOKEN\0')
    assert not SECRET.search(b'SP42_API_BASE_URL')
    print("Config check self-test passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--dist", type=Path)
    args = parser.parse_args()
    errors = 0
    if args.self_test:
        self_test()
    elif args.dist:
        files = [p for p in args.dist.rglob("*") if p.is_file()]
        if not any(p.suffix == ".wasm" for p in files):
            sys.exit("Browser bundle missing")
        for file in sorted(files):
            if SECRET.search(file.read_bytes()):
                print(f"{file}: private setting in browser artifact", file=sys.stderr)
                errors += 1
    else:
        paths = subprocess.check_output(["git", "ls-files", "-z", "--", "crates/*.rs"], cwd=ROOT)
        for path in paths.decode().split("\0"):
            if not path or not (ROOT / path).is_file():
                continue
            code = (ROOT / path).read_text(encoding="utf-8")
            for offset, issue in findings(path.removeprefix("crates/"), code):
                line = code.count("\n", 0, offset) + 1
                print(f"{path}:{line}: {issue}", file=sys.stderr)
                errors += 1
    print(f"Configuration check: {errors} violations")
    return int(bool(errors))


if __name__ == "__main__":
    sys.exit(main())
