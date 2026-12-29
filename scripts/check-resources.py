#!/usr/bin/env python3
"""Reject unowned resource registrations in SP42's browser and server adapters."""
from pathlib import Path
import re
import subprocess
import sys

PAIRS = [
    (r'add_event_listener_with_callback\(', 'remove_event_listener_with_callback('),
    (r'\.set_on(message|error|close)\(Some\(', '.set_on{}(None)'),
    (r'\b(?:Intersection|Resize|Mutation)Observer::new\(', '.disconnect()'),
    (r'create_object_url\w*\(', 'revoke_object_url('),
    (r'request_animation_frame\(', 'cancel_animation_frame('),
    (r'set_interval_with_callback', 'clear_interval_with_handle('),
    (r'\bnew (?:Intersection|Resize|Mutation)Observer\(', '.disconnect()'),
    (r'\bURL\.createObjectURL\(', 'URL.revokeObjectURL('),
    (r'\brequestAnimationFrame\(', 'cancelAnimationFrame('),
    (r'\bsetInterval\(', 'clearInterval('),
    (r'\bnew BroadcastChannel\(', '.close()'),
]
RULES = [
    (r'\.forget\(\)', 'keep a scoped owner'),
    (r'\.pipe\(', 'use an error-propagating pipeline'),
    (r'(?m)^\s*tokio::spawn\(', 'own and retire the task'),
    (r'RunEvent::ExitRequested\s*\{[^}]*\}\s*\|', 'exit request can still be cancelled'),
]


def findings(path, source):
    def line(match):
        return 1 + source.count('\n', 0, match.start())

    for pattern, message in RULES:
        for match in re.finditer(pattern, source):
            yield line(match), message
    for pattern, release in PAIRS:
        for match in re.finditer(pattern, source):
            cleanup = release.format(*match.groups())
            if cleanup not in source:
                yield line(match), f'missing {cleanup}'
    for match in re.finditer(r'\.addEventListener\(\s*["\x27]([^"\x27]+)["\x27]', source):
        registration = source[match.end():].split('.addEventListener(', 1)[0]
        if re.search(r',\s*\{\s*once:\s*true\s*\}\s*\)', registration):
            continue
        # The worker owns its global listeners for the entire worker lifetime.
        if path.name != 'sw.js' and not re.search(
            r'\.removeEventListener\(\s*["\x27]' + re.escape(match[1]) + r'["\x27]', source
        ):
            yield line(match), f'unpaired {match[1]} listener'
    if 'sp42-server' in path.parts:
        if path.name == 'review_routes.rs' and 'notify.notified()' in source:
            if 'shutdown.listen()' not in source:
                yield 1 + source[:source.find('notify.notified()')].count('\n'), 'review long poll blocks shutdown'
        for match in re.finditer(r'axum::serve\(', source):
            if path.name == 'main.rs' and '.with_graceful_shutdown(' not in source:
                yield line(match), 'server lacks a graceful drain'
        if path.name == 'main.rs' and 'handle_socket(' in source:
            if '.disconnect_client(' in source:
                yield source[:source.find('.disconnect_client(')].count('\n') + 1, 'disconnect must survive cancellation'
    if path.name == 'runtime.rs':
        for match in re.finditer(r'impl Drop for Browser(?:EventSource|WebSocket) \{', source):
            yield line(match), 'cleanup belongs to a shared lease'


def main():
    if '--self-test' in sys.argv:
        for bad in ['stream.pipe(out)', 'x.add_event_listener_with_callback("load", f)',
                    'new ResizeObserver(f)', 'URL.createObjectURL(blob)', 'callback.forget()',
                    'x.set_onerror(Some(&cb));', 'window.addEventListener("scroll", f)']:
            assert list(findings(Path('view.rs'), bad)), bad
        ok = 'x.set_onerror(Some(&cb)); x.set_onerror(None);'
        assert not list(findings(Path('adapter.rs'), ok))
        assert not list(findings(Path('index.html'), 'x.addEventListener("load", f, {once: true})'))
        assert list(findings(Path('sp42-server/src/main.rs'), 'axum::serve(listener, app)'))
        print('Resource self-test passed')
        return
    files = subprocess.check_output(['git', 'ls-files', 'crates/*/src/*.rs', 'crates/*.js', 'index.html'], text=True)
    total = 0
    for path in map(Path, files.splitlines()):
        for line, issue in findings(path, path.read_text()):
            print(f'{path}:{line} {issue}')
            total += 1
    print(f'Resource check: {total} violations')
    sys.exit(int(total != 0))


if __name__ == '__main__':
    main()
