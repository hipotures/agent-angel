use angel_core::RunId;
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, process::Command};
struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        let path = std::env::temp_dir().join(RunId::random().to_string());
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_a2"));
        cmd.env("HOME", &self.0)
            .env_remove("A2_DRIVER")
            .env_remove("CODEX_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("HERDR_PANE_ID")
            .env_remove("TMUX_PANE")
            .env("A2_HUB_URL", "http://127.0.0.1:1");
        cmd
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn install_twice_without_touching_user_services() {
    let home = Home::new();
    let systemctl = home.0.join("systemctl");
    fs::write(
        &systemctl,
        r#"#!/bin/sh
printf '%s\n' "$*" >> "$HOME/systemctl.log"
case "$2" in
  is-active) test -f "$HOME/service-active" ;;
  restart) : > "$HOME/service-active" ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&systemctl, fs::Permissions::from_mode(0o700)).unwrap();
    let install = || {
        home.command()
            .env("PATH", &home.0)
            .args(["install", "--yes", "--json"])
            .output()
            .unwrap()
    };
    let first = install();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stdout)
    );
    let first: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(first["data"]["restarted"], false);
    assert_eq!(first["data"]["skill_command"], "a2 --skill");
    let config = home.0.join(".config/agent-angel/node.toml");
    let installed = fs::read_to_string(&config).unwrap();
    let defaults: toml::Value = toml::from_str(&installed).unwrap();
    assert_eq!(
        defaults["hub_url"].as_str(),
        Some("http://angel.homestack.app:8080")
    );
    let customized = installed.replace("herdr", "tmux");
    fs::write(&config, &customized).unwrap();
    let skills = [
        ".local/share/agent-angel/SKILL.md",
        ".agents/skills/a2/SKILL.md",
        ".claude/skills/a2/SKILL.md",
        ".gemini/config/skills/a2/SKILL.md",
    ];
    let bundled = include_bytes!("../../../skills/a2/SKILL.md");
    for relative in skills {
        let path = home.0.join(relative);
        assert_eq!(fs::read(&path).unwrap(), bundled);
        fs::write(&path, "old skill").unwrap();
    }
    // A previous install may have left a higher-priority legacy skill.
    let legacy = home.0.join(".gemini/antigravity-cli/skills/a2/SKILL.md");
    fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    fs::write(&legacy, "old legacy skill").unwrap();

    let second = install();
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stdout)
    );
    let second: Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(second["data"]["restarted"], true);
    assert_eq!(fs::read_to_string(config).unwrap(), customized);
    assert_eq!(
        fs::read_link(home.0.join(".local/bin/angeld")).unwrap(),
        PathBuf::from("a2")
    );
    for relative in skills {
        assert_eq!(fs::read(home.0.join(relative)).unwrap(), bundled);
    }
    assert_eq!(fs::read(legacy).unwrap(), bundled);
    assert!(home.0.join(".config/systemd/user/angeld.service").exists());
    let log = home.0.join("systemctl.log");
    let calls = fs::read_to_string(&log).unwrap();
    assert_eq!(
        calls
            .lines()
            .filter(|line| *line == "--user restart angeld.service")
            .count(),
        2
    );
    let record = home.0.join(".local/state/agent-angel/runs/run-1/run.json");
    fs::create_dir_all(record.parent().unwrap()).unwrap();
    fs::write(&record, r#"{"status":"RUNNING"}"#).unwrap();
    let busy = install();
    assert!(!busy.status.success());
    let busy: Value = serde_json::from_slice(&busy.stdout).unwrap();
    assert!(
        busy["error"]["message"]
            .as_str()
            .unwrap()
            .contains("outstanding run")
    );
    assert_eq!(
        fs::read_to_string(&log)
            .unwrap()
            .lines()
            .filter(|line| *line == "--user restart angeld.service")
            .count(),
        2
    );
    fs::write(&record, r#"{"status":"DONE"}"#).unwrap();
    assert!(install().status.success());
}

#[test]
fn failed_update_preserves_installed_files() {
    let home = Home::new();
    for (name, script) in [
        (
            "systemctl",
            "echo \"$*\" >> \"$HOME/calls\"; test \"$2\" != restart",
        ),
        ("systemd-run", "echo schedule >> \"$HOME/calls\"; exit 1"),
    ] {
        let path = home.0.join(name);
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let previous = [
        (".local/bin/a2", "old executable"),
        (
            ".config/agent-angel/node.toml",
            angel_node::runtime::DEFAULT,
        ),
        (".agents/skills/a2/SKILL.md", "old skill"),
        (".config/systemd/user/angeld.service", "old unit"),
    ];
    for (relative, contents) in previous {
        let path = home.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
    let run = home.0.join(".local/state/agent-angel/runs/run-1/run.json");
    fs::create_dir_all(run.parent().unwrap()).unwrap();
    let install = |state: &str| {
        fs::write(&run, serde_json::json!({"status":state}).to_string()).unwrap();
        let out = home
            .command()
            .env("PATH", &home.0)
            .args([
                "install",
                "--yes",
                "--defer",
                "--hub-url",
                "http://localhost:9000",
            ])
            .output()
            .unwrap();
        assert!(!out.status.success());
        for (relative, contents) in previous {
            assert_eq!(fs::read_to_string(home.0.join(relative)).unwrap(), contents);
        }
        assert!(!home.0.join(".local/bin/angeld").is_symlink());
        String::from_utf8(out.stderr).unwrap()
    };
    for status in ["QUEUED", "SUBMITTED", "RUNNING", "PAUSED"] {
        assert!(install(status).contains("unable to schedule"));
    }
    let updates = home.0.join(".local/state/agent-angel/updates");
    assert_eq!(fs::read_dir(updates).unwrap().count(), 0);
    let calls = fs::read_to_string(home.0.join("calls")).unwrap();
    assert!(!calls.contains("restart"));
    assert!(install("DONE").contains("rolled back"));
}

#[test]
fn install_from_plain_herdr_pane_skips_console_detection() {
    let home = Home::new();
    for (name, script) in [
        ("systemctl", "#!/bin/sh\nexit 0\n"),
        ("herdr", "#!/bin/sh\n: > \"$HOME/herdr-called\"\nexit 1\n"),
    ] {
        let path = home.0.join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let installed = home
        .command()
        .env("PATH", &home.0)
        .env("HERDR_PANE_ID", "shell-pane")
        .env_remove("A2_AGENT")
        .args(["install", "--yes", "--json"])
        .output()
        .unwrap();
    assert!(installed.status.success());
    let data: Value = serde_json::from_slice(&installed.stdout).unwrap();
    assert!(data["data"].get("console").is_none());
    assert!(!home.0.join("herdr-called").exists());
}

#[test]
fn print_bundled_skill_without_configuration() {
    let home = Home::new();
    let output = home.command().args(["--skill"]).output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, include_bytes!("../../../skills/a2/SKILL.md"));
    assert!(output.stderr.is_empty());
    assert!(!home.0.join(".config/agent-angel").exists());
    let json = home.command().args(["--json", "--skill"]).output().unwrap();
    assert!(json.status.success());
    let value: Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(value["data"], include_str!("../../../skills/a2/SKILL.md"));
}

#[test]
fn machine_readable_errors() {
    let h = Home::new();
    let out = h.command().args(["submit", "--json"]).output().unwrap();
    assert!(!out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["ok"], false);
    assert_eq!(v["error"]["code"], "USAGE");
}
#[test]
fn submit_tags_and_test_alias_reach_daemon() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    let home = Home::new();
    let state = home.0.join(".local/state/agent-angel");
    fs::create_dir_all(&state).unwrap();
    let listener = UnixListener::bind(state.join("socket")).unwrap();
    let daemon = std::thread::spawn(move || {
        for expected in [
            serde_json::json!(["gpu", "smoke"]),
            serde_json::json!(["gpu", "test"]),
        ] {
            let (mut socket, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&socket).read_line(&mut line).unwrap();
            let body: Value = serde_json::from_str(&line).unwrap();
            let spec = &body["submission"];
            assert_eq!(spec["tags"], expected);
            assert_eq!(
                spec["is_test"],
                expected
                    .as_array()
                    .unwrap()
                    .contains(&Value::String("test".into()))
            );
            writeln!(
                socket,
                "{}",
                serde_json::json!({"tags":spec["tags"],"is_test":spec["is_test"]})
            )
            .unwrap();
        }
    });
    for (tags, test) in [
        (["--tag", " GPU ", "--tag", "Smoke"], false),
        (["--tag", "gpu", "--tag", "GPU"], true),
    ] {
        let mut cmd = home.command();
        cmd.args([
            "submit",
            "--json",
            "--no-wake",
            "--memo",
            "memo.md",
            "--session-dir",
        ])
        .arg(&home.0)
        .args(tags);
        if test {
            cmd.arg("--test");
        }
        let output = cmd.args(["--", "runner"]).output().unwrap();
        let data: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(output.status.success(), "{data}");
        assert_eq!(data["data"]["is_test"], test);
    }
    daemon.join().unwrap();
    let output = home
        .command()
        .args([
            "submit",
            "--json",
            "--tag",
            "bad tag",
            "--no-wake",
            "--memo",
            "memo.md",
            "--session-dir",
        ])
        .arg(&home.0)
        .args(["--", "runner"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["error"]["code"],
        "USAGE"
    );
}

#[test]
fn shell_pane_reports_info_and_submit_suggests_no_wake() {
    let h = Home::new();
    let state = h.0.join(".local/state/agent-angel");
    let config = h.0.join(".config/agent-angel");
    fs::create_dir_all(&state).unwrap();
    fs::create_dir_all(&config).unwrap();
    fs::write(state.join("node_id"), RunId::random().to_string()).unwrap();
    fs::write(
        config.join("node.toml"),
        "hub_url = \"http://127.0.0.1:1\"\ndriver = \"herdr\"\n\n[profiles]\n",
    )
    .unwrap();
    let pid = std::process::id();
    let herdr = h.0.join("herdr");
    fs::write(
        &herdr,
        format!(
            r#"#!/bin/sh
case "$1 $2" in
  "agent get") printf '{{"result":{{}}}}\n' ;;
  "pane process-info") printf '{{"result":{{"foreground_pid":{pid}}}}}\n' ;;
  *) printf '{{"result":{{"panes":[]}}}}\n' ;;
esac
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&herdr, fs::Permissions::from_mode(0o700)).unwrap();

    let doctor = h
        .command()
        .env("PATH", &h.0)
        .env("HERDR_PANE_ID", "w1:p9")
        .env_remove("CODEX_THREAD_ID")
        .env_remove("A2_AGENT")
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    assert!(
        doctor.status.success(),
        "{}",
        String::from_utf8_lossy(&doctor.stdout)
    );
    let doc_json: Value = serde_json::from_slice(&doctor.stdout).unwrap();
    assert_eq!(doc_json["data"]["console"]["ready"], false);
    assert_eq!(doc_json["data"]["console"]["shell_pane"], true);
    assert!(doc_json["data"]["console"].get("error").is_none());
    assert!(
        doc_json["data"]["console"]["message"]
            .as_str()
            .unwrap()
            .contains("--no-wake")
    );

    let memo = h.0.join("memo.md");
    fs::write(&memo, "Test memo.\n").unwrap();
    let submit = h
        .command()
        .env("PATH", &h.0)
        .env("HERDR_PANE_ID", "w1:p9")
        .env_remove("CODEX_THREAD_ID")
        .env_remove("A2_AGENT")
        .args([
            "submit",
            "--memo",
            memo.to_str().unwrap(),
            "--session-dir",
            h.0.to_str().unwrap(),
            "--json",
            "--",
            "true",
        ])
        .output()
        .unwrap();
    assert!(!submit.status.success());
    let msg = serde_json::from_slice::<Value>(&submit.stdout).unwrap()["error"]["message"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(msg.contains("--no-wake"), "{msg}");
    assert!(msg.contains("--force-wake"), "{msg}");

    let forced = h
        .command()
        .env("PATH", &h.0)
        .env("HERDR_PANE_ID", "w1:p9")
        .env_remove("CODEX_THREAD_ID")
        .env_remove("A2_AGENT")
        .args([
            "submit",
            "--force-wake",
            "--memo",
            memo.to_str().unwrap(),
            "--session-dir",
            h.0.to_str().unwrap(),
            "--json",
            "--",
            "true",
        ])
        .output()
        .unwrap();
    assert!(!forced.status.success());
    let forced_msg = serde_json::from_slice::<Value>(&forced.stdout).unwrap()["error"]["message"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(forced_msg.contains("A2_AGENT"), "{forced_msg}");
}

#[test]
fn watch_probe_waits_until_http_ready() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = hits.clone();
    let handle = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf);
            let n = hits_srv.fetch_add(1, Ordering::SeqCst);
            let status = if n == 0 {
                "503 Service Unavailable"
            } else {
                "200 OK"
            };
            let _ = write!(
                sock,
                "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
            );
        }
    });
    let h = Home::new();
    let out = h
        .command()
        .args([
            "watch-probe",
            "--url",
            &format!("http://{addr}/healthz"),
            "--interval",
            "1",
            "--timeout",
            "10",
            "--json",
        ])
        .output()
        .unwrap();
    handle.join().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["data"]["status"], 200);
    assert!(hits.load(Ordering::SeqCst) >= 2);

    let missing = h
        .command()
        .args(["watch", "--no-wake", "--json"])
        .output()
        .unwrap();
    assert!(!missing.status.success());
}

#[test]
fn logs_selects_latest_prefix_stderr_and_summary() {
    let h = Home::new();
    let runs = h.0.join(".local/state/agent-angel/runs");
    let old_id = "11111111-1111-4111-8111-111111111111";
    let new_id = "22222222-2222-4222-8222-222222222222";
    fs::create_dir_all(runs.join(old_id)).unwrap();
    fs::create_dir_all(runs.join(new_id)).unwrap();
    fs::write(
        runs.join(old_id).join("run.json"),
        format!(r#"{{"spec":{{"id":"{old_id}","run_name":"older"}},"status":"DONE","start":1000}}"#),
    )
    .unwrap();
    fs::write(runs.join(old_id).join("stdout.log"), "old-1\nold-2\n").unwrap();
    fs::write(
        runs.join(new_id).join("run.json"),
        format!(r#"{{"spec":{{"id":"{new_id}","run_name":"newest"}},"status":"RUNNING","start":2000}}"#),
    )
    .unwrap();
    fs::write(
        runs.join(new_id).join("stdout.log"),
        "line-1\nline-2\nline-3\n",
    )
    .unwrap();
    fs::write(runs.join(new_id).join("stderr.log"), "err-1\n").unwrap();
    fs::write(runs.join(new_id).join("summary.txt"), "sum-ok\n").unwrap();

    // No ID selects the most recently started run.
    let latest = h.command().args(["logs", "-n", "2"]).output().unwrap();
    assert!(
        latest.status.success(),
        "{}",
        String::from_utf8_lossy(&latest.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&latest.stdout), "line-2\nline-3\n");
    assert!(String::from_utf8_lossy(&latest.stderr).contains("22222222"));

    // UUID prefix selects an older run.
    let older = h.command().args(["logs", "11111111"]).output().unwrap();
    assert!(older.status.success());
    assert_eq!(String::from_utf8_lossy(&older.stdout), "old-1\nold-2\n");

    // --stderr and --summary read the requested files.
    let err = h
        .command()
        .args(["logs", "newest", "--stderr", "--json"])
        .output()
        .unwrap();
    assert!(err.status.success());
    let err_json: Value = serde_json::from_slice(&err.stdout).unwrap();
    assert_eq!(err_json["data"]["content"], "err-1\n");

    let sum = h
        .command()
        .args(["logs", "--summary"])
        .output()
        .unwrap();
    assert!(sum.status.success());
    assert_eq!(String::from_utf8_lossy(&sum.stdout), "sum-ok\n");
}

#[test]
#[ignore = "requires systemd --user, cgroups v2 and bubblewrap"]
fn sandbox_on_linux() {
    let h = Home::new();
    let out = h
        .command()
        .args(["doctor", "--verify-sandbox", "--json"])
        .output()
        .unwrap();
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    for profile in ["cpu-strict", "eval-untrusted"] {
        let tests = result["data"]["sandbox"][profile].as_array().unwrap();
        assert!(
            tests.len() >= 5 && tests.iter().all(|v| v["passed"] == true),
            "{result}"
        );
    }
}
