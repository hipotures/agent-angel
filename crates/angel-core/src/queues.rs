//! Queue order is owned by the compute node. Remote operations use live
//! requests, never commands that could execute after a node reconnects.
use crate::{NodeId, RunId, RunState};
use serde::{Deserialize, Serialize};

pub const QUEUE_CAPABILITY: &str = "queue-control-v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preview {
    Memo,
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum QueueRequest {
    List,
    Hold {
        queue: String,
    },
    Resume {
        queue: String,
    },
    Move {
        run_id: RunId,
        position: usize,
        // A position is only meaningful in the order the operator saw.
        expected: Vec<RunId>,
    },
    Cancel {
        run_id: RunId,
        reason: String,
    },
    Clear {
        queue: String,
        expected: Vec<RunId>,
        reason: String,
    },
    Read {
        run_id: RunId,
        stream: Preview,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueRun {
    pub run_id: RunId,
    pub run_name: String,
    pub session_name: String,
    pub profile: String,
    pub memo_title: String,
    pub is_test: bool,
    pub no_wake: bool,
    pub state: RunState,
    /// One-based for waiting work. The current run does not take a position.
    pub position: Option<usize>,
    pub started_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueInfo {
    pub name: String,
    pub held: bool,
    pub runs: Vec<QueueRun>,
}
impl QueueInfo {
    pub fn waiting(&self) -> Vec<RunId> {
        self.runs
            .iter()
            .filter(|r| r.position.is_some())
            .map(|r| r.run_id)
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueSnapshot {
    pub node_id: NodeId,
    pub hostname: String,
    /// An installer is temporarily blocking new starts across all queues.
    #[serde(default)]
    pub update_pending: bool,
    pub queues: Vec<QueueInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum QueueReply {
    Snapshot(QueueSnapshot),
    Applied {
        node_id: NodeId,
        queue: String,
        held: bool,
        waiting: Vec<RunId>,
        cancelled: Vec<RunId>,
    },
    Text {
        text: String,
        changed: bool,
    },
    Error {
        message: String,
    },
}
