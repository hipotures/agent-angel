use super::*;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

// run.json remains the source of membership and terminal states. A single
// atomic file orders existing IDs and holds queues (including empty ones).
// Departed IDs are harmless. Later submissions follow the saved permutation.
#[derive(Default, Deserialize, Serialize)]
struct Plan {
    held: BTreeSet<String>,
    order: Vec<RunId>,
}

impl Plan {
    fn load() -> Result<Self> {
        let bytes = match fs::read(state().join("queues.json")) {
            Ok(data) => data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.into()),
        };
        let plan: Self = from_slice(&bytes).context("invalid queues.json")?;
        ensure!(
            plan.held.iter().all(|q| valid_session_name(q)),
            "invalid held queue"
        );
        ensure!(
            plan.order.iter().collect::<HashSet<_>>().len() == plan.order.len(),
            "duplicate queue ID"
        );
        Ok(plan)
    }

    fn save(&self) -> Result<()> {
        atomic(&state().join("queues.json"), &to_vec(self)?)?;
        Ok(())
    }
}

pub(super) fn check_plan() -> Result<()> {
    Plan::load().map(|_| ())
}

#[derive(Default)]
pub(super) struct Scheduler {
    pub pending: VecDeque<Record>,
    pub held: BTreeSet<String>,
}

impl Scheduler {
    pub fn restore(&mut self) -> Result<()> {
        let plan = Plan::load()?;
        self.held = plan.held;
        let pending = self.pending.make_contiguous();
        pending.sort_unstable_by_key(|r| r.order);
        ensure!(
            !pending.windows(2).any(|p| p[0].order == p[1].order),
            "duplicate queue order"
        );
        ensure!(
            pending.iter().all(|r| r.spec.queue.is_some()),
            "missing queue name"
        );
        let ranks: HashMap<_, _> = plan
            .order
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, i))
            .collect();
        pending.sort_by_key(|r| ranks.get(&r.spec.id).copied().unwrap_or(usize::MAX));
        Ok(())
    }

    pub fn take_ready(&mut self, active: &Active) -> Option<Record> {
        let index = self.pending.iter().position(|r| {
            r.spec
                .queue
                .as_ref()
                .is_some_and(|q| !self.held.contains(q))
                && !active.values().any(|(_, q)| q == &r.spec.queue)
        })?;
        self.pending.remove(index)
    }

    fn ids(&self, name: &str) -> Vec<RunId> {
        self.pending
            .iter()
            .filter(|r| r.spec.queue.as_deref() == Some(name))
            .map(|r| r.spec.id)
            .collect()
    }

    fn plan(&self) -> Plan {
        Plan {
            held: self.held.clone(),
            order: self.pending.iter().map(|r| r.spec.id).collect(),
        }
    }

    fn set_hold(&mut self, name: &str, held: bool) -> Result<()> {
        ensure!(valid_session_name(name), "invalid queue name");
        let mut plan = self.plan();
        if held {
            plan.held.insert(name.to_owned());
        } else {
            ensure!(plan.held.remove(name), "queue is not held");
        }
        plan.save()?;
        self.held = plan.held;
        Ok(())
    }

    fn find(&self, id: RunId) -> Result<usize> {
        self.pending
            .iter()
            .position(|r| r.spec.id == id)
            .context("run is no longer queued, refresh the queue")
    }

    fn move_run(&mut self, id: RunId, pos: usize, expected: &[RunId]) -> Result<String> {
        let from = self.find(id)?;
        let name = self.pending[from]
            .spec
            .queue
            .clone()
            .context("missing queue")?;
        let ids = self.ids(&name);
        ensure!(ids == expected, "queue changed, refresh before moving");
        ensure!(
            (1..=ids.len()).contains(&pos),
            "position must be in 1..={}",
            ids.len()
        );
        let to = self.find(ids[pos - 1])?;
        if from != to {
            let mut plan = self.plan();
            plan.order.remove(from);
            plan.order.insert(to, id);
            plan.save()?;
            let rec = self
                .pending
                .remove(from)
                .expect("index from the same queue");
            self.pending.insert(to, rec);
        }
        Ok(name)
    }

    // Always check membership under the same lock as dispatch. A late cancel
    // must never turn into a stop request for a running child.
    pub fn cancel(&mut self, n: &Node, id: RunId, reason: Option<String>) -> Result<String> {
        let index = self.find(id)?;
        let mut r = Record::load(id)?;
        ensure!(
            r.spec.id == id && r.status == RunState::Queued && r.order == self.pending[index].order,
            "queue record changed"
        );
        let queue = r.spec.queue.clone().context("missing queue")?;
        r.stage_transition(RunEvent::Stopped, None, reason)?;
        let result = r.publish(n);
        if result.is_ok() || Record::load(id)?.status.terminal() {
            self.pending.remove(index);
        }
        result?;
        Ok(queue)
    }

    fn snapshot(&self, n: &Node) -> Result<QueueSnapshot> {
        let mut queues = BTreeMap::new();
        for name in &self.held {
            queues.insert(
                name.clone(),
                QueueInfo {
                    name: name.clone(),
                    held: true,
                    runs: vec![],
                },
            );
        }
        let active: Vec<_> = n
            .active
            .lock()
            .unwrap()
            .values()
            .filter_map(|(id, queue)| queue.as_ref().map(|_| *id))
            .collect();
        for id in active {
            let r = Record::load(id)?;
            if !r.status.terminal() {
                add_row(&mut queues, &r, false)?;
            }
        }
        for r in &self.pending {
            add_row(&mut queues, r, true)?;
        }
        Ok(QueueSnapshot {
            node_id: n.id,
            hostname: hostname(),
            update_pending: n.dispatch_gate.try_read().is_err(),
            queues: queues.into_values().collect(),
            error: None,
        })
    }
}

fn add_row(queues: &mut BTreeMap<String, QueueInfo>, rec: &Record, waiting: bool) -> Result<()> {
    let s = &rec.spec;
    let name = s.queue.as_ref().context("missing queue")?;
    let queue = queues.entry(name.clone()).or_insert_with(|| QueueInfo {
        name: name.clone(),
        held: false,
        runs: vec![],
    });
    let position = waiting.then(|| {
        queue
            .runs
            .last()
            .and_then(|r| r.position)
            .unwrap_or_default()
            + 1
    });
    queue.runs.push(QueueRun {
        run_id: s.id,
        run_name: s.run_name.clone().unwrap_or_default(),
        session_name: s.session.name.clone(),
        profile: s.profile.clone(),
        memo_title: s.memo_title.clone(),
        is_test: s.is_test,
        no_wake: s.no_wake,
        state: rec.status,
        position,
        started_at_ms: (!waiting).then_some(rec.start),
    });
    Ok(())
}

pub(super) fn hostname() -> String {
    env::var("A2_NODE").unwrap_or_else(|_| {
        fs::read_to_string("/etc/hostname")
            .unwrap_or_default()
            .trim()
            .to_owned()
    })
}

fn reason(text: String) -> Result<String> {
    let text = text.trim();
    ensure!(
        (1..=512).contains(&text.chars().count()) && !text.chars().any(char::is_control),
        "reason must contain 1-512 printable characters"
    );
    Ok(text.to_owned())
}

pub(super) async fn request(
    n: &Arc<Node>,
    request: QueueRequest,
    remote: bool,
) -> Result<QueueReply> {
    use QueueRequest::*;
    if let Read { run_id, stream } = request {
        let node = n.clone();
        return tokio::task::spawn_blocking(move || preview(&node, run_id, stream, remote)).await?;
    }
    let mut s = tokio::time::timeout(Duration::from_secs(3), n.launches.lock())
        .await
        .context("queue is busy, retry shortly")?;
    let mut cancelled = vec![];
    let queue = match request {
        List => return Ok(QueueReply::Snapshot(s.snapshot(n)?)),
        Hold { queue } => {
            s.set_hold(&queue, true)?;
            queue
        }
        Resume { queue } => {
            s.set_hold(&queue, false)?;
            n.ready.notify_one();
            queue
        }
        Move {
            run_id,
            position,
            expected,
        } => s.move_run(run_id, position, &expected)?,
        Cancel {
            run_id,
            reason: why,
        } => {
            let queue = s.cancel(n, run_id, Some(reason(why)?))?;
            cancelled.push(run_id);
            queue
        }
        Clear {
            queue,
            expected,
            reason: why,
        } => {
            ensure!(valid_session_name(&queue), "invalid queue name");
            ensure!(
                s.ids(&queue) == expected,
                "queue changed, refresh before clearing"
            );
            let why = reason(why)?;
            for id in expected {
                s.cancel(n, id, Some(why.clone())).with_context(|| {
                    format!(
                        "clear stopped after {} cancellations, check remaining jobs",
                        cancelled.len()
                    )
                })?;
                cancelled.push(id);
            }
            queue
        }
        Read { .. } => unreachable!(),
    };
    Ok(QueueReply::Applied {
        node_id: n.id,
        held: s.held.contains(&queue),
        waiting: s.ids(&queue),
        queue,
        cancelled,
    })
}

fn preview(n: &Node, id: RunId, stream: Preview, remote: bool) -> Result<QueueReply> {
    let rec = Record::load(id)?;
    ensure!(
        rec.spec.id == id
            && rec.spec.session.compute_node_id == n.id
            && rec.spec.queue.is_some()
            && !rec.status.terminal(),
        "run is not active in a queue"
    );
    if stream == Preview::Memo {
        ensure!(
            !remote || !n.c.memo_roots.is_empty(),
            "remote memos disabled, configure memo_roots on the node"
        );
        let memo = memo::preview(n, id, remote)?;
        return Ok(QueueReply::Text {
            text: memo.text,
            changed: memo.changed,
        });
    }
    ensure!(
        !remote || n.c.share_queue_logs,
        "remote logs disabled, enable share_queue_logs on the node"
    );
    ensure!(
        rec.status != RunState::Queued,
        "logs are available after start"
    );
    let name = if stream == Preview::Stderr {
        "stderr.log"
    } else {
        "stdout.log"
    };
    let mut f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(dir(id).join(name))?;
    let meta = f.metadata()?;
    ensure!(meta.is_file() && meta.nlink() == 1, "invalid log");
    const LIMIT: u64 = 64 * 1024;
    f.seek(SeekFrom::Start(meta.len().saturating_sub(LIMIT)))?;
    let mut buf = vec![];
    f.take(LIMIT).read_to_end(&mut buf)?;
    Ok(QueueReply::Text {
        text: String::from_utf8_lossy(&buf).into_owned(),
        changed: false,
    })
}
