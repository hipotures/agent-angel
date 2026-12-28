//! Decisions made locally even when the Hub is unreachable.
use angel_core::*;
use std::process::{Command, Stdio};
use std::time::Duration;

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

pub fn heartbeat_alarm(state: RunState, silence: Option<Duration>) -> bool {
    state == RunState::Running && silence.is_some_and(|s| s >= Duration::from_secs(120))
}

/// The caller checks checkpoint readability and resolves the original console
/// before accepting the continuation. Never mutate the previous run.
pub fn resume(
    previous: &RunSpec,
    state: RunState,
    checkpoint_valid: bool,
    console_alive: bool,
    no_wake: bool,
) -> Result<RunSpec> {
    if !matches!(state, RunState::Stopped | RunState::Failed | RunState::Hung) || !checkpoint_valid
    {
        return Err(Error::Invalid("resumable run and checkpoint required"));
    }
    if !no_wake && !console_alive {
        return Err(Error::Invalid("no live console; use --no-wake"));
    }
    let mut next = previous.clone();
    next.id = RunId::random();
    next.run_name = None;
    next.continued_from = Some(previous.id);
    next.no_wake = no_wake;
    next.reset_session = false;
    next.validate()?;
    Ok(next)
}

/// session_dir is mounted at the same absolute path inside the sandbox.
pub fn command(run: &RunSpec) -> Result<CommandSpec> {
    run.validate()?;
    let mut env = Environment::from([("A2_RUN_ID".into(), run.id.to_string())]);
    env.insert("A2_SESSION".into(), run.session.name.clone());
    let cwd = run.session.session_dir.clone();
    let argv = if run.continued_from.is_some() {
        env.insert("A2_CONTINUE".into(), "1".into());
        env.insert(
            "A2_CHECKPOINT".into(),
            cwd.join(".a2/checkpoint.json")
                .to_str()
                .ok_or(Error::Invalid("checkpoint path"))?
                .into(),
        );
        run.resume_cmd.as_ref().unwrap_or(&run.command)
    } else {
        &run.command
    };
    Ok(CommandSpec {
        run_id: run.id,
        argv: argv.clone(),
        env,
        cwd,
    })
}

/// The daemon drains both pipes concurrently into separate bounded log sinks.
/// Never give the sandbox a regular log file as stdout or stderr.
pub fn pipe_output(child: &mut Command) {
    child.stdout(Stdio::piped()).stderr(Stdio::piped());
}
pub mod logs;

/// Atomically publish the complete UUID even if two daemons start together.
/// An unreadable or corrupt existing identity must never be silently replaced.
pub fn node_id(state_dir: &std::path::Path) -> std::io::Result<NodeId> {
    use std::{
        fs,
        io::{self, Write},
    };
    fs::create_dir_all(state_dir)?;
    let path = state_dir.join("node_id");
    let read = || {
        fs::read_to_string(&path)?
            .trim()
            .parse::<NodeId>()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    };
    match read() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        other => return other,
    }
    let id = NodeId::random();
    let tmp = state_dir.join(format!(".node_id.{id}"));
    let f = fs::File::create_new(&tmp)?;
    let publish = || -> io::Result<()> {
        writeln!(&f, "{id}")?;
        f.sync_all()?;
        match fs::hard_link(&tmp, &path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            result => result,
        }
    };
    let result = publish();
    fs::remove_file(tmp)?;
    result?;
    fs::File::open(state_dir)?.sync_all()?;
    read()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_identity() -> std::io::Result<()> {
        let path = std::env::temp_dir().join(NodeId::random().to_string());
        let id = node_id(&path)?;
        assert_eq!(node_id(&path)?, id);
        std::fs::write(path.join("node_id"), "bad")?;
        assert_eq!(
            node_id(&path).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        std::fs::remove_dir_all(path)
    }
}
pub mod runtime;
