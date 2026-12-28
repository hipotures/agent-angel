use crate::{AgentType, ConsoleRef, Error, Result, RunId, WakeCause};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Typing {
    Active,
    Idle,
    Unsupported,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    Working,
    Blocked,
    Idle,
    Unsupported,
}
#[async_trait]
pub trait ConsoleDriver: Send + Sync {
    async fn detect_current(&self) -> Result<ConsoleRef>;
    async fn is_alive(&self, target: &ConsoleRef) -> Result<bool>;
    async fn foreground_pid(&self, target: &ConsoleRef) -> Result<u32>;
    async fn is_user_active(&self, target: &ConsoleRef) -> Result<Typing>;
    async fn turn(&self, target: &ConsoleRef) -> Result<Turn>;
    async fn send_text(&self, target: &ConsoleRef, text: &str, submit: bool) -> Result<()>;
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeContext {
    pub run_id: RunId,
    pub cause: WakeCause,
    pub memo_path: PathBuf,
    pub summary_path: PathBuf,
}
pub type Environment = BTreeMap<String, String>;
#[async_trait]
pub trait AgentAdapter: Send + Sync {
    async fn detect_account(&self, pid: u32, env: &Environment) -> Result<Option<String>>;
    fn reset_command(&self) -> &str;
    fn format_wakeup(&self, ctx: &WakeContext) -> String;
}
pub trait JobControl: Send + Sync {
    fn request_pause(&self, dir: &Path, reason: &str) -> Result<()>;
    fn clear_pause(&self, dir: &Path) -> Result<()>;
    fn is_paused(&self, dir: &Path) -> Result<bool>;
    fn request_stop(&self, dir: &Path) -> Result<()>;
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Severity {
    Ok,
    Warn,
    Critical,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeReport {
    pub status: Severity,
    pub code: String,
    pub summary: String,
    pub details_json: serde_json::Value,
}
pub struct ProbeContext<'a> {
    pub run_id: RunId,
    pub session_dir: &'a Path,
    pub pid: u32,
    pub paused: bool,
    pub cgroup: &'a Path,
}
#[async_trait]
pub trait HealthProbe: Send + Sync {
    fn name(&self) -> &str;
    async fn check(&self, ctx: &ProbeContext<'_>) -> Result<ProbeReport>;
}
pub const MIN_REMAINING_QUOTA_PCT: f64 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct QuotaDecision {
    pub allowed: bool,
    pub remaining_5h_pct: Option<f64>,
    pub remaining_weekly_pct: Option<f64>,
    pub retry_after_secs: Option<u64>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaStatus {
    pub id: String,
    pub provider: Option<String>,
    pub display_name: Option<String>,
    pub email: Option<String>,
    pub enabled: bool,
    pub status: String,
    pub allowed: bool,
    pub remaining_5h_pct: Option<f64>,
    pub remaining_weekly_pct: Option<f64>,
    pub required_pct: f64,
    pub retry_after_secs: Option<u64>,
    pub error: Option<String>,
}
#[async_trait]
pub trait QuotaProvider: Send + Sync {
    async fn check(&self, account_id: &str) -> Result<QuotaDecision>;
    async fn check_for_agent(
        &self,
        account_id: &str,
        _agent: Option<AgentType>,
    ) -> Result<QuotaDecision> {
        self.check(account_id).await
    }
    async fn list_statuses(
        &self,
        _account: Option<&str>,
        _agent: Option<AgentType>,
        _include_disabled: bool,
    ) -> Result<Vec<QuotaStatus>> {
        Err(Error::Invalid(
            "quota listing not supported by this provider",
        ))
    }
    fn account_name_for_agent(
        &self,
        account_id: &str,
        _agent: Option<AgentType>,
    ) -> Option<String> {
        self.account_name(account_id)
    }
    fn account_name(&self, _account_id: &str) -> Option<String> {
        None
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProgressChannel {
    File { relative_path: PathBuf },
    UnixSocket { host_path: PathBuf },
    Http { url: String },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxPolicy {
    pub gpu: bool,
    pub network: bool,
    pub memory_max_bytes: u64,
    pub cpu_quota_pct: u32,
    pub tasks_max: u32,
    pub rlimit_as: Option<u64>,
    pub rlimit_fsize: u64,
    pub rlimit_nofile: u64,
    pub seccomp: String,
    pub timeout_secs: Option<u64>,
    pub progress: Option<ProgressChannel>,
}
impl SandboxPolicy {
    pub fn validate(&self) -> Result<()> {
        if self.gpu && self.rlimit_as.is_some() {
            return Err(Error::Invalid("GPU forbids RLIMIT_AS"));
        }
        match &self.progress {
            Some(ProgressChannel::Http { .. }) if !self.network => Err(Error::Invalid(
                "isolated process requires file or Unix socket",
            )),
            Some(ProgressChannel::File { relative_path: p })
                if p.as_os_str().is_empty()
                    || p.components()
                        .any(|c| !matches!(c, std::path::Component::Normal(_))) =>
            {
                Err(Error::Invalid("progress path must be session-relative"))
            }
            Some(ProgressChannel::UnixSocket { host_path }) if !host_path.is_absolute() => {
                Err(Error::Invalid("socket path must be absolute"))
            }
            _ => Ok(()),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub run_id: RunId,
    pub argv: Vec<String>,
    pub env: Environment,
    pub cwd: PathBuf,
}
pub struct SandboxTestResult {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}
#[async_trait]
pub trait SandboxDriver: Send + Sync {
    fn wrap(&self, cmd: CommandSpec, policy: &SandboxPolicy) -> Result<CommandSpec>;
    async fn verify_self_test(&self, policy: &SandboxPolicy) -> Result<Vec<SandboxTestResult>>;
}
