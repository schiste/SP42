#!/usr/bin/env python3
"""Check bounded fan-out and independent read pairs in production Rust adapters."""
from pathlib import Path
import re
import subprocess
import sys

# These operations share inputs but do not use each other's output.
PAIRS = [
    ('fetch_userinfo', 'fetch_action_tokens'),
    ('render_revision_section_side', 'render_revision_section_side'),
    ('resolve_live_public_document', 'resolve_live_public_document'),
    ('get_revision', 'transform_to_html'),
    ('fetch_revision_diff', 'fetch_revision_media_diff'),
    ('fetch_dev_auth_bootstrap_status', 'fetch_coordination_snapshot'),
    ('fetch_runtime_debug_status', 'fetch_server_debug_summary'),
]
READ = re.compile(r'\b(?:fetch(?:_\w+)?|query|find_many|find_one|get_json|lookup|send|'
                  r'load_\w+|execute_request)\s*\([^;]*?\.await\b', re.S)


def findings(path, source):
    def line(offset):
        return 1 + source.count('\n', 0, offset)

    if 'sp42-cli' in path.parts:
        dispatch = re.search(r'(?ms)^fn dispatch_preview\b.*?^}', source)
        if dispatch and 'read_stdin(' in dispatch[0]:
            before, _, after = dispatch[0].partition('read_stdin(')
            if 'ShellMode::ServerReport' in after and 'ShellMode::ServerReport' not in before:
                yield line(dispatch.start() + len(before)), 'server diagnostics blocked on stdin'
    if '.await' not in source and '.buffered(' not in source:
        return
    for hit in re.finditer(r'\.buffered\s*\(', source):
        yield line(hit.start()), 'ordered buffering stalls ready work'
    if path.name == 'citation.rs' and 'pages' in path.parts:
        for hit in re.finditer(r'\bfetch_bare_url_proposals\s*\(', source):
            yield line(hit.start()), 'share page reads above repeated repair panels'
    if 'pages' in path.parts or 'components' in path.parts:
        for hit in re.finditer(r'\b(?:reqwest::get|Request::get|fetch_with_request)\s*\(', source):
            yield line(hit.start()), 'raw transport in a view'
    for block in re.finditer(r'(?ms)^([ \t]*)(?:pub(?:\(\w+\))? )?async fn (\w+)\b.*?^\1}', source):
        body = block[0]
        for a, b in PAIRS:
            if a not in body or b not in body:
                continue
            def calls(name):
                return list(re.finditer(r'\b' + name + r'\s*\([^;]*?\)\s*\.await\b', body))
            left, right = calls(a), calls(b)
            if left and right and (a != b or len(left) > 1):
                yield line(block.start() + left[0].start()), f'serial independent reads {a} / {b}'
    # Include closures, which are common in Leptos. In a for-loop even a
    # newly introduced client name must carry a documented reason to serialize.
    loops = r'(?ms)^([ \t]*)(for |while |loop )[^{;]*?\{[ \t]*\n.*?^\1}'
    for loop in re.finditer(loops, source):
        hit = re.search(r'\.await\b', loop[0]) if loop[2] == 'for ' else READ.search(loop[0])
        if hit is None:
            continue
        start = source.rfind('\n', 0, max(0, loop.start() - 1)) + 1
        if not re.search(r'// serial-io:\s*\S[^\n]{11,}', source[start:loop.end()]):
            yield line(loop.start() + hit.start()), 'looped read, batch or document dependency'


def main():
    if '--self-test' in sys.argv:
        sample = 'async fn report() {\n    for id in ids {\n        fetch(id).await?;\n    }\n}'
        for bad in [sample, sample.replace('async fn report()', 'fn report()').replace('fetch(', 'load_remote('), '.buffered(limit)', 'async fn f() {\nfetch_userinfo().await?;\nfetch_action_tokens().await?;\n}']:
            assert list(findings(Path('server.rs'), bad))
        assert list(findings(Path('pages/test.rs'), 'Request::get(url).send().await'))
        assert list(findings(Path('sp42-cli/main.rs'), 'fn dispatch_preview() {\nread_stdin();\nShellMode::ServerReport\n}'))
        assert not list(findings(Path('adapter.rs'), sample.replace('fetch(id)', '// serial-io: ordered cursor follow-up\n        fetch(id)')))
        assert not list(findings(Path('adapter.rs'), 'async fn f() {\nfetch().await?.json().await\n}'))
        print('Fetching self-test passed')
        return
    paths = subprocess.check_output(['git', 'ls-files', 'crates/*/src/*.rs'], text=True)
    total = 0
    for path in map(Path, paths.splitlines()):
        if 'tests' in path.parts or path.stem.endswith('tests'):
            continue
        source = re.split(r'#\[cfg\(test\)\]\s*mod tests\s*\{', path.read_text(), 1)[0]
        for line, issue in findings(path, source):
            print(f'{path}:{line} {issue}')
            total += 1
    print(f'Fetching check: {total} violations')
    sys.exit(int(total != 0))


if __name__ == '__main__':
    main()
