use angel_core::{protocol::*, *};
use angel_drivers::{Delivery, delivery};
use angel_hub::{initial_wake, quota_ready};
use angel_node::{command, heartbeat_alarm, resume};
use std::time::Duration;

fn sample() -> RunSpec {
    let node = NodeId::random();
    RunSpec {
        is_test: false,
        id: RunId::random(),
        session: Session {
            id: SessionId::random(),
            name: "trial".into(),
            compute_node_id: node,
            session_dir: "/work/trial".into(),
        },
        agent_node_id: node,
        command: vec!["runner".into(), "data set".into()],
        resume_cmd: Some(vec!["runner".into(), "--resume".into()]),
        profile: "cpu-strict".into(),
        memo_path: "memo.md".into(),
        console: Some(ConsoleRef {
            driver: "herdr".into(),
            target: "pane-2".into(),
            agent: AgentType::Codex,
            account_id: "lab".into(),
        }),
        reset_session: true,
        no_wake: false,
        continued_from: None,
    }
}
#[test]
fn submit_pause_stop_continue_and_ack() -> Result<()> {
    let mut run = sample();
    run.is_test = true;
    let first = command(&run)?;
    assert_eq!(first.argv, run.command);
    assert!(!first.env.contains_key("A2_CONTINUE"));
    let running = RunState::Submitted.apply(RunEvent::Started)?;
    let silence = Some(Duration::from_secs(120));
    assert!(!heartbeat_alarm(running, None));
    assert!(heartbeat_alarm(running, silence));
    let paused = running.apply(RunEvent::PausedMarkerCreated)?;
    assert!(!heartbeat_alarm(paused, silence));
    assert_eq!(paused.apply(RunEvent::PausedMarkerRemoved)?, running);
    let stopped = paused.apply(RunEvent::Stopped)?;
    assert!(stopped.apply(RunEvent::Started).is_err());
    let next = resume(&run, stopped, true, true, false)?;
    assert_ne!(next.id, run.id);
    assert!(next.is_test);
    assert_eq!(next.session, run.session);
    assert_eq!(next.profile, run.profile);
    assert_eq!(next.command, run.command);
    let cmd = command(&next)?;
    assert_eq!(cmd.argv, ["runner", "--resume"]);
    assert_eq!(cmd.env["A2_CONTINUE"], "1");
    assert_eq!(cmd.env["A2_CHECKPOINT"], "/work/trial/.a2/checkpoint.json");
    assert_eq!(running.apply(RunEvent::Completed)?, RunState::Done);
    let held = initial_wake(&next, true).unwrap();
    let waiting = held.apply(WakeAction::Release)?;
    let mut quota = QuotaDecision {
        allowed: true,
        remaining_5h_pct: Some(9.),
        remaining_weekly_pct: Some(20.),
        retry_after_secs: None,
    };
    assert!(!quota_ready(&quota));
    quota.remaining_5h_pct = Some(15.);
    assert!(quota_ready(&quota));
    let ready = waiting.apply(WakeAction::QuotaGranted)?;
    assert_eq!(
        delivery(Turn::Idle, Typing::Idle, Duration::ZERO, Duration::ZERO),
        Delivery::Send
    );
    let sent = ready.apply(WakeAction::Dispatch)?;
    assert_eq!(sent.apply(WakeAction::Retry)?, waiting);
    let acked = sent.apply(WakeAction::Ack)?;
    assert_eq!(acked.apply(WakeAction::Ack)?, WakeState::Acked);
    assert!(acked.apply(WakeAction::Dispatch).is_err());
    Ok(())
}
#[test]
fn remote_without_console_requires_opt_out() {
    let mut prior = sample();
    prior.resume_cmd = None;
    let stopped = RunState::Stopped;
    assert!(resume(&prior, stopped, true, false, false).is_err());
    assert!(resume(&prior, stopped, false, false, true).is_err());
    assert!(resume(&prior, RunState::Running, true, false, true).is_err());
    let next = resume(&prior, stopped, true, false, true).unwrap();
    assert_eq!(command(&next).unwrap().argv, prior.command);
    assert_eq!(initial_wake(&next, false), None);
    assert!(!next.reset_session);
}
#[test]
fn local_agent_only() {
    let mut spec = sample();
    spec.agent_node_id = NodeId::random();
    assert!(command(&spec).is_err());
}
#[test]
fn registration_and_protocol() {
    let node_id = NodeId::random();
    let enrollment = Enrollment {
        node_id,
        hostname: "vm".into(),
        capabilities: vec![],
    };
    assert_eq!(
        serde_json::to_value(&enrollment).unwrap(),
        serde_json::json!({"node_id":node_id,"hostname":"vm","capabilities":[]})
    );
    let approved = NodeState::Pending.apply(NodeAction::Approve).unwrap();
    let disabled = approved.apply(NodeAction::Disable).unwrap();
    assert_eq!(disabled.apply(NodeAction::Enable).unwrap(), approved);
    assert!(
        disabled
            .apply(NodeAction::Revoke)
            .unwrap()
            .apply(NodeAction::Approve)
            .is_err()
    );
    let spec = sample();
    let frame = NodeFrame::Event(Event {
        node_id: spec.agent_node_id,
        event_id: EventId::random(),
        created_at_ms: 1234,
        payload: EventBody::Submitted {
            spec: Box::new(spec),
        },
    });
    let json = serde_json::to_string(&frame).unwrap();
    assert_eq!(serde_json::from_str::<NodeFrame>(&json).unwrap(), frame);
    let frame = HubFrame::Command(Command {
        command_id: CommandId::random(),
        run_id: RunId::random(),
        action: Action::Continue { no_wake: true },
    });
    let json = serde_json::to_value(&frame).unwrap();
    assert_eq!(json["body"]["action"]["type"], "CONTINUE");
    assert_eq!(serde_json::from_value::<HubFrame>(json).unwrap(), frame);
}
#[test]
fn sandbox_contract() {
    let mut policy = SandboxPolicy {
        gpu: true,
        network: false,
        memory_max_bytes: 1024,
        cpu_quota_pct: 100,
        tasks_max: 16,
        rlimit_as: Some(128),
        rlimit_fsize: 512,
        rlimit_nofile: 16,
        seccomp: "none".into(),
        timeout_secs: None,
        progress: None,
    };
    assert!(policy.validate().is_err());
    policy.rlimit_as = None;
    policy.progress = Some(ProgressChannel::Http {
        url: "http://127.0.0.1:8790".into(),
    });
    assert!(policy.validate().is_err());
    for (path, ok) in [
        ("../token", false),
        ("/tmp/output", false),
        (".a2/heartbeat", true),
    ] {
        policy.progress = Some(ProgressChannel::File {
            relative_path: path.into(),
        });
        assert_eq!(policy.validate().is_ok(), ok);
    }
    policy.progress = Some(ProgressChannel::UnixSocket {
        host_path: "/run/metrics.sock".into(),
    });
    assert!(policy.validate().is_ok());
}

#[tokio::test]
async fn hub_restart_and_replay() -> anyhow::Result<()> {
    use serde_json::{Value, json};
    use std::process::Command;
    let db = std::env::temp_dir().join(RunId::random().to_string());
    let quota = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/{{id}}", quota.local_addr()?);
    tokio::spawn(async move {
        axum::serve(quota,axum::Router::new().route("/{id}",axum::routing::get(||async{axum::Json(json!({"snapshot":{"limits":[{"window_minutes":300,"used_percent":10},{"window_minutes":10080,"used_percent":12}]}}))}))).await.unwrap()
    });
    let addr = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    let api = format!("http://{addr}/api/v1");
    let client = reqwest::Client::builder().no_proxy().build()?;
    struct Process(std::process::Child);
    impl Drop for Process {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let start = || async {
        let p = Process(
            Command::new(env!("CARGO_BIN_EXE_angel-hub"))
                .env("A2_DB", &db)
                .env("A2_BIND", addr.to_string())
                .env("A2_QUOTA_URL", &url)
                .env("A2_AUTO_APPROVE_CIDRS", "")
                .spawn()
                .unwrap(),
        );
        for _ in 0..100 {
            if client
                .get(format!("http://{addr}/healthz"))
                .send()
                .await
                .is_ok_and(|response| response.status().is_success())
            {
                return p;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("hub did not start")
    };
    let p = start().await;
    let root = format!("http://{addr}");
    let page = client
        .get(&root)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert!(page.contains("Agent Angel"));
    for (asset, mime) in [
        ("app.js", "text/javascript"),
        ("app.css", "text/css"),
        ("vendor/the-mechanics/the-mechanics.css", "text/css"),
        ("vendor/the-mechanics/the-mechanics.js", "text/javascript"),
        (
            "vendor/the-mechanics/fonts/ibm-plex-mono-latin-400-normal.woff2",
            "font/woff2",
        ),
    ] {
        let response = client
            .get(format!("{root}/assets/{asset}"))
            .send()
            .await?
            .error_for_status()?;
        assert_eq!(response.headers()["content-type"], mime);
        assert!(!response.bytes().await?.is_empty());
    }
    let mut runs = vec![];
    for i in 0..20 {
        let mut s = sample();
        s.is_test = i == 19;
        s.console.as_mut().unwrap().account_id = format!("account-{}", i % 4);
        let resp = client
            .post(format!("{api}/nodes/enroll"))
            .json(&Enrollment {
                node_id: s.agent_node_id,
                hostname: format!("vm-{i}"),
                capabilities: vec![],
            })
            .send()
            .await?
            .error_for_status()?
            .json::<EnrollmentReply>()
            .await?;
        assert_eq!(resp.status, NodeState::Pending);
        runs.push(s);
    }
    client
        .post(format!("{api}/nodes/all/approve"))
        .json(&json!({}))
        .send()
        .await?
        .error_for_status()?;
    for s in runs {
        for payload in [
            EventBody::Submitted {
                spec: Box::new(s.clone()),
            },
            EventBody::Transition {
                run_id: s.id,
                event: RunEvent::Started,
                exit_code: None,
            },
            EventBody::Transition {
                run_id: s.id,
                event: RunEvent::Completed,
                exit_code: Some(0),
            },
        ] {
            let event = Event {
                node_id: s.agent_node_id,
                event_id: EventId::random(),
                created_at_ms: 1000,
                payload,
            };
            for _ in 0..2 {
                let r = client
                    .post(format!("{api}/events"))
                    .json(&event)
                    .send()
                    .await?;
                assert!(r.status().is_success(), "{}", r.text().await?);
            }
        }
    }
    drop(p);
    let p = start().await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let wakes = client
        .get(format!("{api}/wakes"))
        .send()
        .await?
        .error_for_status()?
        .json::<Vec<Value>>()
        .await?;
    assert_eq!(wakes.len(), 20);
    assert_eq!(wakes.iter().filter(|w| w["state"] == "WAKING").count(), 4);
    let list = client
        .get(format!("{api}/runs"))
        .send()
        .await?
        .error_for_status()?
        .json::<Vec<RunStatus>>()
        .await?;
    assert_eq!(list.len(), 20);
    assert!(list[0].is_test);
    assert_eq!(wakes.iter().filter(|w| w["is_test"] == true).count(), 1);
    for collection in ["runs", "wakes"] {
        let visible = client
            .get(format!("{api}/{collection}?include_tests=false"))
            .send()
            .await?
            .error_for_status()?
            .json::<Vec<Value>>()
            .await?;
        assert_eq!(visible.len(), 19);
        assert!(visible.iter().all(|row| row["is_test"] == false));
    }
    let latest = client
        .get(format!("{api}/runs?include_tests=false&limit=1"))
        .send()
        .await?
        .error_for_status()?
        .json::<Vec<RunStatus>>()
        .await?;
    assert_eq!(latest[0].run_id, list[1].run_id);
    drop(p);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", db.display()));
    }
    Ok(())
}
