//! Compile with cargo build -p angel-node --example runner --release.
//! Copy the binary into the session directory before submit.
use anyhow::Result;
use std::{env, fs, process::ExitCode, thread::sleep, time::Duration};
fn main() -> Result<ExitCode> {
    let mut next = if env::var("A2_CONTINUE").as_deref() == Ok("1") {
        serde_json::from_slice::<u64>(&fs::read(env::var("A2_CHECKPOINT")?)?)?
    } else {
        0
    };
    loop {
        if fs::exists(".a2/stop")? {
            fs::write(".a2/checkpoint.tmp", next.to_string())?;
            fs::rename(".a2/checkpoint.tmp", ".a2/checkpoint.json")?;
            fs::write("partial.txt", format!("completed {next}"))?;
            fs::remove_file(".a2/stop")?;
            if fs::exists(".a2/paused")? {
                fs::remove_file(".a2/paused")?;
            }
            return Ok(ExitCode::from(75));
        }
        if fs::exists(".a2/pause")? {
            fs::write(".a2/paused", "")?;
            sleep(Duration::from_secs(5));
            continue;
        }
        if fs::exists(".a2/paused")? {
            fs::remove_file(".a2/paused")?;
        }
        if next >= 60 {
            break;
        }
        // A real runner releases the GPU before returning to this loop.
        sleep(Duration::from_secs(2));
        next += 1;
        println!("experiment {next}");
        fs::write(
            env::var("A2_HEARTBEAT").unwrap_or(".a2/heartbeat".into()),
            next.to_string(),
        )?;
    }
    Ok(ExitCode::SUCCESS)
}
