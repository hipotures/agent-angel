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
    env = dict(HOME=str(home), PATH=f"{home}:{binaries}:/usr/bin:/bin",
               A2_BIND=bind, A2_HUB_URL=url, A2_AUTO_APPROVE_CIDRS="127.0.0.1/32",
               A2_DB=str(home / "test.db"))
    for name, script in {
        "systemd-run": r"""if test "${!#}" = --help; then exit 0; fi
if [[ "$*" == *angeld-update.service* ]]; then
    while test "$1" != --; do shift; done
    shift
    printf '%s\n' "$@" > update-args
    exit 0
fi
echo "${!#}" >> starts
while test -d "$HOME" && ! test -f "release-${!#}"; do sleep .05; done""",
        "systemctl": """case "$2" in
    show) echo LoadState=not-found; exit 1 ;;
    restart)
        touch restarting
        while test -d "$HOME" && ! test -f restarted; do sleep .05; done ;;
esac""",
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
        return cli("submit", "--test", "--session", session, "--name", name, "--session-dir", name,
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
    installer = None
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

        # A deferred upgrade leaves a paused job and its log readers alone.
        # Capture systemd-run's actual argv, then run that worker ourselves.
        assert submit("active", "upgrade", "gpu0") == "RUNNING"
        assert submit("after", "upgrade", "gpu0") == "QUEUED"
        assert submit("last", "upgrade", "gpu0") == "QUEUED"
        paused = home / "active/.a2/paused"
        paused.touch()
        wait_for(lambda: cli("status", "active")["state"] == "PAUSED")
        installed = home / ".local/bin/a2"
        installed.parent.mkdir(parents=True)
        installed.write_text("original")
        result = cli("install", "--yes", "--defer")
        assert result["deferred"] and not result["restarted"]
        worker = (home / "update-args").read_text().splitlines()
        installer = subprocess.Popen(worker, cwd=home, env=env)
        wait_for(lambda: not Path(worker[0]).exists())
        assert installed.read_text() == "original"
        assert not (home / "restarting").exists()
        # Control commands must remain available during the wait.
        cli("pause", "active", "--reason", "test update")
        pause = home / "active/.a2/pause"
        wait_for(pause.exists)
        cli("unpause", "active")
        wait_for(lambda: not pause.exists())
        paused.unlink()
        (home / "release-active").touch()
        wait_for((home / "restarting").exists)
        assert starts.read_text().splitlines()[-1] == "active"
        assert cli("status", "after")["state"] == "QUEUED"
        # Admission stays closed from the idle check through systemctl restart.
        late = subprocess.run(["a2", "--json", "submit", "--test", "--no-wake",
                               "--session-dir", "active", "--memo", "memo.md", "--", "/bin/true"],
                              cwd=home, env=env, capture_output=True, timeout=5)
        assert late.returncode and "restarting" in json.loads(late.stdout)["error"]["message"]
        stop(daemon)
        daemon = subprocess.Popen([installed, "daemon"], cwd=home, env=env)
        (home / "restarted").touch()
        assert installer.wait(timeout=5) == 0
        wait_for(lambda: cli("status", "after")["state"] == "RUNNING")
        assert cli("status", "active")["state"] == "DONE"
        (home / "release-after").touch()
        wait_for(lambda: cli("status", "last")["state"] == "RUNNING")
        (home / "release-last").touch()
        wait_for(lambda: cli("session", "show", "upgrade")["activity"] == "IDLE")
        assert starts.read_text().splitlines()[4:] == ["active", "after", "last"]

        # Cancelling a waiting update must re-open the dispatch gate without
        # a restart. A separate empty queue also waits during the handover.
        assert submit("long", "long", "gpu0") == "RUNNING"
        assert submit("next", "long", "gpu0") == "QUEUED"
        with socket.socket(socket.AF_UNIX) as lease:
            lease.settimeout(5)
            lease.connect(str(home / ".local/state/agent-angel/socket"))
            lease.sendall(b'{"prepare_install":"wait"}\n')
            with lease.makefile() as response:
                assert json.loads(response.readline())["install"] == "waiting"
                assert submit("parallel", "parallel", "gpu1") == "QUEUED"
        wait_for(lambda: cli("status", "parallel")["state"] == "RUNNING")
        (home / "release-long").touch()
        wait_for(lambda: cli("status", "next")["state"] == "RUNNING")
        assert starts.read_text().splitlines()[7:] == ["long", "parallel", "next"]
        for name in ("parallel", "next"):
            (home / f"release-{name}").touch()
            wait_for(lambda: cli("status", name)["state"] == "DONE")

        # A failed pause event cannot release a queue slot. Replace the empty
        # spool with a directory so even a privileged test process fails to append.
        assert submit("writing", "retry", "gpu0") == "RUNNING"
        assert submit("pending", "retry", "gpu0") == "QUEUED"
        wait_for(lambda: cli("status", "writing")["state"] == "RUNNING")
        state = home / ".local/state/agent-angel"
        spool = state / "spool.jsonl"
        record = state / "runs" / cli("status", "writing")["run_id"] / "run.json"
        wait_for(lambda: spool.stat().st_size == 0)
        spool.unlink()
        spool.mkdir()
        (home / "writing/.a2/paused").touch()
        wait_for(lambda: json.loads(record.read_text()).get("pending_transition"))
        assert starts.read_text().splitlines()[-1] == "writing"
        spool.rmdir()
        spool.touch()
        wait_for(lambda: cli("status", "writing")["state"] == "PAUSED")
        assert cli("status", "pending")["state"] == "QUEUED"

        # Interrupt between the durable terminal state and its event append.
        # The next daemon must replay that event before skipping finished jobs.
        wait_for(lambda: spool.stat().st_size == 0)
        spool.unlink()
        spool.mkdir()
        (home / "release-writing").touch()
        wait_for(lambda: json.loads(record.read_text())["status"] == "DONE")
        assert json.loads(record.read_text()).get("pending_transition")
        stop(daemon)
        spool.rmdir()
        daemon = subprocess.Popen([installed, "daemon"], cwd=home, env=env)
        wait_for(lambda: cli("status", "writing")["state"] == "DONE")
        wait_for(lambda: cli("status", "pending")["state"] == "RUNNING")
        assert starts.read_text().splitlines()[-2:] == ["writing", "pending"]
    finally:
        (home / "restarted").touch()
        for name in ("first", "second", "third", "cancel", "other", "active", "after", "last",
                     "long", "next", "parallel", "writing", "pending"):
            (home / f"release-{name}").touch()
        if installer and installer.poll() is None:
            stop(installer)
        if daemon:
            stop(daemon)
        stop(hub)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        check(Path(directory))
