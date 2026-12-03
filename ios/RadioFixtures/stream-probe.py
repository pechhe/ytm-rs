#!/usr/bin/env python3
"""Build and run the radio networking regressions on macOS with a loopback server."""
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import subprocess
import tempfile
from threading import Thread


FIXTURES = Path(__file__).resolve().parent
ROOT = FIXTURES.parents[1]
SEGMENT = FIXTURES / "test-lc.aac"


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path == "/retry.m3u8":
            self.send_body(200, b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:100\n"
                           b"#EXTINF:4,\n100.aac\n#EXTINF:4,\n101.aac\n#EXTINF:4,\n102.aac\n")
        elif self.path in ("/100.aac", "/101.aac"):
            self.send_body(200, SEGMENT.read_bytes())
        elif self.path == "/102.aac":
            self.send_body(503, b"")
        else:
            self.send_error(404)

    def send_body(self, status, body):
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def main():
    target = Path(os.environ["CARGO_TARGET_DIR"]).resolve()
    with tempfile.TemporaryDirectory(prefix="radio-stream-scratch-", dir="/tmp") as scratch:
        binary = Path(scratch) / "probe"
        subprocess.run(["cargo", "build", "-p", "ytm-core", "--locked"], cwd=ROOT, check=True)
        core = ROOT / "crates/ytm-core/include"
        stream = ROOT / "ios/YtmIOS/Sources/RadioStream.swift"
        subprocess.run(["swiftc", "-I", core, stream, FIXTURES / "StreamProbe.swift",
                        target / "debug/libytm_core.a", "-framework", "CoreFoundation", "-o", binary], check=True)
        with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            thread = Thread(target=server.serve_forever)
            thread.start()
            try:
                subprocess.run([binary, f"http://127.0.0.1:{server.server_port}", SEGMENT], check=True, timeout=20)
            finally:
                server.shutdown()
                thread.join()


if __name__ == "__main__":
    main()
