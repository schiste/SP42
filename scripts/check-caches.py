#!/usr/bin/env python3
"""Check cache ownership, bounded admission and browser storage entry points."""
from pathlib import Path
import re
import subprocess
import sys


def rules(path):
    if path.suffix in ('.js', '.ts', '.html'):
        yield r'\blocalStorage\s*\.\s*setItem\s*\(', 'persist only via versioned storage'
        yield r'(?m)^(?:export\s+)?(?:const|let|var)\s+\w+\s*=\s*new Map\(', 'bound module caches'
        yield r'\bstaleTime\s*:\s*Infinity\b', 'set a freshness bound'
        yield r'\bcaches\.match\(', 'read only this deployment cache'
        if path.name == 'sw.js':
            yield r'NETWORK_ONLY_PATTERNS', 'allow only known static shell assets'
            yield r'filter\(\(name\) => name !== CACHE_NAME\)', 'preserve other cache namespaces'
        return
    if path.name not in ('runtime.rs', 'theme.rs'):
        yield r'\.set_item\(', 'write through the versioned browser storage adapter'
    yield r'(?im)^\s*(?:pub(?:\([^)]*\))?\s+)?static\s+\w*cache\w*\s*:[^\n]*(?:HashMap|BTreeMap)', 'bound global caches'
    yield r'(?i)\b(?:\w+_cache|Shared\w*Cache)\s*[:=]\s*(?:Arc<|RwLock<|RwSignal<|\s)*(?:HashMap|BTreeMap)<', 'bound cache entry count and retained weight'
    if 'sp42-server' in path.parts:
        if path.name == 'flights.rs':
            yield r'Arc::strong_count\(', 'track live waiters under the registry lock'
        if path.name == 'state.rs':
            yield r'permission_epoch\s*:\s*AtomicU64', 'scope revocation to one wiki'
        if path.name == 'main.rs':
            yield r'\bprobe_with_targets\(', 'observe denials on cached probes'
        if path.name == 'revision_artifacts.rs':
            yield r'&state\.http_client,\s*&access\.token', 'observe denials on cached reads'
        yield r'\b(?:revision_artifact|rendered_hunk)_cache_key\(&config\.wiki_id,', 'include authorization scope'
        yield r'\b(?:rendered_hunks|revision_artifacts): Arc::new\(RwLock::new\(HashMap::new', 'use bounded revision storage'
        yield r'now_ms\.saturating_sub\(cached?\.fetched_at_ms\) <', 'reject clock rollback'
    if 'sp42-app' in path.parts:
        yield r'diff_cache: RwSignal::new\(HashMap::new', 'bound retained revision pairs'


def findings(path, source):
    source = re.split(r'#\[cfg\(test\)\]\s*mod tests\s*\{', source, 1)[0]
    for pattern, issue in rules(path):
        for hit in re.finditer(pattern, source):
            yield 1 + source.count('\n', 0, hit.start()), issue


def main():
    if '--self-test' in sys.argv:
        for path, source in [('server/main.rs', 'static CACHE: LazyLock<HashMap<u32, Arc<A>>>'),
                             ('server/main.rs', 'let p = probe_with_targets(client);'),
                             ('server/state.rs', 'permission_epoch: AtomicU64,'),
                             ('server/flights.rs', 'Arc::strong_count(&self.slot) == 2'),
                             ('server/revision_artifacts.rs', 'lookup(&state.http_client,\n &access.token, config)'),
                             ('server/state.rs', 'type SharedCache = Arc<RwLock<HashMap<K,V>>>;'),
                             ('app/data.rs', 'diff_cache: RwSignal<HashMap<Pair, Diff>>'),
                             ('app/app.js', 'localStorage.setItem("key", value)'),
                             ('app/app.js', 'const cache = new Map()'),
                             ('app/sw.js', 'caches.match(request)'),
                             ('app/auth.rs', 'storage.set_item(key, value)')]:
            assert list(findings(Path('sp42-' + path), source)), source
        for path, source in [('data.rs', 'let mut rows = HashMap::new();'),
                             ('data.rs', 'cache: BoundedCache<Key, Value>'),
                             ('runtime.rs', 'storage.set_item(key, value)'),
                             ('sw.js', 'cache.match(request)')]:
            assert not list(findings(Path('sp42-app') / path, source)), source
        print('Cache self-test passed')
        return
    files = subprocess.check_output(['git', 'ls-files', 'crates/*/src/*.rs', 'crates/*/static/*.js', 'crates/*/src/*.ts', 'index.html'], text=True)
    count = 0
    for path in map(Path, files.splitlines()):
        if 'tests' in path.parts or path.stem.endswith('tests'):
            continue
        for line, issue in findings(path, path.read_text()):
            print(f'{path}:{line} {issue}')
            count += 1
    print(f'Cache check: {count} violations')
    sys.exit(int(count != 0))


if __name__ == '__main__':
    main()
