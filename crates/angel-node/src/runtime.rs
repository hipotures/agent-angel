use angel_core::{protocol::*, *};
use angel_drivers::*;
use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, from_slice, json, to_vec};
use std::{
    collections::{BTreeMap, HashSet},
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
};
use tokio_tungstenite::{connect_async, tungstenite::Message};

mod memo;
mod queues;
mod telemetry;
pub mod update;
pub const DEFAULT: &str = include_str!("node.toml");
pub const WATCH_PROFILE: &str = "watch";
pub fn watch_policy() -> SandboxPolicy {
    SandboxPolicy {
        gpu: false,
        network: true,
        memory_max_bytes: 512 * 1024 * 1024,
        cpu_quota_pct: 100,
        tasks_max: 64,
        rlimit_as: None,
        rlimit_fsize: 64 * 1024 * 1024,
        rlimit_nofile: 1024,
        seccomp: "watch".into(),
        timeout_secs: None,
        progress: None,
    }
}
fn profile_policy(c: &Config, name: &str) -> Result<SandboxPolicy> {
    if name == WATCH_PROFILE {
        return Ok(c.profiles.get(name).cloned().unwrap_or_else(watch_policy));
    }
    c.profiles.get(name).cloned().context("unknown profile")
}
#[derive(Deserialize)]
pub struct Config {
    pub hub_url: String,
    pub driver: String,
    pub metrics_url: Option<String>,
    #[serde(default)]
    pub memo_roots: Vec<PathBuf>,
    #[serde(default)]
    pub share_queue_logs: bool,
    pub profiles: BTreeMap<String, SandboxPolicy>,
}
pub fn home() -> PathBuf {
    std::env::home_dir().expect("home")
}
pub fn config_dir() -> PathBuf {
    home().join(".config/agent-angel")
}
pub fn state() -> PathBuf {
    home().join(".local/state/agent-angel")
}
pub fn config() -> Result<Config> {
    let path = config_dir().join("node.toml");
    let mut c: Config = if path.exists() {
        toml::from_str(&fs::read_to_string(path)?)?
    } else {
        toml::from_str(DEFAULT)?
    };
    if let Ok(url) = env::var("A2_HUB_URL") {
        c.hub_url = url
    }
    if let Ok(d) = env::var("A2_DRIVER") {
        c.driver = d
    }
    for p in c.profiles.values() {
        p.validate()?;
    }
    Ok(c)
}
pub fn default_profile() -> String {
    if Path::new("/dev/nvidiactl").exists() {
        "gpu-session"
    } else {
        "cpu-strict"
    }
    .into()
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
pub fn atomic(p: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = p.with_extension(EventId::random().to_string());
    let mut f = fs::File::create_new(&tmp)?;
    let result = f
        .write_all(bytes)
        .and_then(|_| f.sync_all())
        .and_then(|_| fs::rename(&tmp, p));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    Ok(result?)
}
fn boot() -> String {
    fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default()
}
fn dir(id: RunId) -> PathBuf {
    state().join("runs").join(id.to_string())
}
fn spool() -> PathBuf {
    state().join("spool.jsonl")
}
#[derive(Serialize, Deserialize, Clone)]
struct Record {
    spec: RunSpec,
    status: RunState,
    boot: String,
    start: i64,
    #[serde(default)]
    order: u64,
    // Persist the event together with the state. If angeld exits after the
    // append but before clearing this field, the Hub deduplicates by ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_transition: Option<Event>,
}
impl Record {
    fn save(&self) -> Result<()> {
        atomic(&dir(self.spec.id).join("run.json"), &to_vec(self)?)
    }
    fn load(id: RunId) -> Result<Self> {
        Ok(from_slice(&fs::read(dir(id).join("run.json"))?)?)
    }
    fn path(&self) -> &Path {
        &self.spec.session.session_dir
    }
    fn stage_transition(
        &mut self,
        event: RunEvent,
        exit_code: Option<i32>,
        stop_reason: Option<String>,
    ) -> Result<()> {
        ensure!(self.pending_transition.is_none(), "unpublished transition");
        self.status = self.status.apply(event)?;
        self.pending_transition = Some(Event {
            node_id: self.spec.agent_node_id,
            event_id: EventId::random(),
            created_at_ms: now(),
            payload: EventBody::Transition {
                run_id: self.spec.id,
                event,
                exit_code,
                stop_reason,
            },
        });
        Ok(())
    }
    fn transition(&mut self, n: &Node, event: RunEvent, exit_code: Option<i32>) -> Result<()> {
        self.stage_transition(event, exit_code, None)?;
        self.publish(n)
    }
    fn publish(&mut self, n: &Node) -> Result<()> {
        let Some(event) = &self.pending_transition else {
            return Ok(());
        };
        ensure!(
            event.node_id == n.id
                && matches!(
                    event.payload, EventBody::Transition { run_id, .. } if run_id == self.spec.id
                ),
            "invalid pending transition for {}",
            self.spec.id
        );
        self.save()?;
        n.append(event)?;
        self.pending_transition = None;
        if let Err(e) = self.save() {
            eprintln!("clear delivered transition for {}: {e:#}", self.spec.id);
        }
        Ok(())
    }
    async fn publish_before_release(&mut self, n: &Node) {
        while let Err(e) = self.publish(n) {
            eprintln!("retry transition before releasing {}: {e:#}", self.spec.id);
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
}
fn memo_metadata(path: &Path) -> Result<(String, String)> {
    use sha2::{Digest, Sha256};
    let text = fs::read_to_string(path)?;
    let first = text
        .lines()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .context("empty memo")?;
    let title = first
        .strip_prefix("# ")
        .unwrap_or(first)
        .trim()
        .chars()
        .take(256)
        .collect();
    Ok((title, format!("{:x}", Sha256::digest(text.as_bytes()))))
}

type Active = BTreeMap<PathBuf, (RunId, Option<String>)>;
struct Node {
    launches: tokio::sync::Mutex<queues::Scheduler>,
    dispatch_gate: tokio::sync::RwLock<()>,
    operations: Arc<tokio::sync::RwLock<()>>,
    ready: tokio::sync::Notify,
    id: NodeId,
    c: Config,
    lock: Mutex<()>,
    active: Mutex<Active>,
    console: tokio::sync::Mutex<()>,
}
impl Node {
    fn emit(&self, payload: EventBody) -> Result<()> {
        self.emit_with_id(EventId::random(), payload)
    }
    fn emit_with_id(&self, event_id: EventId, payload: EventBody) -> Result<()> {
        self.append(&Event {
            node_id: self.id,
            event_id,
            created_at_ms: now(),
            payload,
        })
    }
    fn append(&self, e: &Event) -> Result<()> {
        let mut line = to_vec(e)?;
        line.push(b'\n');
        let _g = self.lock.lock().unwrap();
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(spool())?;
        let offset = f.metadata()?.len();
        if let Err(e) = f.write_all(&line) {
            // A partial line would make all subsequent retries unreadable.
            f.set_len(offset)?;
            return Err(e.into());
        }
        f.sync_data()?;
        Ok(())
    }
    async fn launch(self: &Arc<Self>, mut s: RunSpec) -> Result<RunId> {
        let mut scheduler = self.launches.lock().await;
        s.validate()?;
        s.tags = s.normalized_tags()?;
        s.is_test = s.tags.iter().any(|tag| tag == "test");
        ensure!(
            fs::read_to_string(state().join("approval")).is_ok_and(|v| v == self.c.hub_url),
            "node is not approved"
        );
        ensure!(s.agent_node_id == self.id, "foreign node");
        let path = s.session.session_dir.clone();
        ensure!(path.canonicalize()? == path, "noncanonical session");
        s.memo_path = path.join(&s.memo_path).canonicalize()?;
        ensure!(
            s.memo_path.starts_with(&path) && s.memo_path.is_file(),
            "invalid memo"
        );
        (s.memo_title, s.memo_sha256) = memo_metadata(&s.memo_path)?;
        let policy = profile_policy(&self.c, &s.profile)?;
        ensure!(
            !self.active.lock().unwrap().contains_key(&path)
                && !scheduler.pending.iter().any(|r| r.path() == path),
            "already running"
        );
        let a = control_dir(&path)?;
        if s.continued_from.is_some() {
            if a.join("pause").exists() {
                ensure!(
                    DiskInodeProbe.check_local(&path)?.status == Severity::Ok,
                    "resource alarm active"
                );
                FileA2Control.clear_pause(&path)?;
            }
            for marker in ["paused", "stopped"] {
                if a.join(marker).exists() {
                    fs::remove_file(a.join(marker))?;
                }
            }
        }
        for name in ["pause", "paused", "stop", "stopped"] {
            ensure!(!a.join(name).exists(), "pending marker {name}")
        }
        let session = a.join("session_id");
        if !s.named_session && session.exists() {
            ensure!(session.symlink_metadata()?.is_file(), "bad session id");
            s.session.id = from_slice(&fs::read(session)?)?
        } else if !s.named_session {
            write_marker(&path, "session_id", &serde_json::to_string(&s.session.id)?)?
        }
        let id = s.id;
        let mut cmd = Self::prepare(&s, &policy)?;
        let reset = s.console.clone().filter(|_| s.reset_session);
        if let Some(c) = &mut s.console {
            Terminal::new(&c.driver)?.bind_pane(c).await?;
        }
        let original_name = s.session.name.clone();
        // The Hub serializes named submissions against close and assigns the next step.
        // Never start a named run on a stale or unknown session.
        let event = Event {
            event_id: EventId::random(),
            node_id: self.id,
            created_at_ms: now(),
            payload: EventBody::Submitted {
                spec: Box::new(s.clone()),
            },
        };
        let url = format!(
            "{}/api/v1/{}",
            self.c.hub_url.trim_end_matches('/'),
            if s.queue.is_some() {
                "queued-submissions"
            } else {
                "submissions"
            }
        );
        let client = reqwest::Client::new();
        let post_submission = || {
            client
                .post(&url)
                .timeout(Duration::from_secs(8))
                .json(&event)
                .send()
        };
        let mut result = post_submission().await;
        // A dropped reply is safe to retry with the same event ID.
        if result.as_ref().is_err_and(|e| !e.is_connect()) {
            result = post_submission().await;
        }
        let registered = match result {
            Ok(response) if response.status().is_success() => {
                let data = response.json::<Value>().await?;
                s.session.id = serde_json::from_value(data["session_id"].clone())?;
                s.session.name = serde_json::from_value(data["session_name"].clone())?;
                s.run_name = serde_json::from_value(data["run_name"].clone())?;
                if let Some(tags) = data.get("tags") {
                    s.tags = serde_json::from_value(tags.clone())?;
                }
                if let Some(test) = data["is_test"].as_bool() {
                    s.is_test = test;
                }
                true
            }
            Ok(response)
                if s.queue.is_none() && !s.named_session && response.status().as_u16() == 404 =>
            {
                false
            }
            Err(e) if s.queue.is_none() && !s.named_session && e.is_connect() => false,
            Ok(response) => bail!("submission refused: {}", response.text().await?),
            Err(e) => return Err(e.into()),
        };
        if original_name != s.session.name {
            cmd = Self::prepare(&s, &policy)?;
        }
        fs::create_dir(dir(id))?;
        let rec = Record {
            order: scheduler
                .pending
                .iter()
                .map(|r| r.order)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .context("queue order overflow")?,
            pending_transition: None,
            status: if s.queue.is_some() {
                RunState::Queued
            } else {
                RunState::Submitted
            },
            spec: s,
            start: now(),
            boot: boot(),
        };
        rec.save()?;
        if !registered {
            self.emit(EventBody::Submitted {
                spec: Box::new(rec.spec.clone()),
            })?;
        }
        // Never await this gate while holding launches. During a handover
        // even the first job in a new queue must wait for the next daemon.
        let dispatch = self.dispatch_gate.try_read().ok();
        if let Some(name) = &rec.spec.queue
            && (dispatch.is_none()
                || scheduler.held.contains(name)
                || scheduler
                    .pending
                    .iter()
                    .any(|r| r.spec.queue == rec.spec.queue)
                || self
                    .active
                    .lock()
                    .unwrap()
                    .values()
                    .any(|(_, q)| q == &rec.spec.queue))
        {
            scheduler.pending.push_back(rec);
            self.ready.notify_one();
        } else {
            self.start(rec, policy, cmd)?;
        }
        // Reset the submitting turn once, never a later turn at dispatch time.
        if let Some(c) = reset {
            let n = self.clone();
            let operation = n.operations.clone().try_read_owned()?;
            tokio::spawn(async move {
                let _operation = operation;
                let _g = n.console.lock().await;
                if let Err(e) =
                    send(&c, Agent(c.agent).reset_command(), Duration::from_secs(120)).await
                {
                    eprintln!("reset {id}: {e}")
                }
            });
        }
        Ok(id)
    }
    fn prepare(s: &RunSpec, policy: &SandboxPolicy) -> Result<CommandSpec> {
        let path = &s.session.session_dir;
        let mut base = super::command(s)?;
        if s.profile == WATCH_PROFILE {
            return Ok(wrap_host_watch(base, policy)?);
        }
        if let Some(ProgressChannel::File { relative_path }) = &policy.progress {
            base.env.insert(
                "A2_HEARTBEAT".into(),
                path.join(relative_path).display().to_string(),
            );
        }
        Ok(SystemdBwrapDriver.wrap(base, policy)?)
    }
    fn start(
        self: &Arc<Self>,
        mut rec: Record,
        policy: SandboxPolicy,
        cmd: CommandSpec,
    ) -> Result<()> {
        let path = rec.path().to_owned();
        let id = rec.spec.id;
        let mut proc = std::process::Command::new(&cmd.argv[0]);
        proc.args(&cmd.argv[1..]).stdin(std::process::Stdio::null());
        super::pipe_output(&mut proc);
        // A restart after spawning must not dispatch the same job twice.
        rec.boot = boot();
        rec.status = RunState::Submitted;
        rec.start = now();
        rec.save()?;
        let child = match proc.spawn() {
            Ok(p) => p,
            Err(e) => {
                rec.transition(
                    self,
                    RunEvent::Failed {
                        reason: Failure::Sandbox,
                    },
                    None,
                )?;
                return Err(e.into());
            }
        };
        self.active
            .lock()
            .unwrap()
            .insert(path, (id, rec.spec.queue.clone()));
        if let Err(e) = rec.transition(self, RunEvent::Started, None) {
            eprintln!("record start {id}: {e:#}");
        }
        self.watch(rec, policy, Some(child));
        Ok(())
    }
    async fn dispatch(self: &Arc<Self>) {
        loop {
            self.ready.notified().await;
            let _dispatch = self.dispatch_gate.read().await;
            let mut scheduler = self.launches.lock().await;
            while fs::read_to_string(state().join("approval")).is_ok_and(|v| v == self.c.hub_url) {
                let Some(mut rec) = scheduler.take_ready(&self.active.lock().unwrap()) else {
                    break;
                };
                let prepared = (|| -> Result<_> {
                    let policy = profile_policy(&self.c, &rec.spec.profile)?;
                    let path = rec.path();
                    ensure!(
                        path.canonicalize()? == path
                            && rec.spec.memo_path.canonicalize()? == rec.spec.memo_path
                            && memo_metadata(&rec.spec.memo_path)?.1 == rec.spec.memo_sha256,
                        "queued inputs changed"
                    );
                    let control = control_dir(path)?;
                    for marker in ["stop", "stopped", "pause", "paused"] {
                        ensure!(!control.join(marker).exists(), "pending marker {marker}");
                    }
                    Ok((policy.clone(), Self::prepare(&rec.spec, &policy)?))
                })();
                match prepared {
                    Ok((policy, cmd)) => {
                        if let Err(e) = self.start(rec, policy, cmd) {
                            eprintln!("queue start: {e:#}")
                        }
                    }
                    Err(e) => {
                        eprintln!("queue preparation: {e:#}");
                        if let Err(e) = rec.transition(
                            self,
                            RunEvent::Failed {
                                reason: Failure::Sandbox,
                            },
                            None,
                        ) {
                            eprintln!("queue failure: {e:#}");
                        }
                    }
                }
            }
        }
    }
    fn watch(self: &Arc<Self>, rec: Record, p: SandboxPolicy, child: Option<std::process::Child>) {
        let n = self.clone();
        let path = rec.path().to_owned();
        tokio::spawn(async move {
            if let Err(e) = monitor(&n, rec, p, child).await {
                // A failed wait is not evidence that the process has exited.
                eprintln!(
                    "monitor for {} failed, keeping queue blocked: {e:#}",
                    path.display()
                );
                return;
            }
            n.active.lock().unwrap().remove(&path);
            n.ready.notify_one();
        });
    }
    async fn action(self: &Arc<Self>, cmd: &protocol::Command) -> Result<()> {
        let id = cmd.run_id;
        let mut scheduler = self.launches.lock().await;
        let r = Record::load(id)?;
        if r.status == RunState::Queued {
            ensure!(
                matches!(cmd.action, Action::Stop { .. }),
                "queued run can only be stopped"
            );
            scheduler.cancel(self, id, None)?;
            return Ok(());
        }
        drop(scheduler);
        let path = r.path();
        if r.status.terminal()
            && matches!(
                cmd.action,
                Action::Pause { .. } | Action::Unpause | Action::Stop { .. }
            )
        {
            bail!("run already finished")
        }
        match &cmd.action {
            Action::Pause { reason } => FileA2Control.request_pause(path, reason)?,
            Action::Unpause => {
                ensure!(!dir(id).join("unsafe").exists(), "resource alarm active");
                FileA2Control.clear_pause(path)?
            }
            Action::Stop { force: false, .. } => FileA2Control.request_stop(path)?,
            Action::Stop { force: true, .. } => {
                fs::write(dir(id).join("forced"), "")?;
                kill(id).await?
            }
            Action::Continue { no_wake } => {
                let checkpoint = control_dir(path)?.join("checkpoint.json");
                ensure!(
                    checkpoint.symlink_metadata()?.is_file(),
                    "checkpoint required"
                );
                let _: Value = from_slice(&fs::read(checkpoint)?)?;
                let alive = if !no_wake && let Some(c) = &r.spec.console {
                    Terminal::new(&c.driver)?.is_alive(c).await?
                } else {
                    false
                };
                self.launch(super::resume(&r.spec, r.status, true, alive, *no_wake)?)
                    .await?;
            }
            Action::WakeAgent { wake_id, context } => {
                ensure!(!r.spec.no_wake && context.run_id == id, "wake disabled");
                let _g = tokio::time::timeout(Duration::from_secs(15), self.console.lock()).await?;
                let c = r.spec.console.context("console missing")?;
                atomic(&dir(id).join("wake"), &to_vec(wake_id)?)?;
                // Give guarded_within a small grace window to return its own
                // diagnostic timeout error before the outer safety timeout fires,
                // staying under the Hub's 120s WAKING lease (15s + 95s + 5s = 115s).
                tokio::time::timeout(
                    angel_drivers::DELIVERY_TIMEOUT + Duration::from_secs(5),
                    send(
                        &c,
                        &Agent(c.agent).format_wakeup(context),
                        angel_drivers::DELIVERY_TIMEOUT,
                    ),
                )
                .await??;
            }
            Action::ClearConsole => bail!("reset only allowed locally at submit"),
        }
        Ok(())
    }
}
async fn send(c: &ConsoleRef, text: &str, timeout: Duration) -> Result<()> {
    Ok(Terminal::new(&c.driver)?
        .guarded_within(c, text, timeout)
        .await?)
}
fn scope(id: RunId) -> String {
    format!("a2-run-{id}.scope")
}
async fn kill(id: RunId) -> Result<()> {
    ensure!(
        tokio::process::Command::new("systemctl")
            .args(["--user", "stop", &scope(id)])
            .status()
            .await?
            .success(),
        "scope stop failed"
    );
    Ok(())
}
async fn group(id: RunId) -> Result<Option<PathBuf>> {
    let output = tokio::time::timeout(
        Duration::from_secs(8),
        tokio::process::Command::new("systemctl")
            .args([
                "--user",
                "show",
                "--property=LoadState,ActiveState,ControlGroup",
                "--no-pager",
                &scope(id),
            ])
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    let properties = std::str::from_utf8(&output.stdout)?;
    group_status(
        id,
        properties,
        output.status.success(),
        &String::from_utf8_lossy(&output.stderr),
    )
}

fn group_status(
    id: RunId,
    properties: &str,
    success: bool,
    stderr: &str,
) -> Result<Option<PathBuf>> {
    let property = |name| {
        properties
            .lines()
            .filter_map(|line| line.split_once('='))
            .find_map(|(key, value)| (key == name).then_some(value))
    };
    if property("LoadState") == Some("not-found") {
        return Ok(None);
    }
    ensure!(success, "systemd status unavailable: {}", stderr.trim());
    if matches!(property("ActiveState"), Some("inactive" | "failed")) {
        return Ok(None);
    }
    let line = property("ControlGroup").context("systemd ControlGroup missing")?;
    ensure!(
        line.starts_with('/') && line.ends_with(&scope(id)),
        "systemd ControlGroup unavailable"
    );
    Ok(Some(
        Path::new("/sys/fs/cgroup").join(line.trim_start_matches('/')),
    ))
}
fn summary(r: &Record, reason: &str, metrics: &Value, peak: u64) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let log = dir(r.spec.id);
    let mut tail = vec![];
    if let Ok(mut f) = fs::File::open(log.join("stderr.log")) {
        let size = f.metadata()?.len();
        f.seek(SeekFrom::Start(size.saturating_sub(2048)))?;
        f.read_to_end(&mut tail)?;
    }
    let lines = String::from_utf8_lossy(&tail);
    let text = format!(
        "run={} {:?} {reason}\nelapsed={}s peak_vram={peak}\nmetrics={metrics}\nlogs={}\n{}",
        r.spec.id,
        r.status,
        (now() - r.start) / 1000,
        log.display(),
        lines
            .lines()
            .rev()
            .take(8)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n")
    );
    let text = text.lines().take(20).collect::<Vec<_>>().join("\n");
    atomic(&log.join("summary.txt"), text.as_bytes())?;
    write_marker(r.path(), "summary.txt", &text)?;
    Ok(())
}
async fn monitor(
    n: &Node,
    mut r: Record,
    p: SandboxPolicy,
    mut child: Option<std::process::Child>,
) -> Result<()> {
    use std::os::unix::process::ExitStatusExt;
    let id = r.spec.id;
    let mut wait = child.take().map(|mut c| {
        tokio::task::spawn_blocking(move || {
            if let Err(e) = super::logs::drain(&mut c, &dir(id), super::logs::DEFAULT_CHUNK_BYTES) {
                eprintln!("logs: {e}")
            }
            c.wait()
        })
    });
    let path = r.path().to_owned();
    let mut metrics = json!({});
    let mut peak = 0;
    let mut alarms = HashSet::new();
    let telemetry_marker = dir(id).join("telemetry-rejected");
    let mut telemetry_reported = telemetry_marker.is_file();
    if let Ok(bytes) = fs::read(&telemetry_marker)
        && let Ok(details) = serde_json::from_slice::<Value>(&bytes)
    {
        metrics["telemetry_rejected"] = details;
    }
    let gpu = GpuNvmlProbe::default();
    let mut failure = None;
    let mut xid = if p.gpu { Some(xid_events()) } else { None };
    let mut heartbeat = SystemTime::now();
    let mut progress_value = None;
    let mut resource_availability =
        telemetry::Availability::load(dir(id).join("resource-outage.json"));
    let mut visualis_availability = telemetry::Availability::load_with_legacy(
        dir(id).join("visualis-outage.json"),
        dir(id).join("mv-outage.json"),
    );
    let mut publishes_visualis = visualis_availability.has_outage();
    let mut last = None;
    let exit = loop {
        if let Some(task) = wait.as_mut()
            && task.is_finished()
        {
            let s = task.await??;
            break s.code().or_else(|| s.signal().map(|v| 128 + v));
        }
        if p.timeout_secs
            .is_some_and(|s| (now() - r.start) / 1000 >= s as i64)
        {
            let _ = kill(id).await;
            failure = Some(Failure::Timeout);
        }
        let paused = FileA2Control.is_paused(&path).unwrap_or(false);
        // A temporary storage failure must never detach the child or allow
        // another job on its queue. Keep polling health and retry in order.
        if let Err(e) = r.publish(n) {
            eprintln!("retry transition {id}: {e:#}");
        } else if paused != (r.status == RunState::Paused) {
            heartbeat = SystemTime::now();
            if let Err(e) = r.transition(
                n,
                if paused {
                    RunEvent::PausedMarkerCreated
                } else {
                    RunEvent::PausedMarkerRemoved
                },
                None,
            ) {
                eprintln!("record pause state {id}: {e:#}");
            }
        }
        if last.is_none_or(|t: Instant| t.elapsed() >= Duration::from_secs(30)) {
            last = Some(Instant::now());
            let mut resource_errors = json!({});
            let cg = match group(id).await {
                Ok(Some(cg)) => cg,
                Ok(None) if wait.is_none() => {
                    failure = Some(Failure::ProcessCrash);
                    break None;
                }
                Ok(None) => {
                    resource_errors["systemd"] =
                        json!("scope unavailable while the wrapper is running");
                    PathBuf::from("/nonexistent")
                }
                Err(e) => {
                    resource_errors["systemd"] = json!(e.to_string());
                    PathBuf::from("/nonexistent")
                }
            };
            if resource_errors["systemd"].is_null() {
                let cpu = fs::read_to_string(cg.join("cpu.stat"))
                    .ok()
                    .and_then(|stat| {
                        stat.lines().find_map(|line| {
                            line.strip_prefix("usage_usec ")?.trim().parse::<u64>().ok()
                        })
                    });
                metrics["cpu_usage_usec"] = json!(cpu);
                if cpu.is_none() {
                    resource_errors["cpu"] = json!("cpu.stat usage_usec unavailable");
                }
            } else {
                metrics["cpu_usage_usec"] = Value::Null;
            }
            let pid = fs::read_to_string(cg.join("cgroup.procs"))
                .ok()
                .and_then(|s| s.lines().last()?.parse().ok())
                .unwrap_or_default();
            let ctx = ProbeContext {
                run_id: id,
                session_dir: &path,
                pid,
                paused,
                cgroup: &cg,
            };
            let mut probes: Vec<&dyn HealthProbe> = if p.seccomp == "watch" {
                vec![&CgroupOomProbe]
            } else {
                vec![&DiskInodeProbe, &CgroupOomProbe, &FdLeakProbe]
            };
            if p.gpu {
                probes.push(&gpu)
            }
            let progress;
            if let Some(channel) = &p.progress {
                let relative_path = match channel {
                    ProgressChannel::File { relative_path } => relative_path.clone(),
                    ProgressChannel::UnixSocket { .. } => PathBuf::from(".a2/heartbeat"),
                    ProgressChannel::Http { url } => {
                        if !paused
                            && let Ok(resp) = reqwest::Client::new()
                                .get(url)
                                .timeout(Duration::from_secs(2))
                                .send()
                                .await
                            && resp.status().is_success()
                            && let Ok(v) = resp.json::<Value>().await
                            && let Some(value) = v.get("heartbeat")
                            && !value.is_null()
                            && progress_value.as_ref() != Some(value)
                        {
                            heartbeat = SystemTime::now();
                            progress_value = Some(value.clone());
                        }
                        PathBuf::from(".a2/heartbeat")
                    }
                };
                progress = MetricsHeartbeatProbe {
                    start: heartbeat,
                    path: relative_path,
                };
                probes.push(&progress)
            }
            if let Some(rx) = &mut xid
                && let Ok(event) = rx.try_recv()
            {
                let report = ProbeReport {
                    status: Severity::Critical,
                    code: "GPU_XID".into(),
                    summary: event.clone(),
                    details_json: json!(event),
                };
                metrics["xid"] = json!(event);
                let _ = FileA2Control.request_pause(&path, "GPU_XID");
                let _ = summary(&r, "GPU_XID", &metrics, peak);
                if let Err(e) = n.emit(EventBody::Alert { run_id: id, report }) {
                    eprintln!("record XID alert {id}: {e:#}");
                }
            }
            let mut danger = false;
            for probe in probes {
                let mut report = match probe.check(&ctx).await {
                    Ok(v) => v,
                    Err(e) => {
                        metrics[probe.name()] = json!({"error":e.to_string()});
                        if probe.name() == "nvml" {
                            resource_errors["nvml"] = json!(e.to_string());
                        }
                        continue;
                    }
                };
                metrics[probe.name()] = report.details_json.clone();
                peak = peak.max(report.details_json["vram"].as_u64().unwrap_or_default());
                if report.status == Severity::Ok {
                    alarms.remove(&report.code);
                    continue;
                }
                let code = report.code.clone();
                let disk = code.starts_with("LOW_");
                if disk {
                    danger = true;
                    let _ = fs::write(dir(id).join("unsafe"), &code);
                }
                let hard = report.status == Severity::Critical;
                if hard && (disk || code == "OOM") {
                    failure = Some(match code.as_str() {
                        "LOW_INODES" => Failure::LowInodes,
                        "LOW_DISK" => Failure::LowDisk,
                        _ => Failure::Oom,
                    });
                    let _ = kill(id).await;
                }
                if alarms.insert(code.clone()) {
                    if !hard || !disk {
                        let _ = FileA2Control.request_pause(&path, &code);
                    }
                    if disk && !hard {
                        let top = top(&path, code == "LOW_INODES").await;
                        report.details_json["top"] = json!(top);
                        metrics["top"] = json!(top);
                    }
                    let _ = summary(&r, &code, &metrics, peak);
                    if let Err(e) = n.emit(EventBody::Alert { run_id: id, report }) {
                        eprintln!("record alert {id}: {e:#}");
                    }
                }
            }
            if !danger {
                let _ = fs::remove_file(dir(id).join("unsafe"));
            }
            metrics["resource_errors"] = resource_errors.clone();
            if p.seccomp != "watch"
                && let Some((event_id, report)) =
                    resource_availability.observe(now(), "resources", &resource_errors)
            {
                metrics["resource_telemetry"] = report.details_json.clone();
                let _ = summary(&r, &report.code, &metrics, peak);
                match n.emit_with_id(event_id, EventBody::Alert { run_id: id, report }) {
                    Ok(()) => resource_availability.mark_reported(),
                    Err(e) => eprintln!("telemetry alert: {e}"),
                }
            }
            if p.seccomp == "none"
                && !telemetry_reported
                && let Some(report) = telemetry::rejection(&r).await
            {
                metrics["telemetry_rejected"] = report.details_json.clone();
                let _ = summary(&r, &report.code, &metrics, peak);
                // Reserve the run UUID as the event ID for its one telemetry alert.
                // Hub deduplication also covers crashes between emit and marker.
                match n.emit_with_id(EventId(id.0), EventBody::Alert { run_id: id, report }) {
                    Ok(()) => {
                        telemetry_reported = true;
                        if let Err(e) =
                            atomic(&telemetry_marker, &to_vec(&metrics["telemetry_rejected"])?)
                        {
                            eprintln!("telemetry alert marker: {e}");
                        }
                    }
                    Err(e) => eprintln!("telemetry alert: {e}"),
                }
            }
            if let Some(url) = &n.c.metrics_url {
                let errors = match telemetry::health_url(url, &home()) {
                    Ok(url) => match reqwest::Client::new()
                        .get(url)
                        .timeout(Duration::from_secs(2))
                        .send()
                        .await
                    {
                        Ok(response) if response.status().is_success() => json!({}),
                        Ok(response) => {
                            json!({"visualis_source":format!("HTTP {}", response.status())})
                        }
                        Err(e) => json!({"visualis_source":e.without_url().to_string()}),
                    },
                    Err(e) => json!({"visualis_source":e.to_string()}),
                };
                metrics["visualis_source"] = json!(errors == json!({}));
                publishes_visualis |= p.seccomp == "none" && telemetry::uses_visualis(&r);
                if publishes_visualis
                    && let Some((event_id, report)) =
                        visualis_availability.observe(now(), "visualis", &errors)
                {
                    metrics["visualis_telemetry"] = report.details_json.clone();
                    let _ = summary(&r, &report.code, &metrics, peak);
                    match n.emit_with_id(event_id, EventBody::Alert { run_id: id, report }) {
                        Ok(()) => visualis_availability.mark_reported(),
                        Err(e) => eprintln!("telemetry alert: {e}"),
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    };
    let event = if dir(id).join("forced").exists() {
        if alarms.contains("HUNG") {
            RunEvent::HungTerminated
        } else {
            RunEvent::Failed {
                reason: Failure::OperatorStop,
            }
        }
    } else if let Some(reason) = failure {
        RunEvent::Failed { reason }
    } else {
        match exit {
            Some(75) => RunEvent::Stopped,
            Some(0) if path.join(".a2/stopped").is_file() => RunEvent::Stopped,
            Some(0) => RunEvent::Completed,
            Some(137) => RunEvent::Failed {
                reason: Failure::Oom,
            },
            _ => RunEvent::Failed {
                reason: Failure::ExitCode,
            },
        }
    };
    r.publish_before_release(n).await;
    r.stage_transition(event, exit, None)?;
    if let Err(e) = summary(&r, &format!("exit={exit:?} {event:?}"), &metrics, peak) {
        eprintln!("summary: {e}")
    }
    r.publish_before_release(n).await;
    Ok(())
}
fn approval(n: &Node, status: NodeState) -> Result<()> {
    let path = state().join("approval");
    if status == NodeState::Approved {
        if fs::read_to_string(&path).ok().as_ref() != Some(&n.c.hub_url) {
            atomic(&path, n.c.hub_url.as_bytes())?;
            n.ready.notify_one();
        }
    } else if path.exists() {
        fs::remove_file(path)?;
    }
    Ok(())
}
async fn session(n: &Arc<Node>) -> Result<()> {
    let caps = ["/dev/nvidiactl", "/usr/bin/bwrap"]
        .into_iter()
        .filter(|s| Path::new(s).exists())
        .map(String::from)
        .chain([n.c.driver.clone(), QUEUE_CAPABILITY.to_owned()])
        .chain((!n.c.memo_roots.is_empty()).then(|| MEMO_CAPABILITY.to_owned()))
        .collect();
    let enroll = Enrollment {
        node_id: n.id,
        hostname: queues::hostname(),
        capabilities: caps,
    };
    let hub = n.c.hub_url.trim_end_matches('/');
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()?;
    let reply = client
        .post(format!("{hub}{ENROLL}"))
        .json(&enroll)
        .send()
        .await?
        .error_for_status()?
        .json::<EnrollmentReply>()
        .await?;
    approval(n, reply.status)?;
    ensure!(
        matches!(reply.status, NodeState::Approved | NodeState::Disabled),
        "node {:?}",
        reply.status
    );
    let (mut socket, _) = connect_async(format!("{}{}", hub.replacen("http", "ws", 1), WS)).await?;
    socket
        .send(Message::Text(
            serde_json::to_string(&NodeFrame::Hello(enroll))?.into(),
        ))
        .await?;
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    let mut heartbeat = Instant::now();
    let mut heard = Instant::now();
    let mut status = reply.status;
    loop {
        tokio::select! {
        _=tick.tick()=>{
        ensure!(heard.elapsed()<Duration::from_secs(60),"lost WS");
        if heartbeat.elapsed()>=Duration::from_secs(30){n.emit(EventBody::Heartbeat)?;heartbeat=Instant::now();}
        for _ in 0..64{
        let first={let _g=n.lock.lock().unwrap();fs::read_to_string(spool())?.lines().next().map(str::to_owned)};
        let Some(line)=first else{break};
        let e:Event=serde_json::from_str(&line)?;
        let receipt=client.post(format!("{hub}{EVENTS}")).json(&e).send().await?.error_for_status()?.json::<EventReceipt>().await?;
        ensure!(receipt.event_id==e.event_id,"wrong receipt");
        let _g=n.lock.lock().unwrap();let data=fs::read_to_string(spool())?;
        atomic(&spool(),data.split_once('\n').context("spool")?.1.as_bytes())?;
        }
        },
        msg=socket.next()=>{
        heard=Instant::now();
        let m=msg.context("WS closed")??;
        if m.is_close(){bail!("closed")}
        if let Message::Text(t)=m{
        match serde_json::from_str::<HubFrame>(&t)?{
        HubFrame::Status(s)=>{status=s.status;approval(n,status)?;ensure!(status!=NodeState::Revoked,"revoked")},
        HubFrame::Queue{request_id,request} if status==NodeState::Approved=>{
            let result=match n.operations.try_read() {
                Ok(_operation)=>queues::request(n,request,true).await,
                Err(_)=>Err(anyhow::anyhow!("angeld is restarting for an update, retry shortly")),
            };
            let reply=result.unwrap_or_else(|e|QueueReply::Error{message:format!("{e:#}")});
            socket.send(Message::Text(serde_json::to_string(&NodeFrame::Queue{request_id,reply})?.into())).await?;
        },
        HubFrame::ReadMemo{request_id,run_id} if status==NodeState::Approved && !n.c.memo_roots.is_empty()=>{
            let node=n.clone();
            let memo=tokio::task::spawn_blocking(move || memo::read(&node,run_id)).await?.ok();
            socket.send(Message::Text(serde_json::to_string(&NodeFrame::Memo{request_id,memo})?.into())).await?;
        },
        HubFrame::Command(cmd) if status==NodeState::Approved=>{
        // Leave the command unclaimed until the new node can handle it.
        let operation=n.operations.clone().read_owned().await;
        let n=n.clone();tokio::spawn(async move{
        let _operation=operation;
        let log=state().join("commands").join(cmd.command_id.to_string());
        let error=match fs::File::create_new(&log){
        Ok(_)=>{let e=n.action(&cmd).await.err().map(|e|e.to_string());let _=atomic(&log,&json!(e).to_string().into_bytes());e},
        Err(_)=>fs::read(&log).ok().and_then(|v|from_slice(&v).ok()).unwrap_or_else(||Some("command interrupted".into()))
        };
        if let Err(e)=n.emit(EventBody::CommandResult{command_id:cmd.command_id,error}){eprintln!("result: {e}")}
        });
        },
        _=>{}
        }
        }
        }
        }
    }
}
pub async fn local(body: Value) -> Result<Value> {
    let mut stream = UnixStream::connect(state().join("socket"))
        .await
        .context("angeld unavailable")?;
    stream.write_all(format!("{body}\n").as_bytes()).await?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).await?;
    let value: Value = serde_json::from_str(&line)?;
    if let Some(e) = value["error"].as_str() {
        bail!("{e}")
    }
    Ok(value)
}
async fn handle(n: &Arc<Node>, data: &str) -> Result<Value> {
    let v: Value = serde_json::from_str(data)?;
    if let Some(req) = v.get("queue_request") {
        let reply = queues::request(n, serde_json::from_value(req.clone())?, false).await?;
        return Ok(serde_json::to_value(reply)?);
    }
    if let Some(id) = v.get("ack") {
        let run_id: RunId = serde_json::from_value(id.clone())?;
        let wake_id = from_slice(&fs::read(dir(run_id).join("wake")).context("no wake")?)?;
        n.emit(EventBody::Ack { run_id, wake_id })?;
        return Ok(json!({"acked":run_id}));
    }
    let spec: RunSpec = serde_json::from_value(
        v.get("queued_submission")
            .or_else(|| v.get("submission"))
            .cloned()
            .unwrap_or(v),
    )?;
    let id = n.launch(spec).await?;
    let record = Record::load(id)?;
    let saved = record.spec;
    let hostname = queues::hostname();
    let wake = saved.wake_info();
    Ok(
        json!({"hostname":hostname,"run_id":id,"state":record.status,"queue":saved.queue,"is_test":saved.is_test,"tags":saved.tags,"session_id":saved.session.id,"session_name":saved.session.name,"run_name":saved.run_name,"memo_title":saved.memo_title,"no_wake":saved.no_wake,"wake":wake}),
    )
}
pub async fn daemon() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(state())?;
    fs::set_permissions(state(), fs::Permissions::from_mode(0o700))?;
    let lock = fs::File::create(state().join("lock"))?;
    lock.try_lock()?;
    for name in ["commands", "runs"] {
        fs::create_dir_all(state().join(name))?;
    }
    fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(spool())?;
    let sock = state().join("socket");
    let _ = fs::remove_file(&sock);
    let listener = UnixListener::bind(sock)?;
    let n = Arc::new(Node {
        launches: tokio::sync::Mutex::new(queues::Scheduler::default()),
        dispatch_gate: tokio::sync::RwLock::new(()),
        operations: Arc::new(tokio::sync::RwLock::new(())),
        ready: tokio::sync::Notify::new(),
        id: super::node_id(&state())?,
        c: config()?,
        lock: Mutex::new(()),
        active: Mutex::new(Active::new()),
        console: tokio::sync::Mutex::new(()),
    });
    for d in fs::read_dir(state().join("runs"))? {
        let file = d?.path().join("run.json");
        if !file.exists() {
            continue;
        }
        let mut rec: Record = from_slice(&fs::read(file)?)?;
        rec.publish(&n)?;
        if rec.status.terminal() {
            continue;
        }
        if rec.status == RunState::Queued {
            n.launches.lock().await.pending.push_back(rec);
            continue;
        }
        if rec.boot != boot() || matches!(group(rec.spec.id).await, Ok(None)) {
            let reason = if rec.boot != boot() {
                Failure::HostReboot
            } else {
                Failure::ProcessCrash
            };
            let _ = summary(&rec, &format!("{reason:?}"), &json!({}), 0);
            rec.transition(&n, RunEvent::Failed { reason }, None)?;
        } else {
            let policy = profile_policy(&n.c, &rec.spec.profile)?;
            n.active
                .lock()
                .unwrap()
                .insert(rec.path().to_owned(), (rec.spec.id, rec.spec.queue.clone()));
            n.watch(rec, policy, None);
        }
    }
    n.launches.lock().await.restore()?;
    let worker = n.clone();
    n.ready.notify_one();
    tokio::spawn(async move { worker.dispatch().await });
    let hub = n.clone();
    tokio::spawn(async move {
        loop {
            if let Err(e) = session(&hub).await {
                eprintln!("hub: {e}")
            }
            tokio::time::sleep(Duration::from_secs(5)).await
        }
    });
    loop {
        let (stream, _) = listener.accept().await?;
        let n = n.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            if let Ok(1..) = reader.read_line(&mut line).await {
                if update::handle(&n, &line, &mut reader).await {
                    return;
                }
                let operation = n.operations.try_read();
                let reply = if operation.is_ok() {
                    handle(&n, &line)
                        .await
                        .unwrap_or_else(|e| json!({"error":e.to_string()}))
                } else {
                    json!({"error":"angeld is restarting for an update, retry shortly"})
                };
                let _ = reader
                    .get_mut()
                    .write_all(format!("{reply}\n").as_bytes())
                    .await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_systemd_does_not_imply_finished_scope() {
        let id = RunId::random();
        assert!(group_status(id, "", false, "Failed to connect to bus").is_err());
        assert!(
            group_status(
                id,
                "LoadState=loaded\nActiveState=active\nControlGroup=",
                true,
                ""
            )
            .is_err()
        );
        assert_eq!(
            group_status(
                id,
                "LoadState=not-found\nActiveState=inactive\nControlGroup=",
                false,
                ""
            )
            .unwrap(),
            None
        );
        let unit = scope(id);
        let output =
            format!("LoadState=loaded\nActiveState=active\nControlGroup=/user.slice/{unit}");
        assert_eq!(
            group_status(id, &output, true, "").unwrap(),
            Some(Path::new("/sys/fs/cgroup/user.slice").join(unit))
        );
    }
    #[test]
    fn memo_metadata_is_bounded_and_hashes_the_original_bytes() -> Result<()> {
        let path = env::temp_dir().join(RunId::random().to_string());
        fs::write(&path, "abc")?;
        assert_eq!(
            memo_metadata(&path)?.1,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        fs::write(&path, format!(" \n\t# {}\nsecret", "ą".repeat(300)))?;
        let (title, hash) = memo_metadata(&path)?;
        assert_eq!(title, "ą".repeat(256));
        fs::write(&path, format!(" \n\t# {}\nother", "ą".repeat(300)))?;
        assert_ne!(hash, memo_metadata(&path)?.1);
        fs::write(&path, "  \n\t")?;
        assert!(memo_metadata(&path).is_err());
        fs::remove_file(path)?;
        Ok(())
    }
}
