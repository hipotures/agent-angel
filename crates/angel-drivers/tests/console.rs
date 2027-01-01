use angel_core::{AgentType, ConsoleDriver, ConsoleRef, RunId};
use angel_drivers::Terminal;
use std::{fs, os::unix::fs::PermissionsExt, process::Command, time::Duration};

#[test]
fn herdr_uses_native_prompt_and_tmux_delays_enter() {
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
                        pane_id: None,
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
        .args(["--exact", "herdr_uses_native_prompt_and_tmux_delays_enter"])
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
    assert_eq!(calls.len(), 5);
    assert_eq!(calls[0].1, "agent prompt test-pane wake message");
    assert_eq!(calls[1].1, "pane send-text test-pane draft");
    assert!(calls[2].1.ends_with("wake message"));
    assert!(calls[3].1.ends_with("Enter"));
    assert!(calls[4].1.ends_with("draft"));
    let gap = calls[3].0.parse::<u64>().unwrap() - calls[2].0.parse::<u64>().unwrap();
    assert!(Duration::from_nanos(gap) >= Duration::from_millis(450));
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
        assert_eq!(console.pane_id, Some(console.target.clone()));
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
            .env_remove("CODEX_THREAD_ID")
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

#[test]
fn herdr_waits_for_unsent_draft_to_clear() {
    if let Some(dir) = std::env::var_os("A2_DRAFT_TEST_DIR") {
        let dir = std::path::PathBuf::from(dir);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let c = ConsoleRef {
                    driver: "herdr".into(),
                    target: "test-pane".into(),
                    pane_id: None,
                    agent: AgentType::Antigravity,
                    account_id: "test".into(),
                };
                let driver = Terminal::new("herdr").unwrap();
                let delivery =
                    tokio::spawn(async move { driver.guarded(&c, "wake message").await });
                // The old quiet-screen fallback would deliver after five seconds.
                tokio::time::sleep(Duration::from_secs(7)).await;
                assert!(!delivery.is_finished());
                assert!(!dir.join("delivered").exists());
                fs::write(dir.join("clear"), "").unwrap();
                tokio::time::timeout(Duration::from_secs(12), delivery)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    fs::read_to_string(dir.join("delivered")).unwrap(),
                    "wake message\n"
                );
            });
        return;
    }
    let dir = std::env::temp_dir().join(RunId::random().to_string());
    fs::create_dir(&dir).unwrap();
    let script = dir.join("herdr");
    fs::write(&script, r#"#!/bin/sh
case "$1 $2" in
  'pane read')
    printf '──────────\n>'
    if [ ! -f "$A2_DRAFT_TEST_DIR/clear" ]; then printf ' a paused draft'; fi
    printf '\n──────────\n? for shortcuts\n';;
  'pane get') printf '{"result":{"pane":{"agent_status":"idle"}}}\n';;
  'agent get') printf '{"result":{"agent":{"agent":"agy","agent_status":"idle"}}}\n';;
  'pane process-info') printf '{"result":{"process_info":{"foreground_process_group_id":%s}}}\n' "$PPID";;
  'agent prompt') printf '%s\n' "$4" >> "$A2_DRAFT_TEST_DIR/delivered";;
  *) exit 1;;
esac
"#).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(dir.clone())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "herdr_waits_for_unsent_draft_to_clear"])
        .env("PATH", path)
        .env("A2_DRAFT_TEST_DIR", &dir)
        .output()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(output.status.success(), "{:?}", output);
}

#[test]
fn herdr_wakes_recreated_pane_by_label() {
    if let Some(dir) = std::env::var_os("A2_PANE_LABEL_TEST_DIR") {
        let dir = std::path::PathBuf::from(dir);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let driver = Terminal::new("herdr").unwrap();
                let original = ConsoleRef {
                    driver: "herdr".into(),
                    target: "w1:p1".into(),
                    pane_id: None,
                    agent: AgentType::Antigravity,
                    account_id: "test".into(),
                };
                let mut first = original.clone();
                driver.bind_pane(&mut first).await.unwrap();
                assert!(first.target.starts_with("label:a2-agy-"));
                assert_eq!(first.pane_id.as_deref(), Some("w1:p1"));
                let mut second = original;
                driver.bind_pane(&mut second).await.unwrap();
                assert_eq!(first, second);

                fs::write(dir.join("pane"), "w2:p9").unwrap();
                assert!(driver.is_alive(&first).await.unwrap());
                driver.guarded(&first, "wake message").await.unwrap();
                assert_eq!(
                    fs::read_to_string(dir.join("delivered")).unwrap(),
                    "w2:p9\n"
                );

                fs::write(dir.join("duplicate"), "").unwrap();
                assert!(driver.guarded(&first, "duplicate").await.is_err());
                let mut recreated = ConsoleRef {
                    target: "w2:p9".into(),
                    ..first.clone()
                };
                assert!(driver.bind_pane(&mut recreated).await.is_err());
                fs::remove_file(dir.join("duplicate")).unwrap();
                fs::write(dir.join("label"), "other-agent").unwrap();
                assert!(driver.guarded(&first, "missing").await.is_err());
                driver.bind_pane(&mut recreated).await.unwrap();
                assert_eq!(recreated.target, "label:other-agent");
                assert_eq!(recreated.pane_id.as_deref(), Some("w2:p9"));
                assert_eq!(
                    fs::read_to_string(dir.join("delivered")).unwrap(),
                    "w2:p9\n"
                );
            });
        return;
    }
    let dir = std::env::temp_dir().join(RunId::random().to_string());
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("pane"), "w1:p1").unwrap();
    fs::write(dir.join("label"), "").unwrap();
    let script = dir.join("herdr");
    fs::write(&script, r#"#!/bin/sh
dir="$A2_PANE_LABEL_TEST_DIR"
pane=$(cat "$dir/pane")
label=$(cat "$dir/label")
case "$1 $2" in
  'pane list')
    printf '{"result":{"panes":[{"pane_id":"%s","label":"%s"}' "$pane" "$label"
    if [ -f "$dir/duplicate" ]; then printf ',{"pane_id":"w3:p3","label":"%s"}' "$label"; fi
    printf ']}}\n';;
  'pane rename') [ "$3" = "$pane" ] && printf '%s' "$4" > "$dir/label";;
  'pane read') [ "$3" = "$pane" ] && printf '─────\n>\n─────\n? for shortcuts\n';;
  'pane get') [ "$3" = "$pane" ] && printf '{"result":{"pane":{"agent_status":"idle"}}}\n';;
  'agent get') [ "$3" = "$pane" ] && printf '{"result":{"agent":{"agent":"agy","agent_status":"idle"}}}\n';;
  'pane process-info') [ "$4" = "$pane" ] && printf '{"result":{"process_info":{"foreground_process_group_id":%s}}}\n' "$PPID";;
  'agent prompt') [ "$3" = "$pane" ] && printf '%s\n' "$3" >> "$dir/delivered";;
  *) exit 1;;
esac
"#).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(dir.clone())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "herdr_wakes_recreated_pane_by_label"])
        .env("PATH", path)
        .env("A2_PANE_LABEL_TEST_DIR", &dir)
        .output()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(output.status.success(), "{:?}", output);
}

#[test]
fn codex_thread_resolves_herdr_pane_without_stale_pane_id() {
    if let Some(case) = std::env::var_os("A2_CODEX_THREAD_CASE") {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(Terminal::new("herdr").unwrap().detect_current());
        match case.to_str().unwrap() {
            "label-overrides-stale-agy" => {
                let c = result.unwrap();
                assert_eq!(c.target, "w1:p2");
                assert_eq!(c.agent, AgentType::Codex);
                assert_eq!(c.account_id, "codex-profile");
            }
            "title-without-herdr-pane-id" => {
                let c = result.unwrap();
                assert_eq!(c.target, "w1:p4");
                assert_eq!(c.agent, AgentType::Codex);
                assert_eq!(c.account_id, "codex-profile");
            }
            "ambiguous-title" | "unmatched-refuses-agy" => {
                assert!(result.is_err(), "expected error, got {result:?}");
            }
            "agy-unchanged" => {
                let c = result.unwrap();
                assert_eq!(c.target, "w1:p1");
                assert_eq!(c.agent, AgentType::Antigravity);
                assert_eq!(c.account_id, "agy-user@example.com");
            }
            other => panic!("unexpected case {other}"),
        }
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
    fs::write(
        dir.join(".codex/session_index.jsonl"),
        concat!(
            r#"{"id":"thread-label","thread_name":"Old title"}"#,
            "\n",
            r#"{"id":"thread-label","thread_name":"a2-1"}"#,
            "\n",
            r#"{"id":"thread-title","thread_name":"Verify task"}"#,
            "\n",
            r#"{"id":"thread-dup","thread_name":"Duplicate"}"#,
            "\n",
            r#"{"id":"thread-missing","thread_name":"No pane"}"#,
            "\n"
        ),
    )
    .unwrap();
    let script = dir.join("herdr");
    fs::write(
        &script,
        r#"#!/bin/sh
case "$1 $2" in
  'pane list')
    printf '{"result":{"panes":[{"pane_id":"w1:p1","agent":"agy","terminal_title_stripped":""},{"pane_id":"w1:p2","agent":"codex","label":"a2-1","terminal_title_stripped":"agent-angel"},{"pane_id":"w1:p4","agent":"codex","label":"other","terminal_title_stripped":"Verify task | agent-angel"},{"pane_id":"w1:p5","agent":"codex","terminal_title_stripped":"Duplicate | agent-angel"},{"pane_id":"w1:p6","agent":"codex","terminal_title_stripped":"Duplicate | agent-angel"}]}}\n';;
  'agent get')
    case "$3" in
      w1:p1) printf '{"result":{"agent":{"agent":"agy","pane_id":"w1:p1"}}}\n';;
      w1:p2|w1:p4|w1:p5|w1:p6) printf '{"result":{"agent":{"agent":"codex","pane_id":"%s"}}}\n' "$3";;
      *) exit 1;;
    esac;;
  'pane process-info')
    printf '{"result":{"process_info":{"foreground_process_group_id":%s}}}\n' "$PPID";;
  *) exit 1;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let agy = dir.join("agy");
    fs::write(
        &agy,
        "#!/bin/sh\nprintf 'Signed in as agy-user@example.com (Google OAuth).\\n'\n",
    )
    .unwrap();
    fs::set_permissions(&agy, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(dir.clone())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let cases = [
        ("label-overrides-stale-agy", Some("w1:p1"), Some("thread-label")),
        ("title-without-herdr-pane-id", None, Some("thread-title")),
        ("ambiguous-title", None, Some("thread-dup")),
        ("unmatched-refuses-agy", Some("w1:p1"), Some("thread-missing")),
        ("agy-unchanged", Some("w1:p1"), None),
    ];
    for (case, pane, thread) in cases {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "codex_thread_resolves_herdr_pane_without_stale_pane_id"])
            .env("PATH", &path)
            .env("HOME", &dir)
            .env_remove("CODEX_HOME")
            .env_remove("A2_AGENT")
            .env_remove("A2_ACCOUNT")
            .env("A2_CODEX_THREAD_CASE", case);
        match pane {
            Some(p) => cmd.env("HERDR_PANE_ID", p),
            None => cmd.env_remove("HERDR_PANE_ID"),
        };
        match thread {
            Some(t) => cmd.env("CODEX_THREAD_ID", t),
            None => cmd.env_remove("CODEX_THREAD_ID"),
        };
        let output = cmd.output().unwrap();
        assert!(output.status.success(), "case {case}: {output:?}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn herdr_timeout_reports_defer_reason() {
    if let Some(case) = std::env::var_os("A2_TIMEOUT_DIAG_CASE") {
        let case = case.to_str().unwrap().to_owned();
        let err = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let c = ConsoleRef {
                    driver: "herdr".into(),
                    target: "test-pane".into(),
                    pane_id: None,
                    agent: AgentType::Antigravity,
                    account_id: "test".into(),
                };
                Terminal::new("herdr")
                    .unwrap()
                    .guarded_within(&c, "wake message", Duration::from_secs(3))
                    .await
                    .unwrap_err()
                    .to_string()
            });
        match case.as_str() {
            "scrolled" => {
                assert!(err.contains("offset_from_bottom=7"), "{err}");
                assert!(err.contains("composer=empty"), "{err}");
            }
            "bad-composer" => {
                assert!(err.contains("turn=Working"), "{err}");
                assert!(err.contains("composer=rule-box: closing rule missing"), "{err}");
            }
            other => panic!("unexpected case {other}"),
        }
        return;
    }
    let dir = std::env::temp_dir().join(RunId::random().to_string());
    fs::create_dir(&dir).unwrap();
    let script = dir.join("herdr");
    fs::write(
        &script,
        r#"#!/bin/sh
case "$1 $2" in
  'pane read')
    if [ "$A2_TIMEOUT_DIAG_CASE" = "scrolled" ]; then
      printf '──────────\n>\n──────────\n? for shortcuts\n'
    else
      printf 'unrecognized detached layout\n'
    fi;;
  'pane get')
    if [ "$A2_TIMEOUT_DIAG_CASE" = "scrolled" ]; then
      printf '{"result":{"pane":{"is_typing":false,"offset_from_bottom":7}}}\n'
    else
      printf '{"result":{"pane":{"is_typing":false,"offset_from_bottom":0}}}\n'
    fi;;
  'agent get')
    if [ "$A2_TIMEOUT_DIAG_CASE" = "scrolled" ]; then
      printf '{"result":{"agent":{"agent":"agy","agent_status":"idle"}}}\n'
    else
      printf '{"result":{"agent":{"agent":"agy","agent_status":"working"}}}\n'
    fi;;
  *) exit 1;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(dir.clone())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    for case in ["scrolled", "bad-composer"] {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "herdr_timeout_reports_defer_reason"])
            .env("PATH", &path)
            .env("A2_TIMEOUT_DIAG_CASE", case)
            .output()
            .unwrap();
        assert!(output.status.success(), "case {case}: {output:?}");
    }
    fs::remove_dir_all(dir).unwrap();
}
