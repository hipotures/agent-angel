use super::{DELIVERY_TIMEOUT, Delivery, composer::ComposerState, delivery_within, err};
use angel_core::*;
use serde_json::Value;
use std::{
    env, fs,
    time::{Duration, Instant},
};

pub struct Agent(pub AgentType);
pub type ClaudeCodeAdapter = Agent;
pub type CodexAdapter = Agent;
pub type AntigravityAdapter = Agent;
#[async_trait::async_trait]
impl AgentAdapter for Agent {
    async fn detect_account(&self, pid: u32, env: &Environment) -> Result<Option<String>> {
        if let Some(id) = env.get("A2_ACCOUNT").filter(|id| !id.trim().is_empty()) {
            return Ok(Some(id.clone()));
        }
        let data = fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
        let vars = String::from_utf8_lossy(&data);
        let var = |name: &str| {
            vars.split('\0')
                .filter_map(|s| s.split_once('='))
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.to_owned())
                .or_else(|| env.get(name).cloned())
        };
        if let Some(account) = var("A2_ACCOUNT").filter(|id| !id.trim().is_empty()) {
            return Ok(Some(account));
        }
        if self.0 == AgentType::Antigravity {
            // The supported status command reports the signed-in email without
            // exposing OAuth credentials. Preserve the selected process's account
            // storage and keyring environment when several profiles are in use.
            let mut command = tokio::process::Command::new("agy");
            command.args(["login", "--status"]).kill_on_drop(true);
            for name in [
                "HOME",
                "XDG_CONFIG_HOME",
                "XDG_DATA_HOME",
                "XDG_CACHE_HOME",
                "XDG_STATE_HOME",
                "DBUS_SESSION_BUS_ADDRESS",
            ] {
                if let Some(value) = var(name) {
                    command.env(name, value);
                }
            }
            command.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
            let Ok(Ok(output)) =
                tokio::time::timeout(Duration::from_secs(5), command.output()).await
            else {
                return Ok(None);
            };
            if !output.status.success() {
                return Ok(None);
            }
            let stdout = String::from_utf8_lossy(&output.stdout);
            return Ok(stdout.lines().find_map(|line| {
                let email = line
                    .trim()
                    .strip_prefix("Signed in as ")?
                    .split_whitespace()
                    .next()?;
                let (local, domain) = email.split_once('@')?;
                (!local.is_empty()
                    && !domain.is_empty()
                    && !domain.contains('@')
                    && !email.chars().any(char::is_control))
                .then(|| email.to_owned())
            }));
        }
        let home = var("HOME")
            .map(std::path::PathBuf::from)
            .or_else(std::env::home_dir)
            .ok_or(Error::Invalid("home"))?;
        let (file, fields) = match self.0 {
            AgentType::ClaudeCode => (
                var("CLAUDE_CONFIG_DIR")
                    .map(|d| std::path::PathBuf::from(d).join(".claude.json"))
                    .unwrap_or(home.join(".claude.json")),
                vec![
                    "/oauthAccount/organizationUuid",
                    "/oauthAccount/emailAddress",
                    "/oauthAccount/accountUuid",
                ],
            ),
            AgentType::Codex => (
                var("CODEX_HOME")
                    .map(std::path::PathBuf::from)
                    .unwrap_or(home.join(".codex"))
                    .join("auth.json"),
                vec!["/tokens/account_id"],
            ),
            AgentType::Gemini => (home.join(".gemini/google_accounts.json"), vec!["/active"]),
            AgentType::Antigravity => unreachable!(),
        };
        let v: Value =
            serde_json::from_slice(&fs::read(file).unwrap_or_default()).unwrap_or_default();
        Ok(fields.iter().find_map(|k| {
            v.pointer(k)?
                .as_str()
                .filter(|id| !id.trim().is_empty())
                .map(String::from)
        }))
    }
    fn reset_command(&self) -> &str {
        if self.0 == AgentType::Codex {
            "/new"
        } else {
            "/clear"
        }
    }
    fn format_wakeup(&self, c: &WakeContext) -> String {
        format!(
            "a2 {:?} {}. Read {} and {}. Follow the a2 skill and run a2 ack {}.",
            c.cause,
            c.run_id,
            c.memo_path.display(),
            c.summary_path.display(),
            c.run_id
        )
    }
}
pub struct Terminal(pub bool);
pub type HerderDriver = Terminal;
pub type TmuxDriver = Terminal;
async fn call(prog: &str, args: &[&str]) -> Result<String> {
    let output = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::process::Command::new(prog)
            .args(args)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(err)?
    .map_err(err)?;
    if !output.status.success() {
        return Err(err(String::from_utf8_lossy(&output.stderr)));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
fn field<'a>(v: &'a Value, k: &str) -> Option<&'a Value> {
    v.get(k)
        .or_else(|| v.as_object()?.values().find_map(|v| field(v, k)))
}
fn agent_type(name: &str) -> Option<AgentType> {
    match name.to_ascii_lowercase().as_str() {
        "claude" | "claude-code" | "claude_code" => Some(AgentType::ClaudeCode),
        "codex" => Some(AgentType::Codex),
        "gemini" | "gemini-cli" | "gemini_cli" => Some(AgentType::Gemini),
        "agy" | "antigravity" | "antigravity-cli" | "antigravity_cli" => {
            Some(AgentType::Antigravity)
        }
        _ => None,
    }
}

fn process_agent(program: &str) -> Option<AgentType> {
    let program = program.rsplit('/').next()?.trim().trim_end_matches(".js");
    agent_type(program).or_else(|| {
        for name in ["codex", "claude", "gemini", "antigravity", "agy"] {
            if program
                .strip_prefix(name)
                .is_some_and(|suffix| suffix.starts_with('-'))
            {
                return agent_type(name);
            }
        }
        None
    })
}

fn proc_agent(pid: u32) -> Option<AgentType> {
    let cmdline = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    cmdline
        .split(|b| *b == 0)
        .take(2)
        .find_map(|arg| process_agent(&String::from_utf8_lossy(arg)))
}

fn codex_thread_name(thread_id: &str) -> Result<Option<String>> {
    let dir = env::var_os("CODEX_HOME")
        .filter(|d| !d.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::home_dir().map(|h| h.join(".codex")));
    let Some(dir) = dir else {
        return Ok(None);
    };
    let path = dir.join("session_index.jsonl");
    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(err(e)),
    };
    let mut name = None;
    for line in content.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if value["id"].as_str() == Some(thread_id)
            && let Some(thread_name) = value["thread_name"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
        {
            name = Some(thread_name.trim().to_owned());
        }
    }
    Ok(name)
}

fn match_codex_pane(panes: &[Value], thread_name: &str) -> Result<Option<String>> {
    let codex_panes: Vec<&Value> = panes
        .iter()
        .filter(|p| p["agent"].as_str() == Some("codex"))
        .collect();
    let label_matches: Vec<&Value> = codex_panes
        .iter()
        .copied()
        .filter(|p| p["label"].as_str() == Some(thread_name))
        .collect();
    let matched = if !label_matches.is_empty() {
        label_matches
    } else {
        codex_panes
            .into_iter()
            .filter(|p| {
                p["terminal_title_stripped"]
                    .as_str()
                    .or_else(|| p["terminal_title"].as_str())
                    .is_some_and(|title| {
                        title == thread_name
                            || title
                                .strip_prefix(thread_name)
                                .is_some_and(|rest| rest.starts_with(" | "))
                    })
            })
            .collect()
    };
    match matched.len() {
        0 => Ok(None),
        1 => matched[0]["pane_id"]
            .as_str()
            .map(|id| Some(id.to_owned()))
            .ok_or(Error::Invalid("Herdr pane ID missing")),
        _ => Err(Error::Invalid(
            "multiple Herdr codex panes match this Codex session name; rename the session or pane to a unique name",
        )),
    }
}

async fn resolve_codex_herdr_pane(thread_id: &str) -> Result<Option<String>> {
    let Some(thread_name) = codex_thread_name(thread_id)? else {
        return Ok(None);
    };
    let panes = Terminal::panes().await?;
    match_codex_pane(&panes, &thread_name)
}

async fn herdr_agent(target: &str) -> Result<Option<(AgentType, Option<String>)>> {
    let Ok(data) = call("herdr", &["agent", "get", target]).await else {
        return Ok(None);
    };
    let value: Value = serde_json::from_str(&data).map_err(err)?;
    let Some(name) = value.pointer("/result/agent/agent").and_then(Value::as_str) else {
        return Ok(None);
    };
    let agent = agent_type(name).ok_or(Error::Invalid("unsupported Herdr agent type"))?;
    let pane = value
        .pointer("/result/agent/pane_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(Some((agent, pane)))
}

impl Terminal {
    pub fn new(name: &str) -> Result<Self> {
        match name {
            "herdr" | "herder" => Ok(Self(true)),
            "tmux" => Ok(Self(false)),
            _ => Err(Error::Invalid("console driver")),
        }
    }

    async fn panes() -> Result<Vec<Value>> {
        let value: Value =
            serde_json::from_str(&call("herdr", &["pane", "list"]).await?).map_err(err)?;
        value
            .pointer("/result/panes")
            .and_then(Value::as_array)
            .cloned()
            .ok_or(Error::Invalid("Herdr pane list"))
    }

    /// Persist the pane's label for future wakes, even if its ID changes.
    pub async fn bind_pane(&self, c: &mut ConsoleRef) -> Result<()> {
        if !self.0 {
            if c.pane_id.is_none() && !c.target.trim().is_empty() {
                c.pane_id = Some(c.target.clone());
            }
            return Ok(());
        }
        if c.target.starts_with("label:") {
            let resolved = self.resolve_pane(c).await?;
            c.pane_id = Some(resolved.target);
            return Ok(());
        }
        let pane_id = c.target.clone();
        let panes = Self::panes().await?;
        let pane = panes
            .iter()
            .find(|p| p["pane_id"].as_str() == Some(&pane_id))
            .ok_or(Error::Invalid("calling Herdr pane missing"))?;
        let label = pane["label"]
            .as_str()
            .filter(|label| !label.trim().is_empty());
        let label = if let Some(label) = label {
            if panes
                .iter()
                .filter(|p| p["label"].as_str() == Some(label))
                .count()
                != 1
            {
                return Err(Error::Invalid("ambiguous Herdr pane label"));
            }
            label.to_owned()
        } else {
            let agent = match c.agent {
                AgentType::ClaudeCode => "claude",
                AgentType::Codex => "codex",
                AgentType::Gemini => "gemini",
                AgentType::Antigravity => "agy",
            };
            let label = format!("a2-{agent}-{}", &RunId::random().to_string()[..12]);
            call("herdr", &["pane", "rename", &pane_id, &label]).await?;
            label
        };
        let mut bound = c.clone();
        bound.target = format!("label:{label}");
        bound.pane_id = Some(pane_id);
        if self.resolve_pane(&bound).await?.target != c.target {
            return Err(Error::Invalid("Herdr pane changed during binding"));
        }
        *c = bound;
        Ok(())
    }

    async fn resolve_pane(&self, c: &ConsoleRef) -> Result<ConsoleRef> {
        let mut resolved = c.clone();
        if let Some(label) = c.target.strip_prefix("label:").filter(|_| self.0) {
            let panes = Self::panes().await?;
            let mut matching = panes.iter().filter(|p| p["label"].as_str() == Some(label));
            let pane = matching
                .next()
                .ok_or(Error::Invalid("Herdr pane label not found"))?;
            if matching.next().is_some() {
                return Err(Error::Invalid("ambiguous Herdr pane label"));
            }
            resolved.target = pane["pane_id"]
                .as_str()
                .ok_or(Error::Invalid("Herdr pane ID missing"))?
                .to_owned();
        }
        Ok(resolved)
    }
    async fn read(&self, c: &ConsoleRef) -> Result<String> {
        if self.0 {
            call(
                "herdr",
                &[
                    "pane", "read", &c.target, "--source", "visible", "--format", "ansi", "--raw",
                ],
            )
            .await
        } else {
            call("tmux", &["capture-pane", "-p", "-t", &c.target]).await
        }
    }
    async fn herdr_typing_detail(&self, c: &ConsoleRef, panel: &str) -> Result<TypingProbe> {
        let v: Value = serde_json::from_str(&call("herdr", &["pane", "get", &c.target]).await?)
            .map_err(err)?;
        let is_typing = field(&v, "is_typing").and_then(Value::as_bool);
        let offset_from_bottom = field(&v, "offset_from_bottom").and_then(Value::as_u64);
        // Herdr 0.9.5 exposes lifecycle state, but no typing field. An idle
        // agent can still have an unsent draft. Always inspect the composer so
        // timeout diagnostics show both Herdr flags and composer state.
        let composer = super::composer::inspect(c.agent, panel);
        let typing = if is_typing == Some(true)
            || offset_from_bottom.is_some_and(|offset| offset > 0)
            || matches!(composer, ComposerState::Occupied(_))
        {
            Typing::Active
        } else {
            Typing::Idle
        };
        Ok(TypingProbe {
            typing,
            is_typing,
            offset_from_bottom,
            composer: Some(composer),
        })
    }

    async fn herdr_typing(&self, c: &ConsoleRef, panel: &str) -> Result<Typing> {
        Ok(self.herdr_typing_detail(c, panel).await?.typing)
    }

    pub async fn guarded(&self, c: &ConsoleRef, text: &str) -> Result<()> {
        self.guarded_within(c, text, DELIVERY_TIMEOUT).await
    }

    pub async fn guarded_within(&self, c: &ConsoleRef, text: &str, timeout: Duration) -> Result<()> {
        if text.chars().any(char::is_control) {
            return Err(Error::Invalid("control character in prompt"));
        }
        let bound = c;
        let start = Instant::now();
        let remaining = || timeout.saturating_sub(start.elapsed());
        let timeout_err = |detail: &str| {
            Error::Driver(format!(
                "console timeout after {}s ({detail})",
                start.elapsed().as_secs()
            ))
        };
        let resolved = match tokio::time::timeout(remaining(), self.resolve_pane(bound)).await {
            Ok(Ok(resolved)) => resolved,
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(timeout_err("pane resolution timed out")),
        };
        let c = &resolved;
        let mut last = start;
        let mut previous = match tokio::time::timeout(remaining(), self.read(c)).await {
            Ok(Ok(panel)) => panel,
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(timeout_err("initial pane read timed out")),
        };
        let mut last_wait = String::from("no poll completed");
        let mut last_logged: Option<String> = None;
        let mut record_wait = |why: String, detail: String| {
            if last_logged.as_deref() != Some(why.as_str()) {
                eprintln!("wake {}: deferring ({detail})", c.target);
                last_logged = Some(why);
            }
            last_wait = detail;
        };
        loop {
            let left = remaining();
            if left.is_zero() {
                return Err(timeout_err(&last_wait));
            }
            tokio::time::sleep(left.min(Duration::from_secs(1))).await;
            let left = remaining();
            if left.is_zero() {
                return Err(timeout_err(&last_wait));
            }
            let poll = tokio::time::timeout(left, async {
                let panel = self.read(c).await?;
                let changed = previous != panel;
                let probe = if self.0 {
                    let snapshot = if changed { &panel } else { &previous };
                    self.herdr_typing_detail(c, snapshot).await?
                } else {
                    TypingProbe::unsupported()
                };
                let turn = self.turn(c).await?;
                Ok::<_, Error>((panel, changed, probe, turn))
            })
            .await;
            let (panel, changed, probe, turn) = match poll {
                Ok(Ok(result)) => result,
                Ok(Err(e)) => return Err(e),
                Err(_) => {
                    return Err(timeout_err(&format!("poll timed out; last: {last_wait}")));
                }
            };
            if changed {
                last = Instant::now();
                previous = panel;
            }
            let quiet = last.elapsed();
            let elapsed = start.elapsed();
            let screen_settling = self.0 && quiet < Duration::from_secs(2);
            let typing = if screen_settling {
                Typing::Active
            } else {
                probe.typing
            };
            match delivery_within(turn, typing, quiet, elapsed, timeout) {
                Delivery::TimedOut => {
                    let (why, detail) =
                        wait_summary(turn, typing, &probe, quiet, elapsed, screen_settling, None);
                    record_wait(why, detail);
                    return Err(timeout_err(&last_wait));
                }
                Delivery::Defer => {
                    let (why, detail) =
                        wait_summary(turn, typing, &probe, quiet, elapsed, screen_settling, None);
                    record_wait(why, detail);
                    continue;
                }
                Delivery::Send => {
                    if !self.is_alive(c).await? {
                        return Err(Error::Invalid("agent not alive"));
                    }
                    if self.0 {
                        // Check the composer again after checking process identity.
                        let left = remaining();
                        if left.is_zero() {
                            return Err(timeout_err(&last_wait));
                        }
                        let recheck = tokio::time::timeout(left, async {
                            let current = self.read(c).await?;
                            let recheck_probe = self.herdr_typing_detail(c, &current).await?;
                            let recheck_turn = self.turn(c).await?;
                            let after = self.read(c).await?;
                            Ok::<_, Error>((current, recheck_probe, recheck_turn, after))
                        })
                        .await;
                        let (current, recheck_probe, recheck_turn, after) = match recheck {
                            Ok(Ok(result)) => result,
                            Ok(Err(e)) => return Err(e),
                            Err(_) => {
                                return Err(timeout_err(&format!(
                                    "recheck timed out; last: {last_wait}"
                                )));
                            }
                        };
                        let bounce = if current != previous {
                            Some("recheck_screen_changed")
                        } else if recheck_probe.typing != Typing::Idle {
                            Some("recheck_typing")
                        } else if matches!(recheck_turn, Turn::Working | Turn::Blocked) {
                            Some("recheck_turn")
                        } else if after != current {
                            Some("recheck_screen_changed_before_send")
                        } else {
                            None
                        };
                        if let Some(reason) = bounce {
                            last = Instant::now();
                            previous = current;
                            let (why, detail) = wait_summary(
                                recheck_turn,
                                recheck_probe.typing,
                                &recheck_probe,
                                last.elapsed(),
                                start.elapsed(),
                                true,
                                Some(reason),
                            );
                            record_wait(why, detail);
                            continue;
                        }
                    }
                    if self.resolve_pane(bound).await?.target != c.target {
                        return Err(Error::Invalid("Herdr pane changed during delivery"));
                    }
                    return self.send_text(c, text, true).await;
                }
            }
        }
    }
}

struct TypingProbe {
    typing: Typing,
    is_typing: Option<bool>,
    offset_from_bottom: Option<u64>,
    composer: Option<ComposerState>,
}

impl TypingProbe {
    fn unsupported() -> Self {
        Self {
            typing: Typing::Unsupported,
            is_typing: None,
            offset_from_bottom: None,
            composer: None,
        }
    }
}

fn wait_summary(
    turn: Turn,
    typing: Typing,
    probe: &TypingProbe,
    quiet: Duration,
    elapsed: Duration,
    screen_settling: bool,
    extra: Option<&str>,
) -> (String, String) {
    let mut reasons = Vec::new();
    if let Some(extra) = extra {
        reasons.push(extra.to_owned());
    }
    if matches!(turn, Turn::Working | Turn::Blocked) {
        reasons.push(format!("turn={turn:?}"));
    }
    if screen_settling {
        reasons.push("screen_changed".to_owned());
    }
    if probe.is_typing == Some(true) {
        reasons.push("is_typing=true".to_owned());
    }
    if let Some(offset) = probe.offset_from_bottom.filter(|&offset| offset > 0) {
        reasons.push(format!("offset_from_bottom={offset}"));
    }
    if let Some(ComposerState::Occupied(detail)) = probe.composer {
        reasons.push(format!("composer={detail}"));
    }
    if (turn == Turn::Unsupported || typing == Typing::Unsupported)
        && quiet.min(elapsed) < Duration::from_secs(5)
    {
        reasons.push("quiet<5s".to_owned());
    }
    let why = if reasons.is_empty() {
        "waiting".to_owned()
    } else {
        reasons.join(", ")
    };
    let mut state = format!(
        "turn={turn:?}, typing={typing:?}, quiet={}s",
        quiet.as_secs()
    );
    if let Some(is_typing) = probe.is_typing {
        state.push_str(&format!(", is_typing={is_typing}"));
    }
    if let Some(offset) = probe.offset_from_bottom {
        state.push_str(&format!(", offset_from_bottom={offset}"));
    }
    if let Some(composer) = probe.composer {
        state.push_str(&format!(", composer={composer}"));
    }
    (why.clone(), format!("{why}; {state}"))
}
#[async_trait::async_trait]
impl ConsoleDriver for Terminal {
    async fn detect_current(&self) -> Result<ConsoleRef> {
        let explicit = env::var("A2_AGENT")
            .ok()
            .map(|name| agent_type(&name).ok_or(Error::Invalid("unknown A2_AGENT")))
            .transpose()?;
        let codex_thread = self
            .0
            .then(|| {
                env::var("CODEX_THREAD_ID")
                    .ok()
                    .filter(|id| !id.trim().is_empty())
            })
            .flatten()
            .filter(|_| matches!(explicit, None | Some(AgentType::Codex)));
        let mut target = if let Some(thread_id) = codex_thread.as_deref() {
            if let Some(pane_id) = resolve_codex_herdr_pane(thread_id).await? {
                pane_id
            } else {
                let fallback = env::var("HERDR_PANE_ID").map_err(|_| {
                    Error::Invalid(
                        "cannot map CODEX_THREAD_ID to a Herdr codex pane; name the Codex session uniquely to match its Herdr pane label or title",
                    )
                })?;
                if let Some((agent, _)) = herdr_agent(&fallback).await?
                    && agent != AgentType::Codex
                {
                    return Err(Error::Invalid(
                        "HERDR_PANE_ID points to a different agent and CODEX_THREAD_ID did not match any Herdr codex pane; name the Codex session uniquely to match its Herdr pane label or title",
                    ));
                }
                fallback
            }
        } else {
            env::var(if self.0 { "HERDR_PANE_ID" } else { "TMUX_PANE" }).map_err(err)?
        };
        let registered = if self.0 {
            if let Some((agent, pane)) = herdr_agent(&target).await? {
                if let Some(pane) = pane {
                    target = pane;
                }
                Some(agent)
            } else {
                None
            }
        } else {
            None
        };
        if let (Some(explicit), Some(registered)) = (explicit, registered)
            && explicit != registered
        {
            return Err(Error::Invalid(
                "A2_AGENT does not match the Herdr agent in this pane",
            ));
        }
        let known = registered.or(explicit);
        let mut c = ConsoleRef {
            pane_id: Some(target.clone()),
            target,
            driver: if self.0 { "herdr" } else { "tmux" }.into(),
            agent: known.unwrap_or(AgentType::Codex),
            account_id: String::new(),
        };
        let pid = self.foreground_pid(&c).await?;
        c.agent = known.or_else(|| proc_agent(pid)).ok_or(Error::Invalid(
            "cannot identify the agent in this pane; set A2_AGENT",
        ))?;
        c.account_id = Agent(c.agent)
            .detect_account(pid, &env::vars().collect())
            .await?
            .unwrap_or_default();
        Ok(c)
    }
    async fn foreground_pid(&self, c: &ConsoleRef) -> Result<u32> {
        if self.0 {
            let v: Value = serde_json::from_str(
                &call("herdr", &["pane", "process-info", "--pane", &c.target]).await?,
            )
            .map_err(err)?;
            if let Some(pid) = field(&v, "foreground_processes")
                .and_then(Value::as_array)
                .and_then(|processes| {
                    processes.iter().find(|p| {
                        p["name"].as_str().and_then(process_agent) == Some(c.agent)
                            || p["argv"].as_array().is_some_and(|argv| {
                                argv.iter().take(2).any(|arg| {
                                    arg.as_str().and_then(process_agent) == Some(c.agent)
                                })
                            })
                    })
                })
                .and_then(|p| p["pid"].as_u64())
            {
                return Ok(pid as u32);
            }
            return ["foreground_process_group_id", "foreground_pid", "pid"]
                .iter()
                .find_map(|k| field(&v, k)?.as_u64())
                .map(|n| n as u32)
                .ok_or(Error::Invalid("pid"));
        }
        let pid = call(
            "tmux",
            &["display-message", "-p", "-t", &c.target, "#{pane_pid}"],
        )
        .await?;
        call("ps", &["-o", "tpgid=", "-p", &pid])
            .await?
            .parse()
            .map_err(err)
    }
    async fn is_alive(&self, c: &ConsoleRef) -> Result<bool> {
        let resolved = self.resolve_pane(c).await?;
        let c = &resolved;
        let pid = self.foreground_pid(c).await?;
        if self.0
            && let Some((agent, _)) = herdr_agent(&c.target).await?
        {
            return Ok(agent == c.agent && fs::metadata(format!("/proc/{pid}")).is_ok());
        }
        Ok(proc_agent(pid) == Some(c.agent))
    }
    async fn is_user_active(&self, c: &ConsoleRef) -> Result<Typing> {
        if !self.0 {
            return Ok(Typing::Unsupported);
        }
        self.herdr_typing(c, &self.read(c).await?).await
    }
    async fn turn(&self, c: &ConsoleRef) -> Result<Turn> {
        if !self.0 {
            return Ok(Turn::Unsupported);
        }
        let Ok(info) = call("herdr", &["agent", "get", &c.target]).await else {
            return Ok(Turn::Unsupported);
        };
        let v: Value = serde_json::from_str(&info).map_err(err)?;
        Ok(
            match field(&v, "agent_status")
                .or_else(|| field(&v, "status"))
                .and_then(Value::as_str)
            {
                Some("idle" | "done") => Turn::Idle,
                Some("working") => Turn::Working,
                Some("blocked") => Turn::Blocked,
                _ => Turn::Unsupported,
            },
        )
    }
    async fn send_text(&self, c: &ConsoleRef, text: &str, submit: bool) -> Result<()> {
        if self.0 {
            if submit {
                // Herdr queues text and Enter together, using the terminal's
                // bracketed paste mode and rejecting blocked agents.
                call("herdr", &["agent", "prompt", &c.target, text]).await?;
                return Ok(());
            }
            call("herdr", &["pane", "send-text", &c.target, text]).await?;
        } else {
            call("tmux", &["send-keys", "-t", &c.target, "-l", text]).await?;
        }
        if submit {
            // Codex can consume an immediate Enter as a newline in its paste burst.
            // Leave time for the composer to finish processing the literal text.
            if c.agent == AgentType::Codex {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            call("tmux", &["send-keys", "-t", &c.target, "Enter"]).await?;
        }
        Ok(())
    }
}
