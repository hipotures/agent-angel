use super::{Delivery, delivery, err};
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
impl AgentAdapter for Agent {
    fn detect_account(&self, pid: u32, env: &Environment) -> Result<Option<String>> {
        if let Some(id) = env.get("A2_ACCOUNT") {
            return Ok(Some(id.clone()));
        }
        let data = fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
        let vars = String::from_utf8_lossy(&data);
        let var = |name: &str| {
            vars.split('\0')
                .filter_map(|s| s.split_once('='))
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.to_owned())
        };
        if let Some(account) = var("A2_ACCOUNT") {
            return Ok(Some(account));
        }
        let home = std::env::home_dir().ok_or(Error::Invalid("home"))?;
        let (file, fields) = match self.0 {
            AgentType::ClaudeCode => (
                var("CLAUDE_CONFIG_DIR")
                    .map(|d| std::path::PathBuf::from(d).join(".claude.json"))
                    .unwrap_or(home.join(".claude.json")),
                vec!["/oauthAccount/emailAddress", "/oauthAccount/accountUuid"],
            ),
            AgentType::Codex => (
                var("CODEX_HOME")
                    .map(std::path::PathBuf::from)
                    .unwrap_or(home.join(".codex"))
                    .join("auth.json"),
                vec!["/tokens/account_id"],
            ),
            _ => (home.join(".gemini/google_accounts.json"), vec!["/active"]),
        };
        let v: Value =
            serde_json::from_slice(&fs::read(file).unwrap_or_default()).unwrap_or_default();
        Ok(fields
            .iter()
            .find_map(|k| v.pointer(k)?.as_str().map(String::from)))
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
impl Terminal {
    pub fn new(name: &str) -> Result<Self> {
        match name {
            "herdr" | "herder" => Ok(Self(true)),
            "tmux" => Ok(Self(false)),
            _ => Err(Error::Invalid("console driver")),
        }
    }
    async fn read(&self, c: &ConsoleRef) -> Result<String> {
        if self.0 {
            call(
                "herdr",
                &[
                    "pane", "read", &c.target, "--source", "visible", "--format", "text",
                ],
            )
            .await
        } else {
            call("tmux", &["capture-pane", "-p", "-t", &c.target]).await
        }
    }
    pub async fn guarded(&self, c: &ConsoleRef, text: &str) -> Result<()> {
        if text.chars().any(char::is_control) {
            return Err(Error::Invalid("control character in prompt"));
        }
        let start = Instant::now();
        let mut last = start;
        let mut previous = self.read(c).await?;
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let panel = self.read(c).await?;
            if previous != panel {
                last = Instant::now();
                previous = panel
            }
            match delivery(
                self.turn(c).await?,
                self.is_user_active(c).await?,
                last.elapsed(),
                start.elapsed(),
            ) {
                Delivery::TimedOut => return Err(Error::Invalid("console timeout")),
                Delivery::Defer => continue,
                Delivery::Send => {
                    if !self.is_alive(c).await? {
                        return Err(Error::Invalid("agent not alive"));
                    }
                    return self.send_text(c, text, true).await;
                }
            }
        }
    }
}
#[async_trait::async_trait]
impl ConsoleDriver for Terminal {
    async fn detect_current(&self) -> Result<ConsoleRef> {
        let target = env::var(if self.0 { "HERDR_PANE_ID" } else { "TMUX_PANE" }).map_err(err)?;
        let mut c = ConsoleRef {
            target,
            driver: if self.0 { "herdr" } else { "tmux" }.into(),
            agent: AgentType::Codex,
            account_id: String::new(),
        };
        let pid = self.foreground_pid(&c).await.unwrap_or(std::process::id());
        let name = env::var("A2_AGENT").unwrap_or_else(|_| {
            fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default()
        });
        c.agent = if name.contains("claude") || env::var_os("CLAUDECODE").is_some() {
            AgentType::ClaudeCode
        } else if name.contains("gemini") {
            AgentType::Gemini
        } else if name.contains("antigravity") {
            AgentType::Antigravity
        } else {
            AgentType::Codex
        };
        c.account_id = Agent(c.agent)
            .detect_account(pid, &env::vars().collect())?
            .unwrap_or_default();
        Ok(c)
    }
    async fn foreground_pid(&self, c: &ConsoleRef) -> Result<u32> {
        if self.0 {
            let v: Value = serde_json::from_str(
                &call("herdr", &["pane", "process-info", "--pane", &c.target]).await?,
            )
            .map_err(err)?;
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
        let pid = self.foreground_pid(c).await?;
        let name = match c.agent {
            AgentType::ClaudeCode => "claude",
            AgentType::Codex => "codex",
            AgentType::Antigravity => "antigravity",
            AgentType::Gemini => "gemini",
        };
        let cmd = fs::read(format!("/proc/{pid}/cmdline")).map_err(err)?;
        Ok(cmd.split(|b| *b == 0).take(2).any(|s| {
            String::from_utf8_lossy(s)
                .split('/')
                .next_back()
                .is_some_and(|s| s.starts_with(name))
        }))
    }
    async fn is_user_active(&self, c: &ConsoleRef) -> Result<Typing> {
        if !self.0 {
            return Ok(Typing::Unsupported);
        }
        let v: Value = serde_json::from_str(&call("herdr", &["pane", "get", &c.target]).await?)
            .map_err(err)?;
        Ok(match field(&v, "is_typing").and_then(Value::as_bool) {
            Some(true) => Typing::Active,
            Some(false) => Typing::Idle,
            None => Typing::Unsupported,
        })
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
            call("herdr", &["pane", "send-text", &c.target, text]).await?;
            if submit {
                call("herdr", &["pane", "send-keys", &c.target, "Enter"]).await?;
            }
        } else {
            call("tmux", &["send-keys", "-t", &c.target, "-l", text]).await?;
            if submit {
                call("tmux", &["send-keys", "-t", &c.target, "Enter"]).await?;
            }
        }
        Ok(())
    }
}
