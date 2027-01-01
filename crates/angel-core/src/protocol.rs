//! HTTP bodies and WebSocket frames for API v1. A repeated ID denotes a retry.
pub use crate::queues::*;
use crate::*;
use serde::{Deserialize, Serialize};

pub const API: &str = "/api/v1";
pub const HEALTH: &str = "/healthz";
pub const ENROLL: &str = "/api/v1/nodes/enroll";
pub const EVENTS: &str = "/api/v1/events";
pub const MEMO_CAPABILITY: &str = "memo-read-v1";
pub const MAX_MEMO_BYTES: usize = 1024 * 1024;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memo {
    pub text: String,
    pub changed: bool,
}
pub const WS: &str = "/api/v1/ws";
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Enrollment {
    pub node_id: NodeId,
    pub hostname: String,
    pub capabilities: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollmentReply {
    pub node_id: NodeId,
    pub status: NodeState,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub event_id: EventId,
    pub node_id: NodeId,
    pub created_at_ms: i64,
    pub payload: EventBody,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EventBody {
    Heartbeat,
    Submitted {
        spec: Box<RunSpec>,
    },
    Transition {
        run_id: RunId,
        event: RunEvent,
        exit_code: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stop_reason: Option<String>,
    },
    Alert {
        run_id: RunId,
        report: ProbeReport,
    },
    Ack {
        run_id: RunId,
        wake_id: WakeId,
    },
    CommandResult {
        command_id: CommandId,
        error: Option<String>,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub command_id: CommandId,
    pub run_id: RunId,
    pub action: Action,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Action {
    Pause {
        reason: String,
    },
    Unpause,
    Stop {
        #[serde(default)]
        reason: String,
        force: bool,
    },
    Continue {
        no_wake: bool,
    },
    WakeAgent {
        wake_id: WakeId,
        context: WakeContext,
    },
    ClearConsole,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "body", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum NodeFrame {
    Hello(Enrollment),
    Queue {
        request_id: CommandId,
        reply: QueueReply,
    },
    Event(Event),
    Memo {
        request_id: CommandId,
        memo: Option<Memo>,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "body", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum HubFrame {
    Status(EnrollmentReply),
    Command(Command),
    Queue {
        request_id: CommandId,
        request: QueueRequest,
    },
    Received(EventId),
    ReadMemo {
        request_id: CommandId,
        run_id: RunId,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "scope", content = "value", rename_all = "lowercase")]
pub enum DrainScope {
    Global,
    Node(NodeId),
    Account(String),
}

pub const NODES: &str = "/api/v1/nodes";
pub const RUNS: &str = "/api/v1/runs";
pub const WAKES: &str = "/api/v1/wakes";
pub const DRAINS: &str = "/api/v1/drains";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunStatus {
    #[serde(default)]
    pub session_name: String,
    #[serde(default)]
    pub run_name: String,
    #[serde(default)]
    pub step: u64,
    pub memo_title: Option<String>,
    pub memo_path: Option<String>,
    pub session_dir: Option<String>,
    pub memo_sha256: Option<String>,
    #[serde(default)]
    pub is_test: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    pub run_id: RunId,
    pub session_id: SessionId,
    pub node_id: NodeId,
    pub state: RunState,
    pub pause_requested: bool,
    pub stop_requested: bool,
    pub wake_state: Option<WakeState>,
    pub exit_code: Option<i32>,
    pub fail_reason: Option<Failure>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrainRequest {
    pub scope: DrainScope,
    pub reason: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventReceipt {
    pub event_id: EventId,
}
