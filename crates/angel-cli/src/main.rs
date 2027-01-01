mod human;
mod queue;
mod setup;
use human::human;
mod shim;
use angel_core::{protocol::*, *};
use angel_drivers::Terminal;
use angel_node::runtime::*;
use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Parser, Subcommand};
use serde_json::{Value, json};
use std::{env, fs, path::PathBuf};

const SKILL: &str = include_str!("../../../skills/a2/SKILL.md");
#[derive(Parser)]
#[command(
    name = "a2",
    version,
    about = "Run and supervise scientific jobs on Agent Angel nodes"
)]
struct Cli {
    #[arg(long, global = true)]
    json: bool,
    #[arg(long, short = 'y', global = true)]
    yes: bool,
    #[command(subcommand)]
    cmd: Cmd,
}
#[derive(Args)]
struct Scope {
    #[arg(long,value_name="ID|HOSTNAME",conflicts_with_all=["account","global"])]
    node: Option<String>,
    #[arg(long, conflicts_with = "global")]
    account: Option<String>,
    #[arg(long)]
    global: bool,
}
#[derive(Subcommand)]
enum Cmd {
    /// Print the bundled agent skill file and exit.
    #[command(long_flag = "skill")]
    Skill,
    Daemon,
    Install {
        #[arg(long)]
        hub_url: Option<String>,
        #[arg(long)]
        driver: Option<String>,
        /// Schedule a background update if this node is busy.
        #[arg(long, conflicts_with = "wait")]
        defer: bool,
        /// Wait for active workloads and hand the queue to the new daemon.
        #[arg(long)]
        wait: bool,
    },
    Doctor {
        #[arg(long)]
        verify_sandbox: bool,
    },
    /// Submit a local job. Arguments after -- are passed without a shell.
    Submit {
        /// Stable research session slug (ASCII letters, digits, hyphens and underscores).
        #[arg(long)]
        session: Option<String>,
        /// Start automatically in this node-local FIFO queue (one running job per queue).
        #[arg(long)]
        queue: Option<String>,
        /// Run name. Defaults to the next numbered step.
        #[arg(long)]
        name: Option<String>,
        /// Alias for --tag test (hidden by default in the dashboard).
        #[arg(long = "test")]
        is_test: bool,
        /// Assign a tag (repeatable).
        #[arg(long = "tag", value_parser = normalize_tag)]
        tags: Vec<String>,
        #[arg(long)]
        memo: PathBuf,
        #[arg(long)]
        session_dir: PathBuf,
        #[arg(long)]
        profile: Option<String>,
        /// Clear the calling pane's chat (/clear, or /new for Codex) after the turn ends. Omit for interactive work and tests.
        #[arg(long)]
        reset_session: bool,
        #[arg(long)]
        account: Option<String>,
        #[arg(long)]
        /// JSON argv array used when resuming from the checkpoint.
        resume_cmd: Option<String>,
        #[arg(long, conflicts_with = "reset_session")]
        no_wake: bool,
        /// Force wake binding even when the agent or multiplexer cannot be auto-detected (set A2_AGENT and A2_DRIVER/--account if needed).
        #[arg(long, conflicts_with = "no_wake")]
        force_wake: bool,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Watch a host command (with network access, outside bwrap) or HTTP URL and wake the calling pane when it finishes.
    Watch {
        /// Optional research session slug. Omit to isolate each watch in its own session.
        #[arg(long)]
        session: Option<String>,
        /// Descriptive watch name (defaults to the URL or command basename).
        #[arg(long)]
        name: Option<String>,
        /// Alias for --tag test (hidden by default in the dashboard).
        #[arg(long = "test")]
        is_test: bool,
        /// Assign a tag (repeatable).
        #[arg(long = "tag", value_parser = normalize_tag)]
        tags: Vec<String>,
        /// Optional memo file. Auto-generated in the watch directory if omitted.
        #[arg(long)]
        memo: Option<PathBuf>,
        /// Optional working directory. Defaults to a dedicated directory under ~/.local/state/agent-angel/watches/.
        #[arg(long)]
        session_dir: Option<PathBuf>,
        /// Poll this HTTP/HTTPS URL until it returns a matching status (default 2xx).
        #[arg(long, conflicts_with = "command")]
        url: Option<String>,
        /// Exact HTTP status code required for --url (defaults to any 2xx response).
        #[arg(long, requires = "url")]
        expect_status: Option<u16>,
        /// Polling interval in seconds for --url.
        #[arg(long, default_value_t = 10)]
        interval: u64,
        /// Optional timeout in seconds for --url or the watched command.
        #[arg(long)]
        timeout: Option<u64>,
        /// Clear the calling pane's chat (/clear, or /new for Codex) after the turn ends.
        #[arg(long)]
        reset_session: bool,
        #[arg(long)]
        account: Option<String>,
        #[arg(long, conflicts_with = "reset_session")]
        no_wake: bool,
        /// Force wake binding even when the agent or multiplexer cannot be auto-detected.
        #[arg(long, conflicts_with = "no_wake")]
        force_wake: bool,
        #[arg(last = true)]
        command: Vec<String>,
    },
    #[command(hide = true)]
    WatchProbe {
        #[arg(long)]
        url: String,
        #[arg(long, default_value_t = 10)]
        interval: u64,
        #[arg(long, default_value_t = 1800)]
        timeout: u64,
        #[arg(long)]
        expect_status: Option<u16>,
    },
    Ack {
        id: String,
    },
    /// Show stdout, stderr or summary logs for a local run (defaults to the most recently started run).
    Logs {
        /// Run ID, UUID prefix, or run name. Defaults to the newest started run on this node.
        id: Option<String>,
        /// Show stderr.log instead of stdout.log.
        #[arg(long, conflicts_with = "summary")]
        stderr: bool,
        /// Show summary.txt instead of stdout.log.
        #[arg(long, conflicts_with = "stderr")]
        summary: bool,
        /// Number of trailing lines to print (0 = entire file).
        #[arg(short = 'n', long, default_value_t = 100)]
        lines: usize,
        /// Stream new log output as it is written.
        #[arg(short = 'f', long)]
        follow: bool,
    },
    /// List, reorder and hold work queues. Use -i for interactive controls.
    #[command(visible_alias = "q")]
    Queue(queue::Options),
    Status {
        #[arg(long,conflicts_with_all=["node","id"])]
        all: bool,
        #[arg(long, conflicts_with = "id")]
        node: Option<String>,
        /// Maximum number of runs to show in human output (0 = unlimited).
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Hide test runs in human output.
        #[arg(long)]
        no_tests: bool,
        /// Show all columns without truncation or row limit.
        #[arg(long)]
        wide: bool,
        id: Option<String>,
    },
    History {
        #[arg(long)]
        node: Option<String>,
        #[arg(long)]
        session: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    Pause {
        id: String,
        #[arg(long)]
        reason: Option<String>,
    },
    Unpause {
        id: String,
    },
    Stop {
        id: String,
        #[arg(long)]
        reason: String,
        #[arg(long)]
        force: bool,
    },
    Continue {
        id: String,
        #[arg(long)]
        no_wake: bool,
    },
    Drain {
        #[command(flatten)]
        scope: Scope,
        #[arg(long, default_value = "operator")]
        reason: String,
    },
    /// Remove one drain by ID, or all drains when omitted.
    Undrain {
        id: Option<String>,
    },
    #[command(name = "session")]
    Sessions {
        #[command(subcommand)]
        action: SessionAction,
    },
    Node {
        #[command(subcommand)]
        action: Nodes,
    },
    /// Add or remove run and session tags.
    Tag {
        #[command(subcommand)]
        action: TagCommand,
    },
    Wakes,
    /// Show current agent quota limits reported by the Hub's quota provider.
    Quotas {
        /// Show only the calling pane's agent and account.
        #[arg(long = "self")]
        only_self: bool,
        /// Include disabled profiles (by default only enabled profiles are shown).
        #[arg(long)]
        include_disabled: bool,
        /// Override the account or profile ID used with --self.
        #[arg(long)]
        account: Option<String>,
    },
    /// Manage an outstanding wake by run name, run ID or wake ID.
    Wake {
        #[command(subcommand)]
        action: WakeCommand,
    },
    /// Show remote command outcomes, including rejection reasons.
    Commands,
}
#[derive(Subcommand)]
enum TagCommand {
    Add(TagTarget),
    #[command(alias = "remove")]
    Rm(TagTarget),
}
#[derive(Args)]
struct TagTarget {
    run_or_session: String,
    #[arg(value_parser = normalize_tag)]
    tag: String,
    /// Resolve the identifier as a session.
    #[arg(long)]
    session: bool,
}
#[derive(Subcommand)]
enum WakeCommand {
    /// Close a wake without changing the run.
    Dismiss { run_or_wake_id: String },
    /// Retry a queued wake with a different quota account.
    SetAccount {
        run_or_wake_id: String,
        account_id: String,
    },
}
#[derive(Subcommand)]
enum SessionAction {
    List,
    Show { name: String },
    Close { name: String },
}
#[derive(Subcommand)]
enum Nodes {
    List {
        #[arg(long)]
        pending: bool,
    },
    Approve {
        #[arg(conflicts_with = "all", required_unless_present = "all")]
        #[arg(value_name = "ID|HOSTNAME")]
        id: Option<String>,
        #[arg(long)]
        all: bool,
    },
    Disable {
        #[arg(value_name = "ID|HOSTNAME")]
        id: String,
    },
    Enable {
        #[arg(value_name = "ID|HOSTNAME")]
        id: String,
    },
    Revoke {
        #[arg(value_name = "ID|HOSTNAME")]
        id: String,
    },
}
fn confirm(yes: bool) -> Result<()> {
    if !yes {
        eprintln!("Confirm [y/N]");
        let mut s = String::new();
        std::io::stdin().read_line(&mut s)?;
        ensure!(matches!(s.trim(), "y" | "yes"), "cancelled")
    }
    Ok(())
}
fn segment(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}
async fn resolve_console(
    c: &Config,
    no_wake: bool,
    force_wake: bool,
    account: Option<String>,
) -> Result<Option<ConsoleRef>> {
    if no_wake {
        return Ok(None);
    }
    let mut target = match Terminal::new(setup::current_driver(c))?
        .detect_current()
        .await
    {
        Ok(target) => target,
        Err(error) if setup::is_unidentified_pane_error(&error.to_string()) => {
            if force_wake {
                bail!(
                    "--force-wake could not auto-detect the agent in this pane; set A2_AGENT=claude|codex|gemini|agy (and A2_DRIVER=herdr|tmux or --account=<id> if needed)"
                );
            }
            bail!(
                "no agent detected in this pane (looks like a plain shell console); wakes do not work in a shell. Re-run with --no-wake, or pass --force-wake with A2_AGENT=claude|codex|gemini|agy (and --account=<id> if needed)"
            );
        }
        Err(error) => return Err(error.into()),
    };
    if let Some(a) = account {
        target.account_id = a;
    }
    ensure!(
        !target.account_id.trim().is_empty(),
        "cannot detect account for wakeup; set --account or A2_ACCOUNT (or pass --no-wake from a shell)"
    );
    Ok(Some(target))
}
async fn watch_probe(
    url: String,
    interval_secs: u64,
    timeout_secs: u64,
    expect_status: Option<u16>,
) -> Result<Value> {
    let parsed = reqwest::Url::parse(&url).context("invalid --url")?;
    ensure!(
        matches!(parsed.scheme(), "http" | "https"),
        "--url must use http or https"
    );
    let interval = std::time::Duration::from_secs(interval_secs.max(1));
    let timeout = std::time::Duration::from_secs(timeout_secs.max(1));
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()?;
    let stop_file = PathBuf::from(".a2/stop");
    let started = std::time::Instant::now();
    loop {
        if stop_file.exists() {
            eprintln!("watch stopped via .a2/stop");
            std::process::exit(75);
        }
        let last_detail = match client.get(parsed.clone()).send().await {
            Ok(resp) => {
                let code = resp.status().as_u16();
                let ok = expect_status.map_or_else(|| resp.status().is_success(), |want| code == want);
                if ok {
                    let elapsed = started.elapsed().as_secs();
                    eprintln!("watch ok: HTTP {code} after {elapsed}s");
                    return Ok(json!({"url":url,"status":code,"elapsed_secs":elapsed}));
                }
                format!("HTTP {code}")
            }
            Err(err) => err.without_url().to_string(),
        };
        if started.elapsed() >= timeout {
            bail!("watch timed out after {}s (last: {last_detail})", started.elapsed().as_secs());
        }
        let remaining = timeout.saturating_sub(started.elapsed());
        tokio::time::sleep(interval.min(remaining)).await;
    }
}
async fn run_logs(
    id: Option<String>,
    stderr: bool,
    summary: bool,
    lines: usize,
    follow: bool,
    as_json: bool,
) -> Result<Value> {
    use std::io::{Read, Seek, SeekFrom, Write};
    ensure!(!(follow && as_json), "--follow cannot be combined with --json");
    let runs_dir = state().join("runs");
    ensure!(runs_dir.is_dir(), "no local runs found in {}", runs_dir.display());
    struct LocalRun {
        id: String,
        name: Option<String>,
        state: String,
        start: i64,
        dir: PathBuf,
    }
    let mut runs = Vec::new();
    for entry in fs::read_dir(&runs_dir)? {
        let entry = entry?;
        let dir = entry.path();
        let meta = dir.join("run.json");
        if !meta.is_file() {
            continue;
        }
        let Ok(bytes) = fs::read(&meta) else {
            continue;
        };
        let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let run_id = val["spec"]["id"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| entry.file_name().to_string_lossy().into_owned());
        runs.push(LocalRun {
            id: run_id,
            name: val["spec"]["run_name"].as_str().map(str::to_owned),
            state: val["status"].as_str().unwrap_or("UNKNOWN").to_owned(),
            start: val["start"].as_i64().unwrap_or(0),
            dir,
        });
    }
    ensure!(!runs.is_empty(), "no local runs found in {}", runs_dir.display());
    let chosen = if let Some(query) = id.as_deref() {
        let needle = query.trim().to_ascii_lowercase();
        let mut matches: Vec<_> = runs
            .iter()
            .filter(|r| r.id.to_ascii_lowercase().starts_with(&needle))
            .collect();
        if matches.is_empty() {
            matches = runs
                .iter()
                .filter(|r| r.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(query.trim())))
                .collect();
        }
        match matches.as_slice() {
            [one] => *one,
            [] => bail!("no local run matches '{query}'"),
            many => {
                let ids: Vec<_> = many
                    .iter()
                    .map(|r| r.id.chars().take(8).collect::<String>())
                    .collect();
                bail!("ambiguous run '{query}': matches {}", ids.join(", "));
            }
        }
    } else {
        runs.iter()
            .max_by_key(|r| r.start)
            .context("no local runs found")?
    };
    let filename = if summary {
        "summary.txt"
    } else if stderr {
        "stderr.log"
    } else {
        "stdout.log"
    };
    let log_path = chosen.dir.join(filename);
    let read_tail = |path: &std::path::Path| -> Result<(String, u64)> {
        let mut file = fs::File::open(path)?;
        let len = file.metadata()?.len();
        let mut content = String::new();
        // Bound non-zero tail reads to 4 MiB so huge rotated logs stay snappy.
        let skip = if lines == 0 {
            0
        } else {
            len.saturating_sub(4 * 1024 * 1024)
        };
        if skip > 0 {
            file.seek(SeekFrom::Start(skip))?;
        }
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)?;
        content.push_str(&String::from_utf8_lossy(&buf));
        if skip > 0
            && let Some(pos) = content.find('\n')
        {
            content.drain(..=pos);
        }
        let selected = if lines == 0 {
            content
        } else {
            let mut tail: Vec<&str> = content.lines().collect();
            let start = tail.len().saturating_sub(lines);
            tail.drain(..start);
            let mut out = tail.join("\n");
            if !out.is_empty() {
                out.push('\n');
            }
            out
        };
        Ok((selected, len))
    };
    if as_json {
        ensure!(
            log_path.is_file(),
            "{} not found for run {}",
            filename,
            &chosen.id[..chosen.id.len().min(8)]
        );
        let (text, _) = read_tail(&log_path)?;
        return Ok(json!({
            "run_id": chosen.id,
            "run_name": chosen.name,
            "state": chosen.state,
            "file": filename,
            "path": log_path,
            "content": text,
        }));
    }
    let short_id: String = chosen.id.chars().take(8).collect();
    let label = chosen.name.as_deref().unwrap_or(&short_id);
    eprintln!("==> {short_id} ({label}, {}) · {filename} <==", chosen.state);
    let mut pos = if log_path.is_file() {
        let (text, len) = read_tail(&log_path)?;
        if !text.is_empty() {
            print!("{text}");
            let _ = std::io::stdout().flush();
        } else if !stderr
            && !summary
            && chosen
                .dir
                .join("stderr.log")
                .metadata()
                .is_ok_and(|m| m.len() > 0)
        {
            eprintln!("({filename} is empty; pass --stderr to inspect stderr.log)");
        }
        len
    } else if follow {
        0
    } else {
        if !stderr
            && !summary
            && chosen
                .dir
                .join("stderr.log")
                .metadata()
                .is_ok_and(|m| m.len() > 0)
        {
            bail!("{filename} not found for {short_id} (stderr.log has output; pass --stderr)");
        }
        bail!("{filename} not found for {short_id}");
    };
    if follow {
        loop {
            if let Ok(mut file) = fs::File::open(&log_path)
                && let Ok(meta) = file.metadata()
            {
                if meta.len() < pos {
                    pos = 0;
                }
                if meta.len() > pos && file.seek(SeekFrom::Start(pos)).is_ok() {
                    let mut chunk = Vec::new();
                    if file.read_to_end(&mut chunk).is_ok() && !chunk.is_empty() {
                        let _ = std::io::stdout().write_all(&chunk);
                        let _ = std::io::stdout().flush();
                        pos += chunk.len() as u64;
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }
    Ok(Value::Null)
}
async fn execute(cli: Cli) -> Result<Value> {
    use Cmd::*;
    if matches!(cli.cmd, Daemon) {
        daemon().await?;
        return Ok(Value::Null);
    }
    if let Logs {
        id,
        stderr,
        summary,
        lines,
        follow,
    } = cli.cmd
    {
        return run_logs(id, stderr, summary, lines, follow, cli.json).await;
    }
    if let WatchProbe {
        url,
        interval,
        timeout,
        expect_status,
    } = cli.cmd
    {
        return watch_probe(url, interval, timeout, expect_status).await;
    }
    if let Install {
        hub_url,
        driver,
        defer,
        wait,
    } = cli.cmd
    {
        confirm(cli.yes)?;
        return setup::install(hub_url, driver, defer, wait);
    }
    let c = config()?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()?;
    let base = format!("{}{API}", c.hub_url.trim_end_matches('/'));
    let get = |s: &str| client.get(format!("{base}/{s}"));
    let post = |s: &str| client.post(format!("{base}/{s}")).json(&json!({}));
    let req = match cli.cmd {
        Daemon | Install { .. } | Skill | WatchProbe { .. } | Logs { .. } => unreachable!(),
        Queue(options) => return queue::run(options, client, base, cli.yes, cli.json).await,
        Doctor { verify_sandbox } => return setup::doctor(&c, verify_sandbox).await,
        Sessions { action } => match action {
            SessionAction::List => get("sessions"),
            SessionAction::Show { name } => get(&format!("sessions/{}", segment(&name))),
            SessionAction::Close { name } => post(&format!("sessions/{}/close", segment(&name))),
        },
        Watch {
            session,
            name,
            is_test,
            mut tags,
            memo,
            session_dir,
            url,
            expect_status,
            interval,
            timeout,
            reset_session,
            account,
            no_wake,
            force_wake,
            command,
        } => {
            ensure!(
                url.is_some() || !command.is_empty(),
                "pass --url <URL> or a command after --"
            );
            let run_id = RunId::random();
            let console = resolve_console(&c, no_wake, force_wake, account).await?;
            let node = angel_node::node_id(&state())?;
            let (watch_argv, summary_label) = if let Some(target_url) = url {
                let parsed = reqwest::Url::parse(&target_url).context("invalid --url")?;
                ensure!(
                    matches!(parsed.scheme(), "http" | "https"),
                    "--url must use http or https"
                );
                let exe = std::env::current_exe()
                    .unwrap_or_else(|_| PathBuf::from("a2"))
                    .to_string_lossy()
                    .into_owned();
                let mut argv = vec![
                    exe,
                    "watch-probe".into(),
                    "--url".into(),
                    target_url.clone(),
                    "--interval".into(),
                    interval.max(1).to_string(),
                    "--timeout".into(),
                    timeout.unwrap_or(1800).max(1).to_string(),
                ];
                if let Some(code) = expect_status {
                    argv.push("--expect-status".into());
                    argv.push(code.to_string());
                }
                let host = parsed.host_str().unwrap_or("url");
                let summary = format!("Watch HTTP endpoint {host}{}", parsed.path());
                (argv, summary)
            } else {
                let mut argv = Vec::new();
                if let Some(secs) = timeout {
                    argv.push("timeout".into());
                    argv.push(secs.max(1).to_string());
                }
                argv.extend(command.iter().cloned());
                let joined = command.join(" ");
                let clipped: String = joined.chars().take(180).collect();
                (argv, format!("Watch command: {clipped}"))
            };
            let dir = match session_dir {
                Some(d) => d.canonicalize()?,
                None => {
                    let d = state().join("watches").join(run_id.to_string());
                    fs::create_dir_all(&d)?;
                    d.canonicalize()?
                }
            };
            let memo_path = match memo {
                Some(m) => m,
                None => {
                    let path = dir.join("memo.md");
                    if !path.exists() {
                        let line: String = summary_label.chars().take(240).collect();
                        fs::write(&path, format!("{line}\n"))?;
                    }
                    PathBuf::from("memo.md")
                }
            };
            let named_session = session.is_some();
            if is_test {
                tags.push("test".into());
            }
            if !tags.iter().any(|t| t == "watch") {
                tags.push("watch".into());
            }
            tags.sort();
            tags.dedup();
            let short_id = &run_id.to_string()[..8];
            let spec = RunSpec {
                queue: None,
                named_session,
                run_name: name.or_else(|| Some(format!("watch-{short_id}"))),
                memo_title: String::new(),
                memo_sha256: String::new(),
                is_test: tags.iter().any(|tag| tag == "test"),
                tags,
                id: run_id,
                session: Session {
                    id: if named_session {
                        SessionId(uuid::Uuid::nil())
                    } else {
                        SessionId::random()
                    },
                    name: session.unwrap_or_else(|| format!("watch-{short_id}")),
                    compute_node_id: node,
                    session_dir: dir,
                },
                agent_node_id: node,
                command: watch_argv,
                resume_cmd: None,
                profile: angel_node::runtime::WATCH_PROFILE.into(),
                memo_path,
                console,
                reset_session,
                no_wake,
                continued_from: None,
            };
            spec.validate()?;
            return local(json!({"submission": spec})).await;
        }
        Ack { id } => {
            let key = if uuid::Uuid::try_parse(&id).is_ok() {
                id
            } else {
                let response = get(&format!("runs/{}", segment(&id))).send().await?;
                if !response.status().is_success() {
                    bail!("{}", response.text().await?)
                }
                response.json::<Value>().await?["run_id"]
                    .as_str()
                    .context("missing run ID")?
                    .to_owned()
            };
            return local(json!({"ack":key})).await;
        }
        Submit {
            session,
            queue,
            name,
            is_test,
            mut tags,
            memo,
            session_dir,
            profile,
            account,
            reset_session,
            command,
            resume_cmd,
            no_wake,
            force_wake,
        } => {
            let path = session_dir.canonicalize()?;
            let node = angel_node::node_id(&state())?;
            let console = resolve_console(&c, no_wake, force_wake, account).await?;
            let named_session = session.is_some();
            if is_test {
                tags.push("test".into());
            }
            tags.sort();
            tags.dedup();
            let spec = RunSpec {
                queue,
                named_session,
                run_name: name,
                memo_title: String::new(),
                memo_sha256: String::new(),
                is_test: tags.iter().any(|tag| tag == "test"),
                tags,
                id: RunId::random(),
                session: Session {
                    id: if named_session {
                        SessionId(uuid::Uuid::nil())
                    } else {
                        SessionId::random()
                    },
                    name: session.unwrap_or_else(|| {
                        path.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned()
                    }),
                    compute_node_id: node,
                    session_dir: path,
                },
                agent_node_id: node,
                command,
                resume_cmd: resume_cmd.map(|s| serde_json::from_str(&s)).transpose()?,
                profile: profile.unwrap_or_else(default_profile),
                memo_path: memo,
                console,
                reset_session,
                no_wake,
                continued_from: None,
            };
            spec.validate()?;
            // An old daemon must not silently ignore the new session/name fields.
            return local(if spec.queue.is_some() {
                json!({"queued_submission":spec})
            } else {
                json!({"submission":spec})
            })
            .await;
        }
        Status { id: Some(id), .. } => get(&format!("runs/{}", segment(&id))),
        Status { node, all, .. } => get("runs").query(&[(
            "node",
            node.or_else(|| {
                if all {
                    None
                } else {
                    fs::read_to_string(state().join("node_id"))
                        .ok()
                        .map(|s| s.trim().into())
                }
            }),
        )]),
        History {
            node,
            session,
            limit,
        } => get("runs").query(&[
            ("node", node),
            ("session", session),
            ("limit", Some(limit.to_string())),
        ]),
        Pause { id, reason } => {
            post(&format!("runs/{}/pause", segment(&id))).json(&json!({"reason":reason}))
        }
        Unpause { id } => post(&format!("runs/{}/unpause", segment(&id))),
        Stop { id, force, reason } => {
            if force {
                confirm(cli.yes)?
            }
            post(&format!("runs/{}/stop", segment(&id)))
                .json(&json!({"force":force,"reason":reason}))
        }
        Continue { id, no_wake } => {
            post(&format!("runs/{}/continue", segment(&id))).json(&json!({"no_wake":no_wake}))
        }
        Tag { action } => {
            let (target, add) = match action {
                TagCommand::Add(target) => (target, true),
                TagCommand::Rm(target) => (target, false),
            };
            let kind = if target.session {
                "sessions"
            } else {
                "targets"
            };
            let path = format!("{kind}/{}/tags", segment(&target.run_or_session));
            if add {
                post(&path).json(&json!({"tag":target.tag}))
            } else {
                client.delete(format!("{base}/{path}/{}", segment(&target.tag)))
            }
        }
        Wakes => get("wakes"),
        Quotas {
            only_self,
            include_disabled,
            account,
        } => {
            let mut req = get("quotas");
            if include_disabled {
                req = req.query(&[("include_disabled", "true")]);
            }
            if only_self {
                let target = Terminal::new(setup::current_driver(&c))?
                    .detect_current()
                    .await
                    .map_err(|error| {
                        if setup::is_unidentified_pane_error(&error.to_string()) {
                            anyhow::anyhow!(
                                "no agent detected in this pane; run `a2 quotas` without --self to view all enabled accounts, or set A2_AGENT"
                            )
                        } else {
                            error.into()
                        }
                    })?;
                let acct = account.unwrap_or(target.account_id);
                ensure!(
                    !acct.trim().is_empty(),
                    "cannot detect account for this pane; pass --account or set A2_ACCOUNT"
                );
                let agent_name = match target.agent {
                    AgentType::Codex => "codex",
                    AgentType::ClaudeCode => "claude",
                    AgentType::Gemini => "gemini",
                    AgentType::Antigravity => "antigravity",
                };
                req = req.query(&[("account", acct), ("agent", agent_name.to_owned())]);
            } else if let Some(acct) = account {
                req = req.query(&[("account", acct)]);
            }
            req
        }
        Wake { action } => match action {
            WakeCommand::Dismiss { run_or_wake_id } => {
                post(&format!("wakes/{}/dismiss", segment(&run_or_wake_id)))
            }
            WakeCommand::SetAccount {
                run_or_wake_id,
                account_id,
            } => post(&format!("wakes/{}/account", segment(&run_or_wake_id)))
                .json(&json!({"account_id":account_id})),
        },
        Commands => get("commands"),
        Node { action } => match action {
            Nodes::List { pending } => {
                get("nodes").query(&[("status", pending.then_some("PENDING"))])
            }
            Nodes::Approve { id, all } => {
                if all {
                    confirm(cli.yes)?
                }
                ensure!(
                    id.as_deref() != Some("all"),
                    "use --all to approve every pending node"
                );
                post(&format!(
                    "nodes/{}/approve",
                    segment(&id.unwrap_or("all".into()))
                ))
            }
            Nodes::Disable { id } => post(&format!("nodes/{}/disable", segment(&id))),
            Nodes::Enable { id } => post(&format!("nodes/{}/enable", segment(&id))),
            Nodes::Revoke { id } => {
                confirm(cli.yes)?;
                post(&format!("nodes/{}/revoke", segment(&id)))
            }
        },
        Drain { scope, reason } => {
            let scope = if let Some(name) = scope.node {
                let rows = get("nodes").send().await?.json::<Vec<Value>>().await?;
                let matches: Vec<_> = rows
                    .iter()
                    .filter(|v| {
                        v["id"]
                            .as_str()
                            .is_some_and(|id| id.starts_with(&name.to_ascii_lowercase()))
                            || v["hostname"] == name
                    })
                    .collect();
                ensure!(matches.len() == 1, "missing or ambiguous node");
                DrainScope::Node(serde_json::from_value(matches[0]["id"].clone())?)
            } else if let Some(a) = scope.account {
                DrainScope::Account(a)
            } else {
                DrainScope::Global
            };
            post("drains").json(&DrainRequest { scope, reason })
        }
        Undrain { id } => client.delete(format!(
            "{base}/drains/{}",
            segment(&id.unwrap_or("all".into()))
        )),
    };
    let response = req.send().await?;
    if !response.status().is_success() {
        bail!("{} {}", response.status(), response.text().await?)
    }
    Ok(response.json().await?)
}
fn main() -> std::process::ExitCode {
    let mut args = env::args().collect::<Vec<_>>();
    if args[0].ends_with("angeld") {
        args.insert(1, "daemon".into())
    }
    if args.get(1).is_some_and(|s| s == "_exec") {
        eprintln!("{:?}", shim::exec(&args[2..]));
        return std::process::ExitCode::FAILURE;
    }
    let cli = match Cli::try_parse_from(&args) {
        Ok(v) => v,
        Err(e) if e.use_stderr() && args.iter().any(|a| a == "--json") => {
            println!(
                "{}",
                json!({"schema_version":1,"ok":false,"error":{"code":"USAGE","message":e.to_string()}})
            );
            return std::process::ExitCode::from(2);
        }
        Err(e) => e.exit(),
    };
    let json = cli.json;
    let status_opts = match &cli.cmd {
        Cmd::Status {
            limit,
            no_tests,
            wide,
            id: None,
            ..
        } => Some(human::StatusOptions {
            limit: *limit,
            no_tests: *no_tests,
            wide: *wide,
        }),
        _ => None,
    };
    if matches!(cli.cmd, Cmd::Skill) {
        if json {
            println!("{}", json!({"schema_version":1,"ok":true,"data":SKILL}));
        } else {
            print!("{SKILL}");
        }
        return std::process::ExitCode::SUCCESS;
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let custom_output = matches!(cli.cmd, Cmd::Logs { .. } | Cmd::Queue(_));
    match rt.block_on(execute(cli)) {
        Ok(v) => {
            if json {
                println!("{}", json!({"schema_version":1,"ok":true,"data":v}))
            } else if let (Some(opts), Some(rows)) = (status_opts, v.as_array()) {
                human::runs_compact(rows, opts)
            } else if !custom_output {
                human(&v)
            }
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            if json {
                println!(
                    "{}",
                    json!({"schema_version":1,"ok":false,"error":{"code":"A2_ERROR","message":format!("{e:#}")}})
                )
            } else {
                eprintln!("{e:#}")
            }
            std::process::ExitCode::FAILURE
        }
    }
}
