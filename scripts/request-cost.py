"""Replay 20 local tool schedules with individual or grouped requests.

python3 scripts/request-cost.py target/debug/healix

The loopback fixture chooses the grouping. This measures HTTP calls and
runtime behavior under two schedules, not whether a model follows advice.
No external provider, API key, real prompt or command execution is needed.
"""
import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import math
from pathlib import Path
import re
import statistics
import subprocess
import tempfile
import threading
import time


def schedule(case, grouped, marker):
    def group(*calls):
        return [list(calls)] if grouped else [[call] for call in calls]

    def read(name):
        return "read", {"path": name}

    def write(name):
        return "write", {"path": name, "content": marker}

    def update(status):
        return "task_update", {"id": "STEP", "status": status}

    if case == "answer":
        return []
    if case == "search":
        return group(("glob", {"pattern": "*.txt"}), ("grep", {"pattern": marker}))
    if case == "edit":
        return [[write("a.txt")], [write("b.txt")]] + group(read("a.txt"), read("b.txt"))
    if case == "repair":
        # A failing expectation, then a fix, then a separate check.
        return group(read("expect.txt"), read("actual.txt")) + [
            [("edit", {"path": "actual.txt", "old": "mismatch", "new": marker})],
            [read("actual.txt")],
        ]
    return [[("task_create", {"title": "Check both files"})]] + group(
        update("in_progress"), read("expect.txt"), read("actual.txt")
    ) + [[update("completed")]]


def run(binary, case, grouped, seed):
    marker = f"sample{seed}"
    prompt = {
        "answer": f"Answer with the word finished for example {seed}.",
        "search": f"List text files and locate {marker}.",
        "edit": f"Write {marker} to a.txt and b.txt. Verify both files.",
        "repair": f"Check actual.txt against expect.txt for {marker}, repair the mismatch, then check again.",
        "unattended": f"Record a step, check both text files for {marker}, and complete the step.",
    }[case]
    plan = schedule(case, grouped, marker)
    requests, replies = 0, {}
    checks = 0
    step = None
    prefixes = []

    class Endpoint(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            nonlocal requests, checks, step
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            messages = body["messages"]
            prefixes.append((messages[0], body["tools"]))
            for item in messages:
                if item["role"] == "tool":
                    replies[item["tool_call_id"]] = item["content"]
                    found = re.search("task_[a-zA-Z0-9]+", item["content"])
                    if found:
                        step = found.group(0)
            if "Compare what was asked for with what is done" in messages[-1]["content"]:
                checks += 1
            calls = []
            for i, (name, args) in enumerate(plan[requests] if requests < len(plan) else []):
                if args.get("id") == "STEP":
                    assert step
                    args = dict(args, id=step)
                calls.append({"id": f"c{requests}_{i}", "type": "function",
                              "function": {"name": name, "arguments": json.dumps(args)}})
            requests += 1
            message = {"role": "assistant", "content": "" if calls else "finished"}
            if calls:
                message["tool_calls"] = calls
            result = json.dumps({"choices": [{"message": message, "finish_reason": "tool_calls" if calls else "stop"}]}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(result)))
            self.end_headers()
            self.wfile.write(result)

    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Endpoint) as server:
        threading.Thread(target=server.serve_forever, kwargs={"poll_interval": .01}, daemon=True).start()
        home, work = Path(tmp) / "home", Path(tmp) / "work"
        work.mkdir()
        (work / "expect.txt").write_text(marker)
        (work / "actual.txt").write_text("mismatch" if case == "repair" else marker)
        (home / "config").mkdir(parents=True)
        provider = {"kind": "openai_compatible", "base_url": f"http://127.0.0.1:{server.server_port}/v1",
                    "models": ["local"], "supports_streaming": False, "max_retries": 0}
        settings = {"model": "mock/local", "healix": {
            "providers": {"mock": provider}, "policy": {"profile": "autonomous"},
            "agent": {"auto_title": False}, "updates": {"mode": "off"},
        }}
        (home / "config/settings.json").write_text(json.dumps(settings))
        env = {"HOME": tmp, "HEALIX_HOME": str(home), "PATH": "/usr/bin:/bin",
               "LANG": "C.UTF-8", "DISABLE_AUTOUPDATER": "1"}
        start = time.monotonic()
        try:
            done = subprocess.run([binary, "--standalone", "run", "--permission", "autonomous", prompt],
                                  stdin=subprocess.DEVNULL, capture_output=True, cwd=work, env=env, timeout=30)
            elapsed = (time.monotonic() - start) * 1000
        finally:
            server.shutdown()
        assert done.returncode == 0 and b"finished" in done.stdout, (case, done.returncode)
        assert checks == int(case == "unattended") and requests == len(plan) + 1 + checks
        assert all(prefix == prefixes[0] for prefix in prefixes)
        assert len(replies) == sum(map(len, plan))
        for i, batch in enumerate(plan):
            for j, (name, args) in enumerate(batch):
                reply = replies[f"c{i}_{j}"]
                if name == "read":
                    before_fix = case == "repair" and i < len(plan) - 1 and args["path"] == "actual.txt"
                    assert ("mismatch" if before_fix else marker) in reply
                if name in ("grep", "glob"):
                    assert "expect.txt" in reply
                if name == "task_update":
                    assert "Updated." in reply
        if case == "edit":
            assert all((work / file).read_text() == marker for file in ("a.txt", "b.txt"))
        if case == "repair":
            assert (work / "actual.txt").read_text() == marker
        return requests, checks, elapsed


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    binary = parser.parse_args().binary.resolve()
    results = {False: [], True: []}
    for case in ["answer", "search", "edit", "repair", "unattended"]:
        for seed in range(4):
            for group in (bool(seed % 2), not seed % 2):
                results[group].append(run(binary, case, group, seed))
    for grouped, rows in results.items():
        calls, checks, ms = zip(*rows)
        print(json.dumps(dict(grouped=grouped, passed=len(rows), http=sum(calls), checks=sum(checks),
                              p50_ms=round(statistics.median(ms), 2),
                              p95_ms=round(sorted(ms)[math.ceil(.95 * len(ms)) - 1], 2))))
