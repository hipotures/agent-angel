use angel_core::RunId;
use serde_json::Value;
use std::{fs, os::unix::fs::symlink, path::PathBuf, process::Command};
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
    symlink("/bin/true", home.0.join("systemctl")).unwrap();
    let install = || {
        let out = home
            .command()
            .env("PATH", &home.0)
            .args(["install", "--yes", "--json"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
    };
    install();
    let config = home.0.join(".config/agent-angel/node.toml");
    let installed = fs::read_to_string(&config).unwrap();
    let defaults: toml::Value = toml::from_str(&installed).unwrap();
    assert_eq!(
        defaults["hub_url"].as_str(),
        Some("http://angel.homestack.app:8080")
    );
    let customized = installed.replace("herdr", "tmux");
    fs::write(&config, &customized).unwrap();
    install();
    assert_eq!(fs::read_to_string(config).unwrap(), customized);
    assert_eq!(
        fs::read_link(home.0.join(".local/bin/angeld")).unwrap(),
        PathBuf::from("a2")
    );
    assert!(home.0.join(".local/share/agent-angel/SKILL.md").exists());
    assert!(home.0.join(".config/systemd/user/angeld.service").exists());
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
