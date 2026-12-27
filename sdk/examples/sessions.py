"""Read-only example for an existing daemon. Uses only the standard library."""
import json
import os
import subprocess

command = [os.environ.get("HEALIX_BIN", "healix"), "bridge", "--stdio"]
with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                      stderr=subprocess.DEVNULL) as child:
    def receive():
        line = child.stdout.readline(16 * 1024 * 1024)
        if not line.endswith(b"\n"):
            raise RuntimeError("invalid frame or missing daemon")
        return json.loads(line)

    def call(number, method, params):
        frame = dict(jsonrpc="2.0", id=number, method=method, params=params)
        child.stdin.write(json.dumps(frame).encode() + b"\n")
        child.stdin.flush()
        response = receive()
        if response.get("id") != number or "error" in response:
            raise RuntimeError("request rejected")
        return response["result"]

    try:
        ready = receive()
        if "error" in ready or "healix-bridge" not in ready:
            raise RuntimeError("daemon unavailable")
        hello = call(1, "hello", dict(protocol=1, protocol_min=1, role="observer"))
        if hello["protocol"] != 1 or "sessions" not in hello["capabilities"]:
            raise RuntimeError("incompatible server")
        print(json.dumps([s["id"] for s in call(2, "session.list", {})]))
    finally:
        child.stdin.close()
        try:
            child.wait(5)
        except subprocess.TimeoutExpired:
            child.kill()
