use angel_core::{protocol::*, *};
use angel_drivers::{Delivery, delivery};
use angel_hub::{initial_wake, quota_ready};
use angel_node::{command, heartbeat_alarm, resume};
use std::time::Duration;

fn sample() -> RunSpec {
    let node = NodeId::random();
    RunSpec {
        queue: None,
        named_session: false,
        run_name: None,
        memo_title: String::new(),
        memo_sha256: String::new(),
        is_test: false,
        tags: vec![],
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
            target: "label:a2-codex-pane2".into(),
            pane_id: Some("w1:p2".into()),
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
    assert_eq!(first.env["A2_SESSION"], run.session.name);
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
        remaining_5h_pct: Some(4.),
        remaining_weekly_pct: Some(20.),
        retry_after_secs: None,
    };
    assert!(!quota_ready(&quota));
    quota.remaining_5h_pct = Some(5.);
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
    let url = format!(
        "http://{}/api/v1/profiles/{{id}}/limits",
        quota.local_addr()?
    );
    tokio::spawn(async move {
        use axum::{Json, Router, routing::get};
        let mut app = Router::new().route(
            "/api/v1/profiles",
            get(|| async {
                Json(
                    (0..5)
                        .map(|i| {
                            json!({
                                "id":format!("profile-{i}"),
                                "provider":if i==3 {"antigravity"} else {"codex"},
                                "display_name":if i==3 {"agy@example.com".into()} else {format!("Profile {i}")},
                                "account":if i==3 {json!({"provider_id":null,"email":null})}
                                    else {json!({"provider_id":format!("account-{i}"),"email":"agy@example.com"})}
                            })
                        })
                        .collect::<Vec<_>>(),
                )
            }),
        );
        // Only profile IDs have a limits endpoint. Provider IDs would return 404.
        app = app.route(
            "/api/v1/profiles/{id}/limits",
            get(
                |axum::extract::Path(id): axum::extract::Path<String>| async move {
                    if !(0..5).any(|i| id == format!("profile-{i}")) {
                        return Err(axum::http::StatusCode::NOT_FOUND);
                    }
                    Ok(Json(json!({"snapshot":{"limits":[
                        {"window_minutes":300,"used_percent":if id=="profile-4" {96} else {84}},
                        {"window_minutes":10080,"used_percent":68}
                    ]}})))
                },
            ),
        );
        axum::serve(quota, app).await.unwrap()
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
                .env("A2_DASHBOARD_URL", "https://charts.example/s/{session}")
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
    assert!(page.contains(concat!("Hub v", env!("CARGO_PKG_VERSION"))));
    assert!(!page.contains("__HUB_VERSION__"));
    assert!(
        page.contains(r#"rel="icon" type="image/svg+xml" sizes="any" href="/assets/favicon.svg""#)
    );
    for (asset, mime) in [
        ("app.js", "text/javascript"),
        ("app.css", "text/css"),
        ("favicon.svg", "image/svg+xml"),
        ("logo.svg", "image/svg+xml"),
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
        let console = s.console.as_mut().unwrap();
        if i % 4 == 3 {
            console.agent = AgentType::Antigravity;
            console.account_id = "agy@example.com".into();
        } else {
            console.account_id = format!("account-{}", i % 4);
        }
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
                stop_reason: None,
                run_id: s.id,
                event: RunEvent::Started,
                exit_code: None,
            },
            EventBody::Transition {
                stop_reason: None,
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
    assert!(wakes.iter().all(|w| {
        w["account_name"].as_str().is_some_and(|name| {
            if w["agent"] == "ANTIGRAVITY" {
                name == "agy@example.com"
            } else {
                name.starts_with("Profile ")
            }
        })
    }));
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
    // One session can span directories. Its steps and memo snapshots are immutable.
    let mut spec = sample();
    spec.named_session = true;
    spec.agent_node_id = list[1].node_id;
    spec.session.compute_node_id = spec.agent_node_id;
    spec.session.name = "f3-search".into();
    spec.run_name = Some("baseline".into());
    spec.memo_title = "Check baseline".into();
    spec.memo_sha256 = "b".repeat(64);
    spec.tags = vec!["  Baseline ".into(), "GPU".into(), "gpu".into()];
    let submit = |s: RunSpec| Event {
        node_id: s.agent_node_id,
        event_id: EventId::random(),
        created_at_ms: 5000,
        payload: EventBody::Submitted { spec: Box::new(s) },
    };
    let post_event = |body: Event| client.post(format!("{api}/submissions")).json(&body);
    let event = submit(spec.clone());
    let first = post_event(event.clone())
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(
        post_event(event)
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?,
        first
    );
    let close = || {
        client
            .post(format!("{api}/sessions/f3-search/close"))
            .json(&json!({}))
    };
    assert!(close().send().await?.status().is_client_error());
    for payload in [
        EventBody::Transition {
            stop_reason: None,
            run_id: spec.id,
            event: RunEvent::Started,
            exit_code: None,
        },
        EventBody::Alert {
            run_id: spec.id,
            report: ProbeReport {
                status: Severity::Warn,
                code: "LOW_DISK".into(),
                summary: "Disk space low".into(),
                details_json: json!({}),
            },
        },
        EventBody::Transition {
            stop_reason: None,
            run_id: spec.id,
            event: RunEvent::Completed,
            exit_code: Some(0),
        },
    ] {
        client
            .post(format!("{api}/events"))
            .json(&Event {
                node_id: spec.agent_node_id,
                event_id: EventId::random(),
                created_at_ms: 6000,
                payload,
            })
            .send()
            .await?
            .error_for_status()?;
    }
    let mut next = spec.clone();
    next.session.session_dir = "/other".into();
    next.session.id = SessionId::random();
    next.run_name = None;
    next.continued_from = Some(spec.id);
    next.memo_title = "Check the second sample".into();
    next.id = RunId::random();
    next.is_test = true;
    let mut foreign = next.clone();
    foreign.session.compute_node_id = list[2].node_id;
    foreign.agent_node_id = list[2].node_id;
    assert!(
        post_event(submit(foreign))
            .send()
            .await?
            .status()
            .is_client_error()
    );
    let second = post_event(submit(next.clone()))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(first["tags"], json!(["baseline", "gpu"]));
    assert_eq!(first["is_test"], false);
    assert_eq!(second["tags"], json!(["baseline", "gpu", "test"]));
    assert_eq!(first["session_id"], second["session_id"]);
    assert_eq!(second["run_name"], "#2");
    let show = |tests: bool| client.get(format!("{api}/sessions/f3-search?include_tests={tests}"));
    let data = show(true)
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(data["run_count"], 2);
    assert_eq!(data["memo_title"], next.memo_title);
    assert_eq!(data["runs"][0]["memo_title"], spec.memo_title);
    assert_eq!(data["runs"][0]["memo_sha256"], spec.memo_sha256);
    assert_eq!(
        data["runs"][0]["session_dir"],
        json!(spec.session.session_dir)
    );
    assert_eq!(
        data["runs"][1]["session_dir"],
        json!(next.session.session_dir)
    );
    assert_eq!(data["dashboard_url"], "https://charts.example/s/f3-search");
    for kind in ["ALERT", "WAKE"] {
        assert!(
            data["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["kind"] == kind)
        );
    }
    let filtered = show(false)
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(filtered["run_count"], 1);
    assert_eq!(filtered["memo_title"], spec.memo_title);
    let status = client
        .get(format!("{api}/runs/baseline"))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(status["run_id"], spec.id.to_string());
    assert_eq!(status["command"], serde_json::json!(spec.command));
    assert!(data["runs"][0].get("command").is_none());
    let mark = |key: &str, test: bool| {
        client
            .post(format!("{api}/{key}/test"))
            .json(&json!({"is_test":test}))
    };
    let session_key = format!("sessions/{}", first["session_id"].as_str().unwrap());
    let run_key = format!("runs/{}", spec.id);
    for key in [&session_key, &run_key] {
        mark(key, true).send().await?.error_for_status()?;
        for collection in ["sessions", "runs", "wakes"] {
            let rows = client
                .get(format!("{api}/{collection}?include_tests=false"))
                .send()
                .await?
                .error_for_status()?
                .json::<Vec<Value>>()
                .await?;
            assert!(
                !rows
                    .iter()
                    .any(|r| r["session_name"] == "f3-search" || r["name"] == "f3-search")
            );
        }
        let visible = show(true)
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?;
        assert_eq!(visible["is_test"], true);
        assert_eq!(visible["runs"][0]["is_test"], true);
        assert_eq!(visible["runs"][1]["is_test"], true);
        mark(key, false).send().await?.error_for_status()?;
        let restored = show(false)
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?;
        assert_eq!(restored["run_count"], 1);
        assert_eq!(restored["runs"][0]["run_id"], spec.id.to_string());
    }
    let run_prefix = spec.id.to_string();
    let mutation = format!("{api}/targets/{}/tags", &run_prefix[..12]);
    let response = client
        .post(&mutation)
        .json(&json!({"tag":" Verified_1 "}))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(response["tags"], json!(["baseline", "gpu", "verified_1"]));
    assert!(
        client
            .post(&mutation)
            .json(&json!({"tag":"invalid tag"}))
            .send()
            .await?
            .status()
            .is_client_error()
    );
    let tagged = client
        .get(format!("{api}/runs?tag=VERIFIED_1"))
        .send()
        .await?
        .error_for_status()?
        .json::<Vec<Value>>()
        .await?;
    assert_eq!(tagged.len(), 1);
    assert_eq!(tagged[0]["run_id"], spec.id.to_string());
    let removed = client
        .delete(format!("{mutation}/verified_1"))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(removed["tags"], json!(["baseline", "gpu"]));
    client
        .post(format!("{api}/sessions/f3-search/tags"))
        .json(&json!({"tag":"research"}))
        .send()
        .await?
        .error_for_status()?;
    let tagged = client
        .get(format!("{api}/sessions?tag=research"))
        .send()
        .await?
        .error_for_status()?
        .json::<Vec<Value>>()
        .await?;
    assert_eq!(tagged.len(), 1);
    assert_eq!(tagged[0]["name"], "f3-search");
    client
        .delete(format!("{api}/sessions/f3-search/tags/research"))
        .send()
        .await?
        .error_for_status()?;
    let resumed = client
        .get(format!("{api}/runs/{}", next.id))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(resumed["command"], serde_json::json!(next.resume_cmd));
    assert_eq!(resumed["no_wake"], false);
    assert_eq!(resumed["wake"], next.wake_info());
    assert_eq!(resumed["wake"]["pane_id"], "w1:p2");
    assert_eq!(resumed["wake"]["label"], "a2-codex-pane2");
    client
        .post(format!("{api}/events"))
        .json(&Event {
            node_id: next.agent_node_id,
            event_id: EventId::random(),
            created_at_ms: 7000,
            payload: EventBody::Transition {
                stop_reason: None,
                run_id: next.id,
                event: RunEvent::Failed {
                    reason: Failure::Sandbox,
                },
                exit_code: None,
            },
        })
        .send()
        .await?
        .error_for_status()?;
    client
        .post(format!("{api}/sessions/f3-search/tags"))
        .json(&json!({"tag":"test"}))
        .send()
        .await?
        .error_for_status()?;
    let mut inherited = next.clone();
    inherited.id = RunId::random();
    inherited.is_test = false;
    inherited.tags = vec!["follow-up".into()];
    inherited.no_wake = true;
    inherited.reset_session = false;
    let receipt = post_event(submit(inherited.clone()))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(receipt["tags"], json!(["follow-up", "test"]));
    assert_eq!(receipt["is_test"], true);
    client
        .delete(format!("{api}/sessions/f3-search/tags/test"))
        .send()
        .await?
        .error_for_status()?;
    let inherited_status = client
        .get(format!("{api}/runs/{}", inherited.id))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(inherited_status["is_test"], true);
    assert_eq!(inherited_status["no_wake"], true);
    assert!(inherited_status["wake"].is_null());
    client
        .post(format!("{api}/events"))
        .json(&Event {
            node_id: inherited.agent_node_id,
            event_id: EventId::random(),
            created_at_ms: 8000,
            payload: EventBody::Transition {
                stop_reason: None,
                run_id: inherited.id,
                event: RunEvent::Failed {
                    reason: Failure::Sandbox,
                },
                exit_code: None,
            },
        })
        .send()
        .await?
        .error_for_status()?;
    close().send().await?.error_for_status()?;
    next.id = RunId::random();
    assert!(
        post_event(submit(next))
            .send()
            .await?
            .text()
            .await?
            .contains("closed")
    );
    let waiting = wakes
        .iter()
        .find(|w| w["state"] == "WAITING_QUOTA" && w["agent"] == "CODEX")
        .unwrap();
    let wake = waiting["id"].as_str().unwrap();
    let run = waiting["run_id"].as_str().unwrap();
    let control = |key: &str, action: &str, body: Value| {
        client
            .post(format!("{api}/wakes/{key}/{action}"))
            .json(&body)
            .send()
    };
    let account = json!({"account_id":"account-4"});
    let waking = wakes.iter().find(|w| w["state"] == "WAKING").unwrap()["id"]
        .as_str()
        .unwrap();
    assert!(
        control(waking, "account", account.clone())
            .await?
            .status()
            .is_client_error()
    );
    assert!(
        control(run, "account", json!({"account_id":" "}))
            .await?
            .status()
            .is_client_error()
    );
    let updated = control(&run[..12].to_uppercase(), "account", account.clone())
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(updated["wake_id"], wake);
    assert_eq!(updated["state"], "WAITING_QUOTA");
    let status = client
        .get(format!("{api}/runs/{run}"))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(status["account_id"], "account-4");
    // Wait for the quota provider to block the corrected account at 4% remaining.
    let mut blocked = false;
    for _ in 0..50 {
        let status = client
            .get(format!("{api}/runs/{run}"))
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?;
        if status["wakes"][0]["last_error"]
            .as_str()
            .is_some_and(|error| {
                error.contains("remaining 5h: 4.00%, weekly: 32.00% · required: 5%")
            })
        {
            blocked = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(blocked);
    // A manual force must enqueue exactly one delivery despite the quota wait.
    let forced = control(wake, "force", json!({}))
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(forced["state"], "WAKING");
    assert!(
        control(wake, "force", json!({}))
            .await?
            .status()
            .is_client_error()
    );
    let forced_status = client
        .get(format!("{api}/runs/{run}"))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(forced_status["wakes"][0]["attempts"], 1);
    let dismissed = control(&wake[..12], "dismiss", json!({}))
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(dismissed["state"], "ACKED");
    assert_eq!(dismissed["run_id"], run);
    assert!(
        control(wake, "account", account)
            .await?
            .status()
            .is_client_error()
    );
    control(waking, "dismiss", json!({}))
        .await?
        .error_for_status()?;
    // Older runs may only have their memo path available.
    let legacy =
        sqlx::SqlitePool::connect_with(sqlx::sqlite::SqliteConnectOptions::new().filename(&db))
            .await?;
    sqlx::query("UPDATE sessions SET session_dir=NULL WHERE id=?")
        .bind(first["session_id"].as_str())
        .execute(&legacy)
        .await?;
    sqlx::query("UPDATE runs SET spec=json_remove(spec,'$.session.session_dir'),memo_path='/legacy/memo.md' WHERE id=?")
        .bind(spec.id.to_string())
        .execute(&legacy)
        .await?;
    let legacy_status = client
        .get(format!("{api}/runs/{}", spec.id))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(legacy_status["session_dir"], "/legacy");
    legacy.close().await;
    drop(p);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", db.display()));
    }
    Ok(())
}

#[tokio::test]
async fn quota_error_reports_resolved_path_without_query() -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!(
        "http://{}/profiles/{{id}}/limits?token=secret",
        listener.local_addr()?
    );
    tokio::spawn(async move {
        axum::serve(listener, axum::Router::new()).await.unwrap();
    });
    let error = angel_drivers::HttpJsonQuotaProvider::new(url)
        .check("missing")
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("404 Not Found (/profiles/missing/limits)"),
        "{error}"
    );
    assert!(!error.contains("secret"));
    Ok(())
}
