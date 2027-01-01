use super::*;
use std::io::{IsTerminal, Write};
use std::time::Duration;

mod tui;

#[derive(Args)]
#[command(subcommand_precedence_over_arg = true)]
pub(super) struct Options {
    /// Show only this named queue.
    #[arg(value_name = "QUEUE")]
    filter: Option<String>,
    /// Contact an approved node through the Hub instead of the local daemon.
    #[arg(
        long,
        global = true,
        conflicts_with = "all",
        value_name = "HOSTNAME|ID"
    )]
    node: Option<String>,
    /// Show all approved nodes, including unavailable nodes.
    #[arg(long, global = true)]
    all: bool,
    /// Refresh every two seconds. With --json, print one envelope per line.
    #[arg(long, conflicts_with = "interactive")]
    watch: bool,
    /// Open the interactive queue manager.
    #[arg(short = 'i', long, conflicts_with = "json")]
    interactive: bool,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Make a waiting run the next one to start.
    Top { id: String },
    /// Move a waiting run to the end of its queue.
    Bottom { id: String },
    /// Set a waiting run's position (1 = next).
    Move { id: String, position: usize },
    /// Cancel only if the run is still queued.
    Cancel {
        id: String,
        #[arg(long, default_value = "Cancelled in a2 queue")]
        reason: String,
    },
    /// Block new starts, including the first arrival in an empty queue.
    Hold { queue: String },
    /// Allow a held queue to start work again.
    Resume { queue: String },
    /// Cancel all waiting runs in one queue after confirmation.
    Clear {
        queue: String,
        #[arg(long, default_value = "Queue cleared in a2 queue")]
        reason: String,
    },
}

#[derive(Clone)]
struct Client {
    http: reqwest::Client,
    base: String,
    node: Option<String>,
    all: bool,
    filter: Option<String>,
}

impl Client {
    fn remote(&self) -> bool {
        self.node.is_some() || self.all
    }

    async fn local(&self, req: QueueRequest) -> Result<QueueReply> {
        let response =
            tokio::time::timeout(Duration::from_secs(12), local(json!({"queue_request":req})))
                .await
                .context("angeld timeout, check queue before retrying")?
                .map_err(|e| {
                    if e.to_string() == "missing field `id`" {
                        anyhow::anyhow!(
                            "upgrade angeld with make install to enable queue management"
                        )
                    } else {
                        e
                    }
                })?;
        Ok(serde_json::from_value(response)?)
    }

    async fn send(&self, id: NodeId, req: QueueRequest) -> Result<QueueReply> {
        if self.remote() {
            let response = self
                .http
                .post(format!("{}/queues/{id}", self.base))
                .json(&req)
                .send()
                .await?;
            Ok(serde_json::from_value(body(response).await?)?)
        } else {
            self.local(req).await
        }
    }

    async fn list(&self) -> Result<Vec<QueueSnapshot>> {
        let mut nodes: Vec<QueueSnapshot> = if self.remote() {
            let response = self
                .http
                .get(format!("{}/queues", self.base))
                .query(&[("node", &self.node)])
                .send()
                .await?;
            serde_json::from_value(body(response).await?)?
        } else {
            let QueueReply::Snapshot(snapshot) = self.local(QueueRequest::List).await? else {
                bail!("unexpected queue response from angeld");
            };
            vec![snapshot]
        };
        if let Some(name) = &self.filter {
            for node in &mut nodes {
                node.queues.retain(|q| &q.name == name);
            }
        }
        Ok(nodes)
    }
}

async fn body(response: reqwest::Response) -> Result<Value> {
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        bail!("queue endpoint missing, upgrade the Hub and node");
    }
    let body = response.json::<Value>().await?;
    if body["error"] == "unknown collection" {
        bail!("upgrade the Hub to enable remote queue management");
    }
    ensure!(
        status.is_success(),
        "{}",
        body["error"].as_str().unwrap_or("Hub queue request failed")
    );
    Ok(body)
}

fn resolve<'a>(node: &'a QueueSnapshot, key: &str) -> Result<(&'a QueueInfo, &'a QueueRun)> {
    ensure!(!key.is_empty(), "missing run ID");
    let prefix = key.to_ascii_lowercase();
    let mut found = vec![];
    for q in &node.queues {
        for run in &q.runs {
            let id = run.run_id.to_string();
            let rank = if id == prefix {
                0
            } else if run.run_name == key {
                1
            } else if id.starts_with(&prefix) {
                2
            } else {
                continue;
            };
            found.push((rank, q, run));
        }
    }
    found.sort_by_key(|v| v.0);
    let &(rank, queue, run) = found.first().context("run not found in current queues")?;
    ensure!(
        found.get(1).is_none_or(|next| next.0 != rank),
        "ambiguous run, use a longer ID"
    );
    ensure!(
        run.position.is_some(),
        "only waiting runs can be moved or cancelled"
    );
    Ok((queue, run))
}

impl Action {
    fn request(self, node: &QueueSnapshot, yes: bool) -> Result<QueueRequest> {
        Ok(match self {
            Self::Hold { queue } => QueueRequest::Hold { queue },
            Self::Resume { queue } => QueueRequest::Resume { queue },
            Self::Cancel { id, reason } => QueueRequest::Cancel {
                run_id: resolve(node, &id)?.1.run_id,
                reason,
            },
            Self::Clear { queue, reason } => {
                let expected = node
                    .queues
                    .iter()
                    .find(|q| q.name == queue)
                    .context("queue not found")?
                    .waiting();
                ensure!(!expected.is_empty(), "no waiting runs to clear");
                if !yes {
                    eprintln!(
                        "Cancel {} waiting runs in {}/{}?",
                        expected.len(),
                        clean(&node.hostname),
                        clean(&queue)
                    );
                    confirm(false)?;
                }
                QueueRequest::Clear {
                    queue,
                    expected,
                    reason,
                }
            }
            Self::Top { ref id } | Self::Bottom { ref id } | Self::Move { ref id, .. } => {
                let (q, r) = resolve(node, id)?;
                let expected = q.waiting();
                let position = match self {
                    Self::Top { .. } => 1,
                    Self::Move { position, .. } => position,
                    _ => expected.len(),
                };
                QueueRequest::Move {
                    run_id: r.run_id,
                    position,
                    expected,
                }
            }
        })
    }
}

fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn state_name(s: RunState) -> String {
    json!(s).as_str().unwrap_or("?").to_owned()
}

fn elapsed(run: &QueueRun) -> String {
    let Some(start) = run.started_at_ms else {
        return "—".into();
    };
    let secs = (time::OffsetDateTime::now_utc().unix_timestamp() - start / 1000).max(0);
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

fn name(run: &QueueRun) -> String {
    format!(
        "{}{}",
        clean(&run.run_name),
        if run.is_test { " [TEST]" } else { "" }
    )
}

fn print_nodes(nodes: &[QueueSnapshot]) {
    let mut rows = vec![];
    for node in nodes {
        if let Some(error) = &node.error {
            println!("{}  ·  {}", clean(&node.hostname), clean(error));
            continue;
        }
        if node.update_pending {
            println!(
                "{}  ·  Update pending, new queue starts blocked",
                clean(&node.hostname)
            );
        }
        for q in &node.queues {
            let queue = format!("{}{}", clean(&q.name), if q.held { " [HELD]" } else { "" });
            if q.runs.is_empty() {
                rows.push(json!({"hostname":node.hostname,"queue":queue,"state":"EMPTY"}));
            }
            for run in &q.runs {
                rows.push(json!({"hostname":node.hostname,"queue":queue,
                    "pos":run.position.map(|p|p.to_string()).unwrap_or_else(||"▶".into()),
                    "state":run.state,"run_id":run.run_id,"run_name":run.run_name,"is_test":run.is_test,
                    "session":run.session_name,"elapsed":elapsed(run)}));
            }
        }
    }
    if rows.is_empty() {
        if nodes.is_empty() || nodes.iter().any(|n| n.error.is_none()) {
            println!("No active or held queues");
        }
        return;
    }
    human::table(
        &rows,
        &[
            ("NODE", "hostname"),
            ("QUEUE", "queue"),
            ("POS", "pos"),
            ("STATE", "state"),
            ("ID", "run_id"),
            ("RUN", "run_name"),
            ("SESSION", "session"),
            ("ELAPSED", "elapsed"),
        ],
    );
}

fn applied(reply: &QueueReply) -> Result<String> {
    let QueueReply::Applied {
        queue,
        held,
        waiting,
        cancelled,
        ..
    } = reply
    else {
        bail!("unexpected queue response")
    };
    let status = if *held { "held" } else { "open" };
    let mut suffix = String::new();
    if !cancelled.is_empty() {
        suffix.push_str(&format!(" · {} cancelled", cancelled.len()));
    }
    if let Some(next) = waiting.first() {
        suffix.push_str(&format!(" · next {}", &next.to_string()[..8]));
    }
    Ok(format!(
        "{} · {status} · {} waiting{suffix}",
        clean(queue),
        waiting.len()
    ))
}

pub(super) async fn run(
    options: Options,
    http: reqwest::Client,
    base: String,
    yes: bool,
    json: bool,
) -> Result<Value> {
    // clap propagates global flags passed before the subcommand after
    // checking that subcommand's argument conflicts.
    ensure!(
        !(json && options.interactive),
        "--json cannot be used with --interactive"
    );
    let client = Client {
        http,
        base,
        node: options.node,
        all: options.all,
        filter: options.filter,
    };
    if let Some(action) = options.action {
        ensure!(
            !client.all && client.filter.is_none() && !options.interactive && !options.watch,
            "select one node for a queue action, without a view or filter"
        );
        let nodes = client.list().await?;
        let [node] = nodes.as_slice() else {
            bail!("select one node")
        };
        let reply = client
            .send(node.node_id, action.request(node, yes)?)
            .await?;
        let message = applied(&reply)?;
        if !json {
            println!("{message}");
        }
        return Ok(serde_json::to_value(reply)?);
    }
    if options.interactive {
        tui::run(client).await?;
        return Ok(Value::Null);
    }
    loop {
        let nodes = client.list().await?;
        if !json {
            if options.watch && std::io::stdout().is_terminal() {
                print!("\x1b[2J\x1b[H");
            }
            print_nodes(&nodes);
        }
        if !options.watch {
            return Ok(serde_json::to_value(nodes)?);
        }
        if json
            && let Err(e) = writeln!(
                std::io::stdout(),
                "{}",
                json!({"schema_version":1,"ok":true,"data":nodes})
            )
        {
            if e.kind() == std::io::ErrorKind::BrokenPipe {
                std::process::exit(0);
            }
            return Err(e.into());
        }
        std::io::stdout().flush()?;
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}
