#!/usr/bin/env python3
"""Reject unbounded response collection and oversized SP42 view projections."""
from pathlib import Path
import re
import subprocess
import sys


def rules(path):
    yield r'(?i)\bselect\s+\*', 'use named columns'
    yield r'\.find_?many\s*\(\s*(?:\{\s*\})?\s*\)', 'project and limit list queries'
    if any(crate in path.parts for crate in ('sp42-cli', 'sp42-server', 'sp42-fetch')):
        yield r'\.(?:bytes|text|json(?:::[^\n(]+)?)\(\s*\)\s*\.await', 'read through a byte limit'
    if 'sp42-server' in path.parts:
        yield r'\bbatch\.events\.clone\(\)', 'move events into ranking'
        if path.name == 'runtime_status.rs':
            yield r'\bsupervisor_snapshot_for_wiki\(', 'project status without a queue'
        if path.name == 'revision_artifacts.rs':
            yield (r'(?ms)^async fn revision_artifacts_for_pair\((?:(?!^}).)*?\bresolve_entity_labels\(',
                   'resolve labels on content requests only')
    if 'sp42-app' in path.parts:
        yield r'\.binary\(\)\s*\.await', 'stream through a decoded byte budget'
        yield r'\bview_data\.get(?:_untracked)?\(\)', 'borrow the live view or project state'
        yield r'\bqueue(?:_signal)?\.get\(\)\.(?:len|is_empty)\(', 'borrow the queue'
        yield r'\breport\.findings\.clone\(', 'borrow or move the findings'
        yield r'\bLoadState(?:::)?<ArticleInventory>', 'keep totals and visible prefixes'
    if 'sp42-citation' in path.parts:
        yield r'\bsource_text\.chars\(\)\.collect\b', 'window excerpts without copying the entire body'
        yield r'\.filter\(\|entry\| entry\.page == Some\(page\)\)\s*\.cloned\(\)', 'limit matches before cloning'
    if path.name == 'wikibase.rs':
        yield r'\bcontent:\s*content\.to_owned\(\)', 'move slot content instead of copying'


def findings(path, source):
    source = re.split(r'#\[cfg\(test\)\]\s*mod tests\s*\{', source, 1)[0]
    for pattern, issue in rules(path):
        for hit in re.finditer(pattern, source):
            yield 1 + source.count('\n', 0, hit.start()), issue
    # SQL/ORM rules are preventive. Current persistence uses HTTP and local storage.
    for hit in re.finditer(r'\.find_?many\s*\(\s*\{([^;]*?)\}\s*\)', source, re.I):
        if not (re.search(r'\bselect\s*:', hit[1]) and re.search(r'\b(?:take|limit)\s*:', hit[1])):
            yield 1 + source.count('\n', 0, hit.start()), 'missing projection or page bound'


def main():
    if '--self-test' in sys.argv:
        for folder, source in [('server', 'SELECT * FROM users'), ('server', 'db.findMany({select: {id:true}})'),
                               ('cli', 'response.json::<Reply>().await?'), ('app', 'response.binary().await'),
                               ('app', 'view_data.get_untracked()'), ('citation', 'source_text.chars().collect()')]:
            assert list(findings(Path('sp42-' + folder) / 'file.rs', source)), source
        for source in ['db.findMany({select: {id:true}, take: 10})', 'response.chunk().await?',
                       'queue.with(Vec::len)', 'SELECT id FROM users LIMIT 1']:
            assert not list(findings(Path('sp42-server/main.rs'), source)), source
        path = Path('sp42-server/revision_artifacts.rs')
        bare = 'async fn revision_artifacts_for_pair() {\n}\n'
        lookup = 'resolve_entity_labels(client).await'
        assert not list(findings(path, bare + lookup))
        assert list(findings(path, bare.replace('}', lookup + '\n}')))
        print('Payload self-test passed')
        return
    files = subprocess.check_output(['git', 'ls-files', 'crates/*/src/*.rs'], text=True)
    count = 0
    for path in map(Path, files.splitlines()):
        if 'tests' in path.parts or path.stem.endswith('tests'):
            continue
        for line, issue in findings(path, path.read_text()):
            print(f'{path}:{line} {issue}')
            count += 1
    print(f'Payload check: {count} violations')
    sys.exit(int(count != 0))


if __name__ == '__main__':
    main()
