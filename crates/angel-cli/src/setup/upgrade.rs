use super::*;
use angel_node::runtime::update::{self, Handover};
use anyhow::bail;
use std::{io::Read, path::Path, time::Duration};

const UNIT: &str = "angeld-update.service";

pub(super) fn serialize(wait: bool) -> Result<fs::File> {
    fs::create_dir_all(state())?;
    let lock = fs::File::create(state().join("install.lock"))?;
    if wait {
        // systemd may start the worker just before its parent returns.
        lock.lock()?;
    } else {
        lock.try_lock()
            .context("another install or angeld-update.service is already running")?;
    }
    Ok(lock)
}

// run.json is authoritative for old daemons. For new daemons it is also a
// final check against losing an unreadable or unsupervised job on restart.
fn idle(expected_queued: usize, switch_hub: bool) -> Result<bool> {
    let dir = state().join("runs");
    let mut queued = 0;
    if !dir.try_exists()? {
        return Ok(expected_queued == 0);
    }
    for entry in fs::read_dir(dir)? {
        let path = entry?.path().join("run.json");
        if !path.try_exists()? {
            continue;
        }
        let record: Value = serde_json::from_slice(&fs::read(&path)?)?;
        if switch_hub && !record["pending_transition"].is_null() {
            return Ok(false);
        }
        let status: RunState = serde_json::from_value(record["status"].clone())
            .with_context(|| format!("unknown run status in {}", path.display()))?;
        if status == RunState::Queued {
            queued += 1;
        } else if !status.terminal() {
            return Ok(false);
        }
    }
    Ok(queued == expected_queued)
}

fn delivered() -> Result<bool> {
    let path = state().join("spool.jsonl");
    Ok(!path.try_exists()? || path.metadata()?.len() == 0)
}

pub(super) fn acquire(wait: bool, switch_hub: bool) -> Result<Handover> {
    loop {
        // A queue belongs to the Hub that accepted it. Do not pause dispatch
        // while waiting for the old Hub to finish its work and receive events.
        let lease = update::prepare(wait && !switch_hub)?;
        let ready = match &lease {
            Handover::Busy => false,
            Handover::Ready(_, queued) => {
                if switch_hub {
                    *queued == 0 && idle(0, true)? && delivered()?
                } else {
                    ensure!(
                        idle(*queued, false)?,
                        "outstanding run or queue differs from angeld state"
                    );
                    true
                }
            }
            Handover::Legacy | Handover::Offline => {
                idle(0, switch_hub)? && (!switch_hub || delivered()?)
            }
        };
        if ready && wait && matches!(lease, Handover::Legacy) {
            // Legacy angeld saves the final state before writing its summary
            // and exit event. Check again after allowing those writes to finish.
            std::thread::sleep(Duration::from_secs(1));
            if !idle(0, switch_hub)? || switch_hub && !delivered()? {
                continue;
            }
        }
        if ready {
            return Ok(lease);
        }
        if !wait {
            return Ok(Handover::Busy);
        }
        ensure!(
            !matches!(lease, Handover::Offline),
            "angeld is offline with outstanding work"
        );
        drop(lease);
        std::thread::sleep(Duration::from_secs(2));
    }
}

pub(super) fn verify(lease: &Handover, switch_hub: bool) -> Result<()> {
    if let Handover::Ready(connection, _) = lease {
        let mut connection = connection;
        connection.set_nonblocking(true)?;
        ensure!(
            matches!(connection.read(&mut [0]), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
            "lost connection to angeld during update"
        );
    } else {
        ensure!(idle(0, switch_hub)?, "angeld has an outstanding run");
    }
    ensure!(
        !switch_hub || delivered()?,
        "undelivered events for the previous Hub"
    );
    Ok(())
}

pub(super) fn stage_binary(path: &Path) -> Result<()> {
    // The background worker can unlink its private executable on startup.
    fs::copy("/proc/self/exe", path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

pub(super) fn unstage_worker() -> Result<()> {
    let exe = env::current_exe()?;
    if exe.parent() == Some(state().join("updates").as_path())
        && exe
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| uuid::Uuid::try_parse(s).is_ok())
    {
        fs::remove_file(exe)?;
    }
    Ok(())
}

pub(super) fn defer(url: Option<&str>, driver: Option<&str>) -> Result<Value> {
    let dir = state().join("updates");
    fs::create_dir_all(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let exe = dir.join(uuid::Uuid::new_v4().to_string());
    let schedule = || -> Result<()> {
        stage_binary(&exe)?;
        let mut cmd = Command::new("systemd-run");
        cmd.args([
            "--user",
            "--quiet",
            "--collect",
            "--service-type=exec",
            "--unit",
            UNIT,
        ]);
        for key in ["CODEX_HOME", "CLAUDE_CONFIG_DIR"] {
            if env::var_os(key).is_some() {
                cmd.arg(format!("--setenv={key}"));
            }
        }
        cmd.arg("--").arg(&exe).args(["install", "--yes", "--wait"]);
        if let Some(url) = url {
            cmd.args(["--hub-url", url]);
        }
        if let Some(driver) = driver {
            cmd.args(["--driver", driver]);
        }
        let result = cmd.output().context("schedule angeld update")?;
        if !result.status.success() {
            bail!(
                "unable to schedule {UNIT}: {}",
                String::from_utf8_lossy(&result.stderr).trim()
            );
        }
        Ok(())
    };
    if let Err(e) = schedule() {
        let _ = fs::remove_file(exe);
        return Err(e);
    }
    Ok(json!({"deferred":true,"service":UNIT,"restarted":false}))
}

// Keep the old directory entries until systemd has accepted the restart.
// In particular, do not unlink the running daemon's executable while it
// might still be needed to wrap a queued job after a failed installation.
#[derive(Default)]
pub(super) struct Changes {
    replaced: Vec<(PathBuf, Option<PathBuf>)>,
    committed: bool,
}

impl Changes {
    pub fn replace(&mut self, path: &Path, contents: Option<&[u8]>) -> Result<()> {
        let temp = path.with_file_name(format!(".a2-{}", uuid::Uuid::new_v4()));
        let exists = path.try_exists()? || path.is_symlink();
        ensure!(!path.is_dir(), "{} is a directory", path.display());
        let publish = || -> Result<()> {
            match contents {
                Some(bytes) => atomic(&temp, bytes)?,
                None => stage_binary(&temp)?,
            }
            if exists {
                update::exchange(&temp, path)?;
            } else {
                fs::rename(&temp, path)?;
            }
            Ok(())
        };
        if let Err(e) = publish() {
            let _ = fs::remove_file(temp);
            return Err(e).with_context(|| format!("install {}", path.display()));
        }
        self.replaced
            .push((path.to_owned(), exists.then_some(temp)));
        Ok(())
    }

    pub fn link(&mut self, path: &Path) -> Result<()> {
        symlink("a2", path)?;
        self.replaced.push((path.to_owned(), None));
        Ok(())
    }

    pub fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for Changes {
    fn drop(&mut self) {
        for (path, backup) in self.replaced.iter().rev() {
            let result = match (self.committed, backup) {
                (false, Some(old)) => fs::rename(old, path),
                (false, None) => fs::remove_file(path),
                (true, Some(old)) => fs::remove_file(old),
                (true, None) => continue,
            };
            if let Err(e) = result {
                eprintln!("install cleanup for {}: {e}", path.display());
            }
        }
    }
}
