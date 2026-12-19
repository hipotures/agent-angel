use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

macro_rules! id {
 ($($name:ident),*) => {$(
 #[derive(Debug,Clone,Copy,PartialEq,Eq,Hash,Serialize,Deserialize)]
 #[serde(transparent)]
 pub struct $name(pub Uuid);
 impl $name {pub fn random()->Self{Self(Uuid::new_v4())}}
 impl std::fmt::Display for $name{
 fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{self.0.fmt(f)}
 }
 )*};
}
id!(RunId, SessionId, NodeId, WakeId, EventId, CommandId);

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("invalid transition in {0}")]
    Transition(&'static str),
    #[error("invalid configuration: {0}")]
    Invalid(&'static str),
    #[error("integration failure: {0}")]
    Driver(String),
}
pub type Result<T> = std::result::Result<T, Error>;

macro_rules! states {
 ($name:ident { $($value:ident),+ }) => {
 #[derive(Debug,Clone,Copy,PartialEq,Eq,Serialize,Deserialize)]
 #[serde(rename_all="SCREAMING_SNAKE_CASE")]
 pub enum $name { $($value),+ }
 };
}
states!(NodeState {
    Pending,
    Approved,
    Disabled,
    Revoked
});
states!(NodeAction {
    Approve,
    Disable,
    Enable,
    Revoke
});
impl NodeState {
    pub fn apply(self, action: NodeAction) -> Result<Self> {
        use NodeAction::*;
        use NodeState::*;
        match (self, action) {
            (Pending, Approve) | (Disabled, Enable) => Ok(Approved),
            (Approved, Disable) => Ok(Disabled),
            (_, Revoke) => Ok(Revoked),
            _ => Err(Error::Transition("node")),
        }
    }
}
states!(RunState {
    Queued,
    Submitted,
    Running,
    Paused,
    Done,
    Failed,
    Hung,
    Stopped
});
states!(Failure {
    HostReboot,
    ProcessCrash,
    OperatorStop,
    Timeout,
    Oom,
    LowDisk,
    LowInodes,
    Sandbox,
    ExitCode
});
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RunEvent {
    Started,
    PausedMarkerCreated,
    PausedMarkerRemoved,
    Completed,
    Failed { reason: Failure },
    Stopped,
    HungTerminated,
}
impl RunState {
    pub fn terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Hung | Self::Stopped)
    }
    pub fn apply(self, event: RunEvent) -> Result<Self> {
        use RunState::*;
        match (self, event) {
            (Queued | Submitted, RunEvent::Started) => Ok(Running),
            (Running, RunEvent::PausedMarkerCreated) => Ok(Paused),
            (Paused, RunEvent::PausedMarkerRemoved) => Ok(Running),
            (Running | Paused, RunEvent::Completed) => Ok(Done),
            (Queued | Submitted | Running | Paused, RunEvent::Failed { .. }) => Ok(Failed),
            (Queued | Running | Paused, RunEvent::Stopped) => Ok(Stopped),
            (Running | Paused, RunEvent::HungTerminated) => Ok(Hung),
            _ => Err(Error::Transition("run")),
        }
    }
}

states!(WakeState {
    WaitingQuota,
    Held,
    ReadyToWake,
    Waking,
    Acked
});
states!(WakeAction {
    Hold,
    Release,
    QuotaGranted,
    Dispatch,
    Retry,
    Ack
});
impl WakeState {
    pub fn apply(self, action: WakeAction) -> Result<Self> {
        use WakeAction::*;
        use WakeState::*;
        match (self, action) {
            (WaitingQuota | ReadyToWake, Hold) => Ok(Held),
            (Held, Release) | (ReadyToWake | Waking, Retry) => Ok(WaitingQuota),
            (WaitingQuota, QuotaGranted) => Ok(ReadyToWake),
            (ReadyToWake, Dispatch) => Ok(Waking),
            (Waking | Acked, Ack) => Ok(Acked),
            _ => Err(Error::Transition("wake")),
        }
    }
}
states!(WakeCause {
    Alert,
    Failed,
    Hung,
    Done,
    Stopped
});
impl WakeCause {
    pub fn priority(self) -> u8 {
        match self {
            Self::Alert => 3,
            Self::Failed | Self::Hung => 2,
            Self::Done | Self::Stopped => 1,
        }
    }
}
states!(AgentType {
    ClaudeCode,
    Codex,
    Antigravity,
    Gemini
});
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleRef {
    pub driver: String,
    pub target: String,
    pub agent: AgentType,
    pub account_id: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    pub name: String,
    pub compute_node_id: NodeId,
    pub session_dir: PathBuf,
}
/// Commands are argv vectors, never shell strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSpec {
    #[serde(default)]
    pub queue: Option<String>,
    #[serde(default)]
    pub named_session: bool,
    #[serde(default)]
    pub run_name: Option<String>,
    #[serde(default)]
    pub memo_title: String,
    #[serde(default)]
    pub memo_sha256: String,
    #[serde(default)]
    pub is_test: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    pub id: RunId,
    pub session: Session,
    pub agent_node_id: NodeId,
    pub command: Vec<String>,
    pub resume_cmd: Option<Vec<String>>,
    pub profile: String,
    pub memo_path: PathBuf,
    pub console: Option<ConsoleRef>,
    pub reset_session: bool,
    pub no_wake: bool,
    pub continued_from: Option<RunId>,
}
/// Shared identifier alphabet for independent experiment producers.
pub fn valid_session_name(name: &str) -> bool {
    (1..=80).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

/// Normalize operator-supplied tags before storage.
pub fn normalize_tag(tag: &str) -> Result<String> {
    let tag = tag.trim().to_ascii_lowercase();
    if !(1..=32).contains(&tag.len())
        || !tag
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_'))
    {
        return Err(Error::Invalid(
            "tag must contain 1-32 ASCII letters, digits, - or _",
        ));
    }
    Ok(tag)
}

impl RunSpec {
    pub fn normalized_tags(&self) -> Result<Vec<String>> {
        let mut tags = self
            .tags
            .iter()
            .map(|tag| normalize_tag(tag))
            .collect::<Result<Vec<_>>>()?;
        if self.is_test {
            tags.push("test".into());
        }
        tags.sort();
        tags.dedup();
        Ok(tags)
    }

    pub fn validate(&self) -> Result<()> {
        self.normalized_tags()?;
        if self
            .queue
            .as_deref()
            .is_some_and(|q| !valid_session_name(q))
        {
            return Err(Error::Invalid("invalid queue name"));
        }
        if self.named_session && !valid_session_name(&self.session.name) {
            return Err(Error::Invalid(
                "session name must contain 1-80 ASCII letters, digits, - or _",
            ));
        }
        if let Some(name) = &self.run_name
            && (name.trim().is_empty()
                || name.chars().count() > 128
                || name.chars().any(char::is_control)
                || name.contains('/')
                || matches!(name.as_str(), "." | ".."))
        {
            return Err(Error::Invalid(
                "run name must be 1-128 printable characters without /",
            ));
        }
        if self.agent_node_id != self.session.compute_node_id {
            return Err(Error::Invalid("agent must be local"));
        }
        if self.profile.trim().is_empty()
            || self.memo_path.as_os_str().is_empty()
            || !self.session.session_dir.is_absolute()
        {
            return Err(Error::Invalid("profile, memo or session directory"));
        }
        if !self.no_wake && self.console.is_none() || self.no_wake && self.reset_session {
            return Err(Error::Invalid("console policy"));
        }
        for argv in std::iter::once(&self.command).chain(self.resume_cmd.iter()) {
            if argv.first().is_none_or(|s| s.trim().is_empty())
                || argv.iter().any(|a| a.contains('\0'))
            {
                return Err(Error::Invalid("argv"));
            }
        }
        Ok(())
    }
}

impl std::str::FromStr for NodeId {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        let id = Uuid::parse_str(s).map_err(|_| Error::Invalid("node_id"))?;
        if id.get_version() != Some(uuid::Version::Random) {
            return Err(Error::Invalid("expected UUID v4"));
        }
        Ok(Self(id))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_runs_cannot_restart() {
        for state in [
            RunState::Stopped,
            RunState::Done,
            RunState::Failed,
            RunState::Hung,
        ] {
            assert!(state.terminal());
            assert!(state.apply(RunEvent::Started).is_err());
            assert!(state.apply(RunEvent::PausedMarkerRemoved).is_err());
        }
    }
    #[test]
    fn wake_retries_require_new_quota_check() {
        let retry = WakeState::Waking.apply(WakeAction::Retry).unwrap();
        assert!(retry.apply(WakeAction::Dispatch).is_err());
        assert!(WakeCause::Alert.priority() > WakeCause::Hung.priority());
        assert!(WakeCause::Hung.priority() > WakeCause::Done.priority());
    }
}
