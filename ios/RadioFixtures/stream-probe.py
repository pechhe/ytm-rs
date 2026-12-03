#!/usr/bin/env python3
"""Build and run the radio networking regressions on macOS with a loopback server."""
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from queue import Queue
import subprocess
import tempfile
from threading import Thread


FIXTURES = Path(__file__).resolve().parent
ROOT = FIXTURES.parents[1]
SEGMENT = FIXTURES / "test-lc.aac"
REPLACEMENT = FIXTURES / "test-he.aac"


class Handler(BaseHTTPRequestHandler):
    canceled = Queue()
    master_reads = 0
    redirect_reads = 0
    reconnect_reads = {"/failover.m3u8": 0, "/slide.m3u8": 0}

    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path == "/switch.m3u8":
            Handler.master_reads += 1
            variant = "retry.m3u8" if Handler.master_reads == 1 else "replacement.m3u8"
            self.send_body(200, f"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=96000\n{variant}\n".encode())
        elif self.path == "/rotating.m3u8":
            Handler.redirect_reads += 1
            self.send_response(302)
            self.send_header("Location", f"/rotating/media.m3u8?token={Handler.redirect_reads}")
            self.send_header("Content-Length", "0")
            self.end_headers()
        elif self.path in ("/rotating/media.m3u8?token=1", "/rotating/media.m3u8?token=2"):
            playlist = (b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:100\n"
                        b"#EXTINF:4,\n100.aac\n#EXTINF:4,\n101.aac\n#EXTINF:4,\n102.aac\n")
            if self.path.endswith("token=2"):
                playlist += b"#EXT-X-ENDLIST\n"
            self.send_body(200, playlist)
        elif self.path in ("/rotating/100.aac", "/rotating/101.aac", "/rotating/102.aac"):
            self.send_body(200, SEGMENT.read_bytes())
        elif self.path in Handler.reconnect_reads:
            Handler.reconnect_reads[self.path] += 1
            if Handler.reconnect_reads[self.path] == 1:
                self.send_playlist(100, 102)
            elif self.path == "/failover.m3u8":
                self.send_playlist(9, 12, ended=True)
            else:
                self.send_playlist(105, 108, ended=True)
        elif self.path == "/replacement.m3u8":
            self.send_playlist(9, 12, ended=True)
        elif self.path == "/retry.m3u8":
            self.send_playlist(100, 102)
        elif self.path in ("/100.aac", "/101.aac", "/105.aac", "/106.aac", "/107.aac", "/108.aac"):
            self.send_body(200, SEGMENT.read_bytes())
        elif self.path in ("/10.aac", "/11.aac", "/12.aac"):
            self.send_body(200, REPLACEMENT.read_bytes())
        elif self.path == "/102.aac":
            self.send_body(503, b"")
        elif self.path in ("/large-segment.m3u8", "/declared-segment.m3u8"):
            segment_path = self.path.removesuffix(".m3u8") + ".aac"
            self.send_body(200, f"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\n{segment_path}\n".encode())
        elif self.path in ("/large-playlist.m3u8", "/declared-playlist.m3u8", "/large-segment.aac", "/declared-segment.aac"):
            self.send_oversized(8 << 20 if self.path.endswith(".aac") else 1 << 20)
        else:
            self.send_error(404)

    def send_playlist(self, first, last, *, ended=False):
        playlist = f"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:{first}\n"
        playlist += "".join(f"#EXTINF:4,\n{sequence}.aac\n" for sequence in range(first, last + 1))
        if ended:
            playlist += "#EXT-X-ENDLIST\n"
        self.send_body(200, playlist.encode())

    def send_oversized(self, limit):
        self.send_response(200)
        declared = self.path.startswith("/declared-")
        if declared:
            self.send_header("Content-Length", str(limit + 1))
        self.end_headers()
        try:
            # Never finish the response. With a declared length, send only a
            # small prefix; otherwise send past the cap and wait for cancellation.
            piece = b"#" * (64 << 10)
            for _ in range(1 if declared else limit // len(piece) + 2):
                self.wfile.write(piece)
            self.connection.settimeout(4)
            stopped = self.connection.recv(1) == b""
        except (BrokenPipeError, ConnectionResetError):
            stopped = True
        except TimeoutError:
            stopped = False
        self.canceled.put((self.path, stopped))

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
        sources = ROOT / "ios/YtmIOS/Sources"
        subprocess.run(["swiftc", "-I", core, sources / "RadioStream.swift", sources / "RadioDecoder.swift",
                        FIXTURES / "StreamProbe.swift",
                        target / "debug/libytm_core.a", "-framework", "CoreFoundation", "-o", binary], check=True)
        with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            thread = Thread(target=server.serve_forever)
            thread.start()
            try:
                subprocess.run([binary, f"http://127.0.0.1:{server.server_port}", SEGMENT, REPLACEMENT], check=True, timeout=20)
                for _ in range(4):
                    path, stopped = Handler.canceled.get(timeout=5)
                    assert stopped, f"Client waited for EOF: {path}"
                print("PASS: client closed oversized responses without waiting for EOF")
            finally:
                server.shutdown()
                thread.join()


if __name__ == "__main__":
    main()
