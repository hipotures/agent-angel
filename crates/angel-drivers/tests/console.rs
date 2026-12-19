use angel_core::{AgentType, ConsoleDriver, ConsoleRef, RunId};
use angel_drivers::Terminal;
use std::{fs, os::unix::fs::PermissionsExt, process::Command, time::Duration};

#[test]
fn codex_enter_follows_paste_with_delay() {
    // Execute the driver in a child so its fake console commands cannot
    // change PATH for other tests or touch a user's actual panes.
    if std::env::var_os("A2_CONSOLE_TEST_LOG").is_some() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                for name in ["herdr", "tmux"] {
                    let driver = Terminal::new(name).unwrap();
                    let console = ConsoleRef {
                        driver: name.into(),
                        target: "test-pane".into(),
                        agent: AgentType::Codex,
                        account_id: "test".into(),
                    };
                    driver
                        .send_text(&console, "wake message", true)
                        .await
                        .unwrap();
                    driver.send_text(&console, "draft", false).await.unwrap();
                }
            });
        return;
    }
    let dir = std::env::temp_dir().join(RunId::random().to_string());
    fs::create_dir(&dir).unwrap();
    let script = r#"#!/bin/sh
printf '%s|%s\n' "$(date +%s%N)" "$*" >> "$A2_CONSOLE_TEST_LOG"
"#;
    for name in ["herdr", "tmux"] {
        let path = dir.join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let log = dir.join("log");
    let path = std::env::join_paths(
        std::iter::once(dir.clone())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "codex_enter_follows_paste_with_delay"])
        .env("PATH", path)
        .env("A2_CONSOLE_TEST_LOG", &log)
        .output()
        .unwrap();
    let calls = fs::read_to_string(log).unwrap_or_default();
    fs::remove_dir_all(dir).unwrap();
    assert!(output.status.success(), "{:?}", output);
    let calls: Vec<_> = calls
        .lines()
        .map(|line| line.split_once('|').unwrap())
        .collect();
    assert_eq!(calls.len(), 6);
    for driver in calls.as_chunks::<3>().0 {
        assert!(driver[0].1.ends_with("wake message"));
        assert!(driver[1].1.ends_with("Enter"));
        assert!(driver[2].1.ends_with("draft"));
        let gap = driver[1].0.parse::<u64>().unwrap() - driver[0].0.parse::<u64>().unwrap();
        assert!(Duration::from_nanos(gap) >= Duration::from_millis(450));
    }
}

#[test]
fn herdr_pane_registry_selects_agent_and_account() {
    if let Some(expected) = std::env::var_os("A2_CONSOLE_EXPECTED_AGENT") {
        let console = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(Terminal::new("herdr").unwrap().detect_current())
            .unwrap();
        assert_eq!(console.target, std::env::var("HERDR_PANE_ID").unwrap());
        assert_eq!(
            console.agent,
            match expected.to_str().unwrap() {
                "gemini" => AgentType::Gemini,
                "agy" | "antigravity" => AgentType::Antigravity,
                _ => AgentType::Codex,
            }
        );
        assert_eq!(
            console.account_id,
            if expected == "agy" || expected == "antigravity" {
                "agy-user@example.com".to_owned()
            } else {
                format!("{}-profile", expected.to_string_lossy())
            }
        );
        return;
    }
    let dir = std::env::temp_dir().join(RunId::random().to_string());
    fs::create_dir(&dir).unwrap();
    fs::create_dir(dir.join(".codex")).unwrap();
    fs::write(
        dir.join(".codex/auth.json"),
        r#"{"tokens":{"account_id":"codex-profile"}}"#,
    )
    .unwrap();
    fs::create_dir(dir.join(".gemini")).unwrap();
    fs::write(
        dir.join(".gemini/google_accounts.json"),
        r#"{"active":"gemini-profile"}"#,
    )
    .unwrap();
    let script = dir.join("herdr");
    fs::write(
        &script,
        r#"#!/bin/sh
if [ "$1 $2" = "agent get" ]; then
  printf '{"result":{"agent":{"agent":"%s","pane_id":"%s"}}}\n' "$A2_CONSOLE_EXPECTED_AGENT" "$3"
elif [ "$1 $2" = "pane process-info" ]; then
  printf '{"result":{"process_info":{"foreground_process_group_id":%s}}}\n' "$PPID"
else
  exit 1
fi
"#,
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(dir.clone())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let agy = dir.join("agy");
    fs::write(
        &agy,
        r#"#!/bin/sh
[ "$1 $2" = "login --status" ] || exit 1
[ "$AGY_CLI_DISABLE_AUTO_UPDATE" = "true" ] || exit 1
printf 'Signed in as agy-user@example.com (Google OAuth).\n'
"#,
    )
    .unwrap();
    fs::set_permissions(agy, fs::Permissions::from_mode(0o700)).unwrap();
    for agent in ["codex", "gemini", "agy", "antigravity"] {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "herdr_pane_registry_selects_agent_and_account"])
            .env("PATH", &path)
            .env("HERDR_PANE_ID", format!("pane-{agent}"))
            .env_remove("A2_AGENT")
            .env("A2_CONSOLE_EXPECTED_AGENT", agent)
            .env("HOME", &dir)
            .env_remove("CODEX_HOME")
            .env_remove("A2_ACCOUNT")
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output);
    }
    fs::remove_dir_all(dir).unwrap();
}
