"""Opt-in contention and recovery check with a real HEALIX daemon and mock model.

    cargo build --locked --release -p healix
    python3 scripts/continuous-operation.py target/release/healix
    python3 scripts/continuous-operation.py target/release/healix --seconds 86400
    python3 scripts/continuous-operation.py target/release/healix --locks 3

Requires Python 3.10+ with SQLite. No credentials or pre-existing daemon needed.
The default cycle holds a separate SQLite write transaction for 30 and 60
seconds in turn. --seconds repeats whole cycles for at least this duration.
Latency includes starting a fresh CLI process. The per-round p95 limit is
500 ms for BOTH probes. A timeout, a lost response or duplicate work fails
the check. After a lock over 30 seconds an explicit stop with an explanation is allowed
only if new work on the same session still succeeds. Watch rss_mb and, with
optional psutil installed, descriptors/handles across rounds for growth.
All test data and daemon logs are temporary. Only summaries go to stdout.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import json
import math
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import time


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def wait(check, seconds, reason):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = check()
        if value:
            return value
        time.sleep(0.05)
    raise RuntimeError(reason)


def resources(pid):
    try:
        import psutil
    except ImportError:
        return {}
    p = psutil.Process(pid)
    if hasattr(p, "num_fds"):
        return {"descriptors": p.num_fds()}
    if hasattr(p, "num_handles"):
        return {"handles": p.num_handles()}
    return {}


def summarize(samples):
    require(samples, "no observations during lock")
    ordered = sorted(samples)
    return {f"p{q}_ms": round(ordered[math.ceil(len(samples) * q / 100) - 1], 2)
            for q in (50, 95, 100)} | {"samples": len(samples)}


def exercise(cli, db, daemon, gate, args):
    def alive():
        require(daemon.poll() is None, "daemon exited")
        data = cli("daemon", "status", "--alive")
        require(data["running"] and data["pid"] == daemon.pid, "daemon changed")

    sessions = [cli("session", "create", name)["id"] for name in ("active", "other")]
    session = sessions[0]

    def listing():
        seen = {s["id"] for s in cli("session", "list")}
        require(seen == set(sessions), "session list changed during lock")

    def sample(probe, until):
        times = []
        while time.monotonic() < until:
            start = time.monotonic()
            probe()
            times.append((time.monotonic() - start) * 1000)
            time.sleep(0.2)
        return summarize(times)

    def task_state(task):
        row = db.execute("SELECT state, result, error FROM agent_tasks WHERE id=?", (task,)).fetchone()
        require(row, "accepted task disappeared")
        return row

    def requests():
        return db.execute("SELECT coalesce(sum(requests),0) FROM usage_daily WHERE session_id=?",
                          (session,)).fetchone()[0]

    def run_round(number, hold):
        before = requests()
        gate.unlink(missing_ok=True)
        prompt = f"wait {number}"
        task = cli("run", "--background", "--session", session, prompt)["id"]
        wait(lambda: db.execute(
            "SELECT 1 FROM agent_tasks WHERE id=? AND started=1 AND state='running'",
            (task,)).fetchone(), 15, "task did not start")
        # Give the mock time to reach its file gate. The reply becomes
        # available only once a different connection has taken the writer.
        time.sleep(0.25)
        require(task_state(task)[0] == "running", "mock did not wait for the gate")
        with ThreadPoolExecutor(max_workers=2) as pool:
            db.execute("BEGIN IMMEDIATE")
            try:
                until = time.monotonic() + hold
                gate.touch()
                probes = {name: pool.submit(sample, probe, until)
                          for name, probe in (("alive", alive), ("list", listing))}
                time.sleep(max(0, until - time.monotonic()))
            finally:
                # Never let a slow probe extend the lock it is measuring.
                db.rollback()
            stats = {name: f.result() for name, f in probes.items()}

        def terminal():
            row = task_state(task)
            return row if row[0] in ("completed", "failed", "interrupted") else None

        state, result, error = wait(terminal, 45, "task still pending after unlock")
        attempt, recoveries = db.execute(
            "SELECT attempt, recoveries FROM agent_tasks WHERE id=?", (task,)).fetchone()
        if hold <= 30:
            require(state == "completed", f"answer lost during {hold}s lock: {state} {error}")
            require((attempt, recoveries) == (1, 0), "task restarted after contention")
            require(requests() == before + 1, "missing or duplicate usage")
        if state == "completed":
            require(result == "gate opened", "incorrect answer after unlock")
        else:
            require(hold >= 10 and error, f"unexpected {state}: {error}")
        resumed = cli("run", "--session", session, f"recover {number}")
        require(resumed["state"] == "completed" and resumed["result"] == "recovered"
                and resumed["session"] == session, "same-session recovery failed")
        for text in (prompt, f"recover {number}"):
            count = db.execute("SELECT count(*) FROM agent_tasks WHERE session_id=? AND prompt=?",
                               (session, text)).fetchone()[0]
            require(count == 1, "lost or duplicate task")
        replies = db.execute(
            "SELECT count(*) FROM session_events WHERE task_id=? AND kind='message.assistant'",
            (task,)).fetchone()[0]
        require(replies <= 1, "duplicate response")
        if state == "completed":
            require(replies == 1, "completed answer missing from the event log")
        status = cli("daemon", "status")
        alive()
        print(json.dumps({"round": number, "lock_seconds": hold, **stats,
                          "task": state, "attempt": attempt, "recoveries": recoveries, "reason": (error or "")[:200],
                          "recovery": "completed", **resources(daemon.pid),
                          "rss_mb": status["resources"]["daemon"]["rss_mb"]}), flush=True)
        for name, s in stats.items():
            require(s["p95_ms"] <= 500, f"{name} exceeded 500 ms p95 during lock")

    end = time.monotonic() + args.seconds
    number = 0
    while True:
        for duration in args.locks:
            number += 1
            run_round(number, duration)
        if time.monotonic() >= end:
            break
    require(db.execute("PRAGMA quick_check").fetchall() == [("ok",)], "database integrity failure")


def run(root, args):
    home = root / "home"
    config = home / "config"
    config.mkdir(parents=True)
    script = root / "mock.json"
    script.write_text(json.dumps([
        {"system": "You name conversations", "text": "Mock session"},
        {"when": "wait ", "until": "ready", "text": "gate opened"},
        {"when": "recover ", "text": "recovered"},
    ]), encoding="utf-8")
    provider = {"kind": "mock", "models": ["mock"], "script": str(script)}
    settings = {"model": {"provider": "mock", "name": "mock"},
                "providers": {"mock": provider}, "agent": {"auto_title": False}}
    (config / "settings.json").write_text(json.dumps({"healix": settings}), encoding="utf-8")
    env = {k: os.environ[k] for k in ("PATH", "LANG", "SYSTEMROOT", "WINDIR") if k in os.environ}
    env.update({k: str(root) for k in ("HOME", "USERPROFILE", "TMPDIR", "TMP", "TEMP")})
    command = [str(args.binary.resolve(strict=True)), "--home", str(home), "--json"]
    options = dict(cwd=root, env=env, stdin=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def cli(*words):
        out = subprocess.run(command + list(words), **options, stdout=subprocess.PIPE, timeout=30)
        require(out.returncode == 0, f"{words[:2]} exited {out.returncode}: {out.stdout[:300]!r}")
        return json.loads(out.stdout)

    daemon = subprocess.Popen(command + ["daemon", "run"], **options, stdout=subprocess.DEVNULL)
    try:
        def started():
            require(daemon.poll() is None, "daemon startup failed")
            try:
                return cli("daemon", "status", "--alive")["pid"] == daemon.pid
            except RuntimeError:
                return False

        wait(started, 15, "daemon unavailable")
        with closing(sqlite3.connect(home / "data" / "healix.db", isolation_level=None)) as db:
            require(db.execute("PRAGMA journal_mode").fetchone() == ("wal",), "WAL required")
            exercise(cli, db, daemon, root / "ready", args)
    finally:
        if daemon.poll() is None:
            daemon.terminate()
            try:
                daemon.wait(timeout=10)
            except subprocess.TimeoutExpired:
                daemon.kill()
                daemon.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--locks", type=int, nargs="+", default=[30, 60])
    parser.add_argument("--seconds", type=int, default=0)
    args = parser.parse_args()
    if min(args.locks) < 1 or args.seconds < 0:
        parser.error("lock duration must be positive and seconds non-negative")
    with tempfile.TemporaryDirectory(prefix="hx-soak-") as directory:
        run(Path(directory).resolve(), args)
