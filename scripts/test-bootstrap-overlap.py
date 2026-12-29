#!/usr/bin/env python3
"""Prove the production Wasm starts all diagnostics before any can finish."""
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

    def do_GET(self):
        path = urlsplit(self.path).path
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
        server.release = False
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        try:
            with subprocess.Popen([chrome, '--headless', '--disable-background-networking',
                                   '--no-first-run', '--no-proxy-server', f'--user-data-dir={profile}',
                                   f'http://127.0.0.1:{server.server_port}/']) as browser:
                try:
                    with server.arrivals:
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
