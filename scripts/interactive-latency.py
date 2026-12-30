"""Measure a local HEALIX release in a Linux pseudo-terminal (requires pexpect).

python3 scripts/interactive-latency.py target/release/healix --turns 100
No provider credentials or user configuration are used.
"""

import argparse
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import math
from pathlib import Path
import statistics
import tempfile
import threading
import time

import pexpect


def percentile(samples):
    return round(sorted(samples)[math.ceil(len(samples) * .95) - 1], 2)


def measure(binary, turns, delay, locked):
    received, sent = [], []
    clock = time.monotonic

    class Endpoint(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            self.rfile.read(int(self.headers["Content-Length"]))
            n = len(received)
            received.append(clock())
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            time.sleep(delay)
            sent.append(clock())
            for text, reason in [(f"FIRST{n:05d}", None), (f" LAST{n:05d}", "stop")]:
                choice = {"index": 0, "delta": {"content": text}, "finish_reason": reason}
                self.wfile.write(b"data: " + json.dumps({"choices": [choice]}).encode() + b"\n\n")
                self.wfile.flush()
                if reason is None:
                    time.sleep(.5)
            self.wfile.write(b"data: [DONE]\n\n")

    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Endpoint) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        home = Path(tmp) / "home"
        work = Path(tmp) / "work"
        work.mkdir()
        (home / "config").mkdir(parents=True)
        provider = {
            "kind": "openai_compatible", "base_url": f"http://127.0.0.1:{server.server_port}/v1",
            "models": ["local"], "supports_streaming": True, "max_retries": 0,
        }
        settings = {"model": "mock/local", "healix": {
            "providers": {"mock": provider}, "agent": {"auto_title": False}, "updates": {"mode": "off"},
        }}
        (home / "config/settings.json").write_text(json.dumps(settings))
        env = {"HOME": tmp, "HEALIX_HOME": str(home), "TERM": "xterm-256color",
               "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "DISABLE_AUTOUPDATER": "1"}
        submit, display = [], []
        with pexpect.spawn(str(binary), ["--standalone"], cwd=str(work), env=env,
                           timeout=15, dimensions=(30, 106)) as terminal:
            terminal.expect_exact(b"asks before changes")
            terminal.delaybeforesend = 0
            lock = None
            try:
                for n in range(turns + 1):
                    time.sleep(.15)
                    if locked and n == 1:
                        lock = next(home.rglob("history.lock")).open("r+")
                        fcntl.flock(lock, fcntl.LOCK_EX)
                    terminal.send(f"prompt{n}".encode())
                    time.sleep(.05)
                    start = clock()
                    terminal.send(b"\r")
                    terminal.expect_exact(f"FIRST{n:05d}".encode())
                    first = clock()
                    terminal.expect_exact(f"LAST{n:05d}".encode())
                    if len(received) != n + 1:
                        raise RuntimeError("unexpected model request count")
                    if n:
                        submit.append((received[n] - start) * 1000)
                        display.append((first - sent[n]) * 1000)
            finally:
                if lock:
                    lock.close()
                server.shutdown()
        print(json.dumps({"turns": turns, "first_delay_ms": delay * 1000, "lock": locked,
                          "submit_p50_ms": round(statistics.median(submit), 2), "submit_p95_ms": percentile(submit),
                          "display_p50_ms": round(statistics.median(display), 2), "display_p95_ms": percentile(display)}),
              flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--turns", type=int, default=100)
    args = parser.parse_args()
    if args.turns < 1:
        parser.error("--turns must be positive")
    for case in [(.015, False), (.150, False), (.150, True)]:
        measure(args.binary.resolve(), args.turns, *case)
