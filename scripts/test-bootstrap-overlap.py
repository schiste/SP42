#!/usr/bin/env python3
"""Exercise bootstrap overlap, report rendering and service worker isolation in Chrome."""
import json
import shutil
import subprocess
import sys
import tempfile
import threading
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit

DIST = Path('target/dist/sp42-app')
READS = {'/dev/auth/bootstrap/status', '/coordination/rooms', '/debug/runtime', '/debug/summary'}


class Fixture(SimpleHTTPRequestHandler):
    def __init__(self, *args):
        super().__init__(*args, directory=str(DIST))

    def log_message(self, fmt, *args):
        return

    def reply(self, body, mime='application/json'):
        self.send_response(200)
        self.send_header('Content-Type', mime)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        path = urlsplit(self.path).path
        if not (self.server.render or self.server.cache):
            return self.send_error(404)
        body = self.rfile.read(min(int(self.headers.get('Content-Length', '0')), 4096))
        if path in ('/render-failed', '/render-passed', '/fixture-failed', '/fixture-passed'):
            with self.server.arrivals:
                if path.endswith('-failed'):
                    self.server.failure = body.decode('utf-8', 'replace') or 'Browser error'
                self.server.complete = True
                self.server.arrivals.notify_all()
            return self.reply(b'{}')
        if self.server.render and path == '/auth/logout':
            with self.server.arrivals:
                self.server.logouts += 1
            return self.reply(b'{}')
        if path != '/dev/citation/verify-page':
            return self.send_error(404)
        findings = [
            dict(kind='citation_verdict', verdict='supported' if i == 102 else 'not_supported',
                 agreement=dict(panel_size=3, winner_votes=3), claim=f'Claim number {i}.',
                 provenance=dict(url='https://example.org/a', content_hash='hash', fetched_at=0, http_status=200),
                 grounding=dict(kind='source_fetched', source_hash='hash'), use_site_ordinal=i,
                 ref_id=f'cite_note-{i}', source_excerpt=f'Evidence {i}.', schema_version=1)
            for i in range(1, 103)
        ]
        stats = dict(refs_seen=102, use_sites_verified=102, skipped=0, extraction_failures=0,
                     supported=1, partial=0, not_supported=101, source_unavailable=0,
                     source_unavailable_unreachable=0, source_unavailable_unusable=0)
        report = dict(wiki_id='frwiki', rev_id=124, title='Fixture article', findings=findings,
                      skipped=[], extraction_failures=[], stats=stats)
        self.reply(json.dumps(report).encode())

    def do_GET(self):
        path = urlsplit(self.path).path
        if self.server.cache:
            cookie = self.headers.get('Cookie', 'public').encode()
            if path == '/worker-test':
                return self.reply(b'<script src="/worker-test.js"></script>', 'text/html')
            if path == '/worker-test.js':
                return self.reply(Path(__file__).with_name('test-worker-cache.js').read_bytes(), 'text/javascript')
            if path in ('/operator/live/enwiki', '/runtime-config.js', '/icons/user.svg') or self.path.startswith('/?'):
                return self.reply(cookie, 'text/plain')
            if path == '/sp42-app-0123456789abcdef.js':
                return self.reply(cookie, 'text/javascript')
        if self.server.render and path == '/runtime-config.js':
            return self.reply(Path(__file__).with_name('test-report-render.js').read_bytes(), 'text/javascript')
        if self.server.render and path == '/auth/session':
            session = dict(authenticated=not self.server.logouts, oauth_client_ready=True,
                           local_token_available=False, scopes=[])
            if session['authenticated']:
                identity = 'Second' if 'restored=yes' in self.headers.get('Cookie', '') else 'First'
                session.update(username=identity, csrf_token='test-' + identity)
            return self.reply(json.dumps(session).encode())
        if path in READS:
            with self.server.arrivals:
                self.server.started.append(path)
                self.server.arrivals.notify_all()
                self.server.arrivals.wait_for(lambda: self.server.release)
        elif path == '/' or (DIST / path.lstrip('/')).is_file():
            return super().do_GET()
        self.send_response(503, 'fixture')
        self.send_header('Content-Length', '0')
        self.end_headers()
        if path in READS:
            with self.server.arrivals:
                self.server.finished.add(path)
                self.server.arrivals.notify_all()


def main():
    chrome = shutil.which('google-chrome') or shutil.which('chromium')
    if not chrome or not (DIST / 'index.html').is_file():
        sys.exit('Build the release bundle and install Chrome or Chromium before running')
    with ThreadingHTTPServer(('127.0.0.1', 0), Fixture) as server, tempfile.TemporaryDirectory() as profile:
        server.arrivals = threading.Condition()
        server.started = []
        server.finished = set()
        server.render = '--render' in sys.argv
        server.logouts = 0
        server.cache = '--cache' in sys.argv
        start = 'worker-test' if server.cache else ''
        server.complete = False
        server.failure = None
        server.release = server.render or server.cache
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        try:
            with subprocess.Popen([chrome, '--headless', '--disable-background-networking',
                                   '--no-first-run', '--no-proxy-server', f'--user-data-dir={profile}',
                                   f'http://127.0.0.1:{server.server_port}/{start}']) as browser:
                try:
                    with server.arrivals:
                        if server.render or server.cache:
                            if not server.arrivals.wait_for(lambda: server.complete, 45):
                                sys.exit('Chrome fixture timed out')
                            if server.failure:
                                sys.exit(server.failure)
                            if server.cache:
                                print('Chrome retained only public shell assets across two authenticated identities')
                            else:
                                if server.logouts != 1:
                                    sys.exit(f'Expected one logout, saw {server.logouts}')
                                print('102 findings, bounded render, preserved draft, identity switch and logout passed')
                            return
                        server.arrivals.wait_for(lambda: len(server.started) >= len(READS), 20)
                        if sorted(server.started) != sorted(READS):
                            sys.exit(f'Diagnostics did not overlap exactly once: {server.started}')
                finally:
                    with server.arrivals:
                        server.release = True
                        server.arrivals.notify_all()
                        server.arrivals.wait_for(lambda: server.finished == set(server.started), 3)
                    browser.terminate()
                    try:
                        browser.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        browser.kill()
        finally:
            server.shutdown()
            worker.join()
    print('Four bootstrap network spans overlapped in Chrome')


if __name__ == '__main__':
    main()
