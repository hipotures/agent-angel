"""Run after cargo build --workspace. Uses a fake systemd scope, no GPU or user services."""
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time
from urllib.request import urlopen


def wait_for(predicate):
    for _ in range(100):
        if predicate():
            return
        time.sleep(0.1)
    raise AssertionError(f"Timed out waiting for {predicate}")


def check(home):
    binaries = Path(__file__).resolve().parents[3] / "target/debug"
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        bind = "127.0.0.1:%d" % sock.getsockname()[1]
    url = "http://" + bind
    env = dict(os.environ, HOME=str(home), PATH=f"{home}:{binaries}:/usr/bin:/bin",
               A2_BIND=bind, A2_HUB_URL=url, A2_AUTO_APPROVE_CIDRS="127.0.0.1/32",
               A2_DB=str(home / "test.db"))
    for name, script in {
        "systemd-run": """echo "${!#}" >> starts
while test -d "$HOME" && ! test -f "release-${!#}"; do sleep .05; done""",
        "systemctl": "exit 1",
    }.items():
        path = home / name
        path.write_text("#!/bin/bash\n" + script + "\n")
        path.chmod(0o700)

    def cli(*args):
        data = subprocess.check_output(["a2", "--json", *args], env=env, cwd=home, timeout=15)
        return json.loads(data)["data"]

    def submit(name, session, queue):
        (home / name).mkdir()
        (home / name / "memo.md").write_text(f"Test {name}")
        return cli("submit", "--session", session, "--name", name, "--session-dir", name,
                   "--memo", "memo.md", "--profile", "cpu-strict", "--no-wake",
                   "--queue", queue, "--", "/bin/echo", name)["state"]

    def healthy():
        try:
            with urlopen(url + "/healthz", timeout=1) as response:
                return response.status == 200
        except OSError:
            return False

    def stop(process):
        process.terminate()
        process.wait(timeout=5)

    hub = subprocess.Popen(["angel-hub"], cwd=home, env=env)
    daemon = None
    starts = home / "starts"
    starts.touch()
    try:
        wait_for(healthy)
        daemon = subprocess.Popen(["a2", "daemon"], cwd=home, env=env)
        wait_for((home / ".local/state/agent-angel/approval").exists)
        assert submit("first", "alpha", "gpu0") == "RUNNING"
        wait_for(lambda: starts.read_text().splitlines() == ["first"])
        assert submit("second", "beta", "gpu0") == "QUEUED"
        assert submit("third", "alpha", "gpu0") == "QUEUED"
        legacy = "session-" + "a" * 32
        assert submit("cancel", legacy, "gpu0") == "QUEUED"
        assert cli("session", "show", legacy)["display_name"] == "cancel · aaaaaaaa"
        assert submit("other", "delta", "gpu1") == "RUNNING"
        wait_for(lambda: cli("session", "show", "alpha")["activity"] == "RUNNING")
        assert cli("session", "show", "beta")["activity"] == "QUEUED"
        cli("stop", "cancel", "--reason", "Duplicate trial")
        wait_for(lambda: cli("status", "cancel")["state"] == "STOPPED")
        cancelled = cli("status", "cancel")
        assert cancelled["started_at"] is None and cancelled["stop_reason"] == "Duplicate trial"
        assert starts.read_text().splitlines() == ["first", "other"]

        # Simulate lost running scopes and restart with two jobs still waiting.
        stop(daemon)
        for name in ("first", "other"):
            (home / f"release-{name}").touch()
        daemon = subprocess.Popen(["a2", "daemon"], cwd=home, env=env)
        wait_for(lambda: cli("status", "second")["state"] == "RUNNING")
        assert cli("session", "show", "delta")["activity"] == "FAILED"
        assert starts.read_text().splitlines() == ["first", "other", "second"]
        (home / "release-second").touch()
        wait_for(lambda: cli("status", "third")["state"] == "RUNNING")
        (home / "release-third").touch()
        wait_for(lambda: cli("session", "show", "alpha")["activity"] == "IDLE")
        assert starts.read_text().splitlines() == ["first", "other", "second", "third"]
        cli("session", "close", "alpha")
        assert cli("session", "show", "alpha")["activity"] == "CLOSED"
    finally:
        for name in ("first", "second", "third", "cancel", "other"):
            (home / f"release-{name}").touch()
        if daemon:
            stop(daemon)
        stop(hub)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        check(Path(directory))
