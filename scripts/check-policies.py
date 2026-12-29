#!/usr/bin/env python3
"""Check shared SP42 policies and run jscpd on production Rust."""
from collections import Counter
import argparse
import tempfile
from pathlib import Path
import re
import subprocess
import sys

TEST = re.compile(r'#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]')
LITERAL = re.compile(r"""//[^\n]*|/\*.*?\*/|\b(?:br|r)(#*)".*?"\1|"(?:[^"\\]|\\.)*"|'[^\n]'""", re.S)


def production(text):
    """Blank inline test modules without losing production items after them."""
    if not TEST.search(text):
        return text
    code = LITERAL.sub(lambda m: ' ' * len(m[0]), text)
    chunks = []
    end = 0
    for m in TEST.finditer(code):
        if m.start() < end:
            continue
        chunks.append(text[end:m.start()])
        depth = 0
        for brace in re.finditer(r'[{};]', code[m.end():]):
            depth += (brace[0] == '{') - (brace[0] == '}')
            if not depth:
                end = m.end() + brace.end()
                break
        if end <= m.start():
            raise ValueError('Unterminated test item')
        chunks.append('\n' * text.count('\n', m.start(), end))
    chunks.append(text[end:])
    return ''.join(chunks)


def sources():
    files = subprocess.check_output(['git', 'ls-files', 'crates/*/src/*.rs'], text=True)
    for path in map(Path, files.splitlines()):
        if path.stem == 'tests' or path.stem.endswith('_tests') or 'tests' in path.parts:
            continue
        yield path, production(path.read_text())


# Limit these rules to policies with one authoritative implementation.
UNIQUE = {
    'duplicate editor classifier': r'\bfn classify_editor\(',
    'duplicate length arithmetic': r'\bfn compute_byte_delta\(',
    'duplicate heading parser': r'\bfn parse_section_heading\(',
    'duplicate bridge credentials': r'\bbuild_dev_auth_bootstrap_request\(',
    'duplicate OAuth grant list': r'scopes:\s*\["basic", "editpage", "patrol", "rollback"\]',
    'duplicate selection handling': r'"getSelection"',
    'duplicate finding severity': r'\bfn finding_summary_tone\(',
}


def findings(items):
    seen = Counter()
    for path, code in items:
        rules = {
            'use the training record count': r'\.training_csv\s*\.lines\(\)\s*(?:\.skip\(1\)\s*)?\.count\(',
            'use Timestamp::civil_date': r'\+\s*719_?468\b',
            'use shared query serialization': r'format!\("\{key\}=\{value\}"\)',
            'use the formatter module': r'\bIntl\.|\.toLocaleDateString\(',
        }
        if path.name not in ('live.rs', 'live_operator.rs'):
            rules.pop('use shared query serialization')
        if path.name == 'timestamp.rs':
            rules.pop('use Timestamp::civil_date')
        if path.name != 'session_runtime.rs':
            rules['require a checked session'] = r'\bvalidate_csrf_header\('
        if path.name == 'eventstream_controller.rs':
            rules['use signed removal'] = r'\.byte_delta\(\)\.unsigned_abs\('
            rules['use the editor classifier'] = r'\.is_ascii_digit\('
        if path.name in ('action_bar.rs', 'action_controller.rs', 'keyboard_controller.rs'):
            rules['use revision-specific preflight'] = r'\.can_(?:rollback|undo|patrol)\b'
        if path.name == 'action_controller.rs':
            for submit in re.finditer(r'execute_dev_auth_action\(', code):
                begin = code.rfind('\nfn ', 0, submit.start())
                if 'action_available(' not in code[max(0, begin):submit.start()]:
                    line = code.count('\n', 0, submit.start()) + 1
                    yield f'{path}:{line} dispatch without shared preflight'
        if 'sp42-cli' in path.parts and path.name != 'bridge.rs':
            rules['bypassed bridge credentials'] = r'\.header\(\s*(?:COOKIE|route_contracts::CSRF_HEADER_NAME)'
            rules['network command requires Tokio'] = (
                r'(?<!\.)\b(?:fixture_)?block_on\(\s*(?:fetch_|execute_|run_)'
            )
        if path.name == 'formatters.rs':
            rules.pop('use the formatter module')
        for label, pattern in (rules | UNIQUE).items():
            if label == 'duplicate bridge credentials' and 'sp42-cli' not in path.parts:
                continue
            for match in re.finditer(pattern, code):
                line = code.count('\n', 0, match.start()) + 1
                if code.splitlines()[line - 1].lstrip().startswith('//'):
                    continue
                if label in UNIQUE:
                    seen[label] += 1
                    if seen[label] == 1:
                        continue
                yield f'{path}:{line} {label}'


def clones(items):
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        for path, source in items:
            out = root / path
            out.parent.mkdir(parents=True, exist_ok=True)
            out.write_text(source)
        tool = Path(__file__).parent / 'cpd/node_modules/.bin/jscpd'
        subprocess.run([tool, '--min-tokens', '60', '--threshold', '2',
                        '--max-lines', '30000', '--format', 'rust',
                        '--reporters', 'console', root], check=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--clones', action='store_true')
    parser.add_argument('--self-test', action='store_true')
    options = parser.parse_args()
    if options.self_test:
        sample = '#[cfg(test)] mod tests { fn f() { "}" } }\nfn after() {}'
        assert production(sample).strip() == 'fn after() {}'
        bad = 'fn classify_editor() {}\nfn classify_editor() {}\nvalidate_csrf_header();'
        assert len(list(findings([(Path('a.rs'), bad)]))) == 2
        assert list(findings([(Path('a.js'), 'new Intl.DateTimeFormat()')]))
        assert list(findings([(Path('action_controller.rs'), 'execute_dev_auth_action(&request)')]))
        assert list(findings([(Path('sp42-cli/main.rs'), 'client.header(COOKIE, cookie)')]))
        assert list(findings([(Path('sp42-cli/main.rs'), 'block_on(fetch_data())')]))
        assert not list(findings([(Path('sp42-cli/main.rs'), 'runtime.block_on(fetch_data())')]))
        assert not list(findings([(Path('session_runtime.rs'), 'validate_csrf_header()')]))
        print('Policy self-test passed')
        return
    rust = list(sources())
    extras = subprocess.check_output(['git', 'ls-files', 'index.html', 'crates/*.js'], text=True)
    issues = list(findings(rust + [(Path(p), Path(p).read_text()) for p in extras.splitlines()]))
    for issue in issues:
        print(issue)
    print(f'Policy check: {len(issues)} violations')
    if options.clones:
        clones(rust)
    if issues:
        sys.exit(1)


if __name__ == '__main__':
    main()
