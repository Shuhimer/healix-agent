"""Exercise real foreground job control and fenced code in a disposable Unix PTY.

Run python3 scripts/terminal-workflow.py /absolute/path/to/healix with pexpect.
Append suspend for a native binary, or npm for an npm-installed launcher.
"""
import json
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile
import time

import pexpect


def check_npm_job(group, stopped, env):
    # Bash knows the launcher only. Both it and the native client
    # should be in this job, stopped together or running together.
    ps = subprocess.check_output(["ps", "-axo", "pid=,ppid=,pgid=,stat="], env=env)
    job = [s.split() for s in ps.splitlines() if s.split()[2] == group]
    assert any(p == group and (b"T" in state) == stopped for p, _, _, state in job), job
    assert any(pp == group and (b"T" in state) == stopped for _, pp, _, state in job), job


def check(binary, suspend, npm):
    with tempfile.TemporaryDirectory() as tmp:
        home = Path(tmp) / "home"
        work = Path(tmp) / "work"
        work.mkdir()
        (home / "config").mkdir(parents=True)
        script = Path(tmp) / "script.json"
        script.write_text(json.dumps([{"when": "", "text": '```rust\nlet n = "word"; // example\n```\nDone'}]))
        settings = {"model": "mock/local", "healix": {
            "providers": {"mock": {"kind": "mock", "models": ["local"], "script": str(script)}},
            "agent": {"auto_title": False}, "updates": {"mode": "off"},
        }}
        (home / "config/settings.json").write_text(json.dumps(settings))
        env = {"HOME": tmp, "HEALIX_HOME": str(home), "TERM": "xterm-256color",
               "PATH": "/usr/bin:/bin", "LANG": "C", "PS1": "shell> ", "DISABLE_AUTOUPDATER": "1"}
        if npm:
            env["PATH"] = str(Path(shutil.which("node")).parent) + ":" + env["PATH"]
        daemon = subprocess.Popen([binary, "daemon", "run"], env=env, cwd=work, stdin=subprocess.DEVNULL)
        try:
            for _ in range(100):
                status = subprocess.run([binary, "daemon", "status"], cwd=work, env=env,
                                        stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
                if status.returncode == 0 and b"running" in status.stdout.lower():
                    break
                time.sleep(.05)
            if suspend:
                # With no interactive parent, a stop would strand both the
                # session leader and its client. Input must remain available.
                separate = Path(tmp) / "login"
                separate.mkdir()
                with pexpect.spawn(str(binary), cwd=str(separate), env=env, timeout=10) as login:
                    login.expect_exact(b"asks before changes")
                    login.sendcontrol("z")
                    login.send(b"no parent")
                    login.expect_exact(b"no parent")
            with pexpect.spawn("/bin/bash", ["--norc", "--noprofile", "-i"], cwd=str(work),
                               env=env, timeout=10, dimensions=(30, 106)) as term:
                term.expect_exact(b"shell> ")
                term.sendline(shlex.quote(str(binary)).encode())
                term.expect_exact(b"asks before changes")
                if suspend:
                    term.send(b"unsent draft")
                    term.expect_exact(b"unsent draft")
                    for i in range(20):
                        term.sendcontrol("z")
                        term.expect_exact(b"Stopped")
                        term.expect_exact(b"shell> ")
                        term.sendline(b"jobs -l")
                        term.expect(rb"\]\+?\s+(\d+)\s+(?:Stopped|Suspended \(signal\): 17)")
                        group = term.match.group(1)
                        term.expect_exact(b"shell> ")
                        if npm:
                            check_npm_job(group, True, env)
                        term.sendline(b"stty -a")
                        term.expect_exact(b"shell> ")
                        assert b"-icanon" not in term.before
                        term.setwinsize(25+i%2, 80+i)
                        term.sendline(b"fg")
                        term.expect_exact(b"unsent draft")
                        if npm:
                            check_npm_job(group, False, env)
                else:
                    term.send(b"example")
                    time.sleep(.15)
                    term.send(b"\r")
                    term.expect_exact(b"Done")
                    assert b'let\x1b[0m' in term.before and b'"word"\x1b[0m' in term.before, term.before[-500:]
        finally:
            daemon.terminate()
            daemon.wait(timeout=10)


if __name__ == "__main__":
    check(Path(sys.argv[1]).absolute(), sys.argv[2:] in (["suspend"], ["npm"]), sys.argv[2:] == ["npm"])
