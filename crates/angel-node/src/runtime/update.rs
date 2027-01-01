//! A local installer keeps its connection open until systemd has restarted
//! angeld. Dropping it at any earlier point lets the old dispatcher resume.
use super::*;
use std::io::{BufRead, BufReader as SyncReader, ErrorKind};
use std::os::unix::net::UnixStream as SyncStream;
use tokio::io::AsyncReadExt;

const CHECK: &str = r#"{"prepare_install":"check"}"#;
const WAIT: &str = r#"{"prepare_install":"wait"}"#;

pub enum Handover {
    Ready(SyncStream, usize),
    Busy,
    Legacy,
    Offline,
}

pub fn prepare(wait: bool) -> Result<Handover> {
    let mut stream = match SyncStream::connect(state().join("socket")) {
        Ok(stream) => stream,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
            // A daemon that is still starting must not look like a fresh install.
            let path = state().join("lock");
            if path.try_exists()? {
                fs::File::open(path)?
                    .try_lock()
                    .context("angeld socket not ready")?;
            }
            return Ok(Handover::Offline);
        }
        Err(e) => return Err(e.into()),
    };
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    writeln!(stream, "{}", if wait { WAIT } else { CHECK })?;
    let mut reader = SyncReader::new(stream);
    let mut reply = String::new();
    reader.read_line(&mut reply)?;
    let mut value: Value = serde_json::from_str(&reply).context("invalid angeld update reply")?;
    // Before handovers existed, an unknown request was parsed as a RunSpec.
    // It fails validation before any launch or change to persistent state.
    if value["error"] == "missing field `id`" {
        return Ok(Handover::Legacy);
    }
    if wait && value["install"] == "waiting" {
        reader.get_ref().set_read_timeout(None)?;
        reply.clear();
        reader.read_line(&mut reply)?;
        value = serde_json::from_str(&reply).context("angeld disconnected during update")?;
    }
    match value["install"].as_str() {
        Some("ready") => {
            // Validate the persisted queue with the incoming binary before
            // allowing it to replace a working daemon.
            let pending: Vec<(u64, RunId)> = serde_json::from_value(value["queued"].take())?;
            queues::check_plan()?;
            if !pending.is_empty() {
                let config = config()?;
                for &(order, id) in &pending {
                    let rec = Record::load(id).with_context(|| format!("read queued run {id}"))?;
                    ensure!(
                        rec.status == RunState::Queued && rec.spec.id == id && rec.order == order,
                        "queued run {id} has inconsistent state"
                    );
                    profile_policy(&config, &rec.spec.profile)?;
                    rec.spec.validate()?;
                }
            }
            Ok(Handover::Ready(reader.into_inner(), pending.len()))
        }
        Some("busy") => Ok(Handover::Busy),
        _ => bail!("unexpected angeld update reply: {value}"),
    }
}

pub(super) async fn handle(n: &Node, line: &str, reader: &mut BufReader<UnixStream>) -> bool {
    let wait = match line.trim_end() {
        CHECK => false,
        WAIT => true,
        _ => return false,
    };
    let stream = reader.get_mut();
    let (mut input, mut output) = stream.split();
    let serve = async {
        // Only stop dispatching. In particular unpause/stop and ACK must
        // continue working while the running jobs finish and drain their logs.
        let _gate = if wait {
            let guard = n.dispatch_gate.write().await;
            output.write_all(b"{\"install\":\"waiting\"}\n").await?;
            guard
        } else if let Ok(guard) = n.dispatch_gate.try_write() {
            guard
        } else {
            return output.write_all(b"{\"install\":\"busy\"}\n").await;
        };
        loop {
            // Take both locks before testing active. No launch, command or
            // console reset can pass between the idle check and the restart.
            let idle = n.active.lock().unwrap().is_empty();
            if idle
                && let Ok(_exclusive) = n.operations.try_write()
                && n.active.lock().unwrap().is_empty()
            {
                let queued: Vec<_> = n
                    .launches
                    .lock()
                    .await
                    .pending
                    .iter()
                    .map(|rec| (rec.order, rec.spec.id))
                    .collect();
                let reply = json!({"install":"ready","queued":queued});
                output.write_all(format!("{reply}\n").as_bytes()).await?;
                return std::future::pending::<std::io::Result<()>>().await;
            }
            if !wait {
                return output.write_all(b"{\"install\":\"busy\"}\n").await;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    tokio::select! {
        _ = input.read_u8() => {}
        _ = serve => {}
    }
    true
}

/// Keep the daemon's old executable reachable (including via current_exe)
/// until the service restart has succeeded. Both paths are in the same directory.
pub fn exchange(a: &Path, b: &Path) -> std::io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    Ok(renameat_with(CWD, a, CWD, b, RenameFlags::EXCHANGE)?)
}
