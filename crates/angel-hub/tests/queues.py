"""Run after cargo build --workspace. Uses a fake systemd scope, no GPU or user services."""
import json
import os
from pathlib import Path
import select
import socket
import subprocess
import tempfile
import time
from urllib.error import HTTPError
from urllib.request import Request, urlopen
from uuid import uuid4


def wait_for(predicate):
    for _ in range(100):
        if predicate():
            return
        time.sleep(0.1)
    raise AssertionError(f"Timed out waiting for {predicate}")


def post(env, path, body, expected=None):
    req = Request(env["A2_HUB_URL"] + "/api/v1/" + path, json.dumps(body).encode(),
                  {"Content-Type": "application/json"})
    try:
        with urlopen(req, timeout=10) as response:
            assert not expected
            if path.startswith("queues/"):
                assert response.headers["Cache-Control"] == "no-store"
            return json.load(response)
    except HTTPError as exc:
        assert expected and exc.code == 400 and expected in json.load(exc)["error"], exc


def controls(home, env, cli, submit, starts):
    """Exercise local and Hub-routed control against the same scheduler."""
    def error(*args, expected):
        p = subprocess.run(["a2", "--json", "q", *args], input=b"n\n",
                           env=env, cwd=home, capture_output=True, timeout=10)
        assert p.returncode and expected in json.loads(p.stdout)["error"]["message"], p

    def request(body):
        with socket.socket(socket.AF_UNIX) as sock:
            sock.settimeout(5)
            sock.connect(str(home / ".local/state/agent-angel/socket"))
            sock.sendall(json.dumps({"queue_request": body}).encode() + b"\n")
            with sock.makefile() as response:
                return json.loads(response.readline())

    def rows(*scope):
        return cli("q", "test-q", *scope)[0]["queues"][0]["runs"]

    remote = ["--node", "queue-test"]
    error("-i", expected="--json")
    assert cli("queue", "hold", "test-q")["held"]
    endpoint = "queues/" + cli("q")[0]["node_id"]
    assert not rows(*remote)
    assert submit("a", "control-a", "test-q") == "QUEUED"
    assert submit("b", "control-b", "test-q") == "QUEUED"
    assert submit("c", "control-c", "test-q") == "QUEUED"
    a, b, c = [r["run_id"] for r in rows()]
    assert rows("--all") == rows(*remote) == rows()
    assert [r["position"] for r in rows()] == [1, 2, 3]
    watch = subprocess.Popen(["a2", "--json", "q", "--watch"], env=env, cwd=home, stdout=subprocess.PIPE)
    try:
        for _ in range(2):
            assert select.select([watch.stdout], [], [], 5)[0]
            line = json.loads(watch.stdout.readline())
            assert line["ok"] and line["data"][0]["queues"][0]["runs"] == rows()
    finally:
        watch.terminate()
        watch.wait(timeout=5)
    assert cli("q", "bottom", a[:10], *remote)["waiting"] == [b, c, a]
    assert cli("q", "top", "c")["waiting"] == [c, b, a]
    assert cli("q", *remote, "move", a, "2")["waiting"] == [c, a, b]
    error("move", "a", "0", expected="position")
    error("move", "a", "4", expected="position")
    error("--all", "clear", "test-q", "--yes", expected="one node")
    error("clear", "test-q", expected="cancelled")
    assert "queue changed" in request({"action": "clear", "queue": "test-q",
                                        "expected": [a, b, c], "reason": "stale"})["error"]
    assert "queue changed" in request({"action": "move", "run_id": a,
                                        "expected": [a, b, c], "position": 3})["error"]
    assert [r["run_id"] for r in rows()] == [c, a, b]
    memo = {"action": "read", "run_id": b, "stream": "memo"}
    assert request(memo)["text"] == "Test b"
    post(env, endpoint, memo, "memo_roots")

    # Simulate a storage failure. In-memory order and holds must not diverge.
    plan = home / ".local/state/agent-angel/queues.json"
    backup = plan.with_suffix(".backup")
    plan.rename(backup)
    plan.mkdir()
    try:
        error("resume", "test-q", expected="directory")
        error("top", "a", expected="directory")
        assert cli("q", "test-q")[0]["queues"][0]["held"]
        assert [r["run_id"] for r in rows()] == [c, a, b]
    finally:
        plan.rmdir()
        backup.rename(plan)

    assert not cli("q", "resume", "test-q", *remote)["held"]
    wait_for(lambda: starts.read_text().splitlines()[-1] == "c")
    assert rows()[0]["position"] is None
    assert rows()[0]["state"] == "RUNNING"
    assert rows()[1]["position"] == 1
    for stream in ("stdout", "stderr"):
        read = {"action": "read", "run_id": c, "stream": stream}
        wait_for(lambda: request(read).get("text") == f"{stream}-c\n")
        post(env, endpoint, read, "share_queue_logs")
    error("cancel", c, expected="only waiting")
    assert "no longer queued" in request({"action": "cancel", "run_id": c,
                                           "reason": "already started"})["error"]
    assert not (home / "c/.a2/stop").exists()
    assert cli("q", "cancel", b, "--reason", "duplicate", *remote)["cancelled"] == [b]
    assert cli("q", "clear", "test-q", "--yes")["cancelled"] == [a]
    wait_for(lambda: cli("status", "a")["state"] == "STOPPED")
    assert cli("status", "b")["stop_reason"] == "duplicate"
    assert cli("status", "a")["started_at"] is None
    assert [r["run_id"] for r in rows(*remote)] == [c]
    assert starts.read_text().splitlines()[-1] == "c"
    (home / "release-c").touch()
    wait_for(lambda: cli("status", "c")["state"] == "DONE")
    assert not cli("q", "test-q")[0]["queues"]


def check(home):
    binaries = Path(__file__).resolve().parents[3] / "target/debug"
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        bind = "127.0.0.1:%d" % sock.getsockname()[1]
    url = "http://" + bind
    env = dict(HOME=str(home), PATH=f"{home}:{binaries}:/usr/bin:/bin",
               A2_NODE="queue-test", A2_BIND=bind, A2_HUB_URL=url, A2_AUTO_APPROVE_CIDRS="127.0.0.1/32",
               A2_DB=str(home / "test.db"))
    for name, script in {
        "systemd-run": r"""if test "${!#}" = --help; then exit 0; fi
if [[ "$*" == *angeld-update.service* ]]; then
    while test "$1" != --; do shift; done
    shift
    printf '%s\n' "$@" > update-args
    exit 0
fi
echo "stdout-${!#}"
echo "stderr-${!#}" >&2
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
        assert cli("q", "hold", "gpu0")["held"]
        cli("q", "top", "last")
        paused = home / "active/.a2/paused"
        paused.touch()
        wait_for(lambda: cli("status", "active")["state"] == "PAUSED")
        assert cli("q")[0]["queues"][0]["runs"][0]["state"] == "PAUSED"
        installed = home / ".local/bin/a2"
        installed.parent.mkdir(parents=True)
        installed.write_text("original")
        result = cli("install", "--yes", "--defer")
        assert result["deferred"] and not result["restarted"]
        worker = (home / "update-args").read_text().splitlines()
        installer = subprocess.Popen(worker, cwd=home, env=env)
        wait_for(lambda: not Path(worker[0]).exists())
        wait_for(lambda: cli("q")[0]["update_pending"])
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
        # A persistent operator hold survives the update, independently of
        # the short-lived dispatch gate, as does a manual change of order.
        wait_for(lambda: cli("status", "active")["state"] == "DONE")
        view = cli("q")[0]
        assert not view["update_pending"]
        restored = view["queues"][0]
        assert restored["held"] and [r["run_name"] for r in restored["runs"]] == ["last", "after"]
        cli("q", "resume", "gpu0")
        wait_for(lambda: cli("status", "last")["state"] == "RUNNING")
        (home / "release-last").touch()
        wait_for(lambda: cli("status", "after")["state"] == "RUNNING")
        (home / "release-after").touch()
        wait_for(lambda: cli("session", "show", "upgrade")["activity"] == "IDLE")
        assert starts.read_text().splitlines()[4:] == ["active", "last", "after"]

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
                assert cli("q", "--all")[0]["update_pending"]
        wait_for(lambda: cli("status", "parallel")["state"] == "RUNNING")
        assert not cli("q")[0]["update_pending"]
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
        (home / "release-pending").touch()
        wait_for(lambda: cli("status", "pending")["state"] == "DONE")
        controls(home, env, cli, submit, starts)

        # Only explicitly shared files can be previewed through the Hub.
        stop(daemon)
        wait_for(lambda: cli("q", "--all")[0].get("error"))
        cfg = home / ".config/agent-angel/node.toml"
        cfg.write_text(f'share_queue_logs = true\nmemo_roots = ["{home}"]\n' + cfg.read_text())
        daemon = subprocess.Popen([installed, "daemon"], cwd=home, env=env)
        wait_for(lambda: not cli("q", "--all")[0].get("error"))
        assert submit("logs", "logs", "test-q") == "RUNNING"
        wait_for(lambda: starts.read_text().splitlines()[-1] == "logs")
        node = cli("q", "--all")[0]
        endpoint = "queues/" + node["node_id"]
        read = {"action": "read", "run_id": node["queues"][0]["runs"][0]["run_id"]}
        for stream in ("stdout", "stderr"):
            wait_for(lambda: post(env, endpoint, dict(read, stream=stream))["text"] == f"{stream}-logs\n")
        assert post(env, endpoint, dict(read, stream="memo"))["text"] == "Test logs"
        post(env, "nodes/enroll", {"node_id": str(uuid4()), "hostname": "offline", "capabilities": []})
        offline, online = cli("q", "--all")
        assert offline["error"] and online == node
        (home / "release-logs").touch()
        wait_for(lambda: cli("status", "logs")["state"] == "DONE")
        post(env, endpoint, dict(read, stream="stdout"), "not active")
    finally:
        (home / "restarted").touch()
        for name in ("first", "second", "third", "cancel", "other", "active", "after", "last",
                     "long", "next", "parallel", "writing", "pending", "a", "b", "c", "logs"):
            (home / f"release-{name}").touch()
        if installer and installer.poll() is None:
            stop(installer)
        if daemon:
            stop(daemon)
        stop(hub)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        check(Path(directory))
