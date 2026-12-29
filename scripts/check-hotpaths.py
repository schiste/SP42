#!/usr/bin/env python3
"""Check SP42 request, diff, citation and reactive rendering hot paths."""
from pathlib import Path
import re
import subprocess
import sys


def rules(path, source):
    if 'sp42-server' in path.parts:
        if path.name == 'static_assets.rs':
            yield r'\.(?:exists|try_exists|is_file)\(', 'read asynchronously and handle NotFound'
        yield r'\bstd::fs::(?:read|read_to_string|metadata)\(', 'avoid synchronous reads on the executor'
        if path.name == 'live_queue.rs':
            yield r'\.trusted_users\s*\.iter\(\)\s*\.any\(', 'index trusted contributors'
    if path.name == 'diff_engine.rs':
        yield r'let lowered = (?:input|value)\.to_ascii_lowercase\(\)', 'avoid repeated suffix allocation'
        if re.search(r'fn normalized_word_bag\([^)]*\) -> Vec', source):
            yield r'right_words\.contains\(\*word\)', 'index word membership'
    if 'sp42-app' in path.parts:
        yield r'groups\.iter_mut\(\)\.find\(', 'index row groups'
        yield r'\bqueue\.get\(\)', 'borrow queue or project one row'
        yield r'let preview_hunk = hunk_data\.clone\(', 'share deferred preview data'
    if path.name == 'locate_quote.rs':
        yield r'\(rows \+ 1\) \* \(cols \+ 1\)', 'keep a rolling row'
        yield r'\.all\(\|needed\| span_tokens\.iter\(', 'index numeric tokens'


def findings(path, source):
    source = re.split(r'#\[cfg\(test\)\]\s*mod tests\s*\{', source, 1)[0]
    for pattern, issue in rules(path, source):
        for hit in re.finditer(pattern, source):
            yield 1 + source.count('\n', 0, hit.start()), issue
    # Match rustfmt loop indentation, including nested loops.
    for loop in re.finditer(r'(?ms)^([ \t]*)(?:for |while |loop )[^{;]*?\{[ \t]*\n.*?^\1}', source):
        for hit in re.finditer(r'\bRegex(?:Set)?::new\(', loop[0]):
            yield 1 + source.count('\n', 0, loop.start() + hit.start()), 'compile regex once'


def main():
    if '--self-test' in sys.argv:
        for path, source in [('server/static_assets', 'file.try_exists()'),
                             ('server/main', 'std::fs::read(path)'),
                             ('app/queue', 'queue.get()'),
                             ('platform/diff_engine', 'let lowered = input.to_ascii_lowercase()'),
                             ('citation/locate_quote', '(rows + 1) * (cols + 1)'),
                             ('citation/file', 'for token in tokens {\n    Regex::new(pattern);\n}')]:
            assert list(findings(Path('sp42-' + path + '.rs'), source)), source
        for source in ['tokio::fs::read(path).await', 'queue.with(Vec::len)', 'Regex::new(pattern)']:
            assert not list(findings(Path('sp42-server/main.rs'), source)), source
        print('Hot paths self-test passed')
        return
    files = subprocess.check_output(['git', 'ls-files', 'crates/*/src/*.rs'], text=True)
    count = 0
    for path in map(Path, files.splitlines()):
        if 'tests' in path.parts or path.stem.endswith('tests'):
            continue
        for line, issue in findings(path, path.read_text()):
            print(f'{path}:{line} {issue}')
            count += 1
    print(f'Hot paths check: {count} violations')
    sys.exit(int(count != 0))


if __name__ == '__main__':
    main()
