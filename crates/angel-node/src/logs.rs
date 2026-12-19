//! One current file and one previous generation per stream. Use a private,
//! per-run directory outside the sandbox. Continue draining on write failure.
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
    process::Child,
    thread,
};

pub const DEFAULT_CHUNK_BYTES: u64 = 16 * 1024 * 1024;

fn rotate(mut input: impl Read, dir: &Path, name: &str, limit: u64) -> io::Result<()> {
    let path = dir.join(name);
    let backup = dir.join(format!("{name}.1"));
    let mut buf = [0; 8192];
    let mut write = || -> io::Result<()> {
        if limit == 0 {
            return Err(io::Error::other("zero log size"));
        }
        let mut file = File::create_new(&path)?;
        let mut left = limit;
        loop {
            let size = left.min(buf.len() as u64) as usize;
            let n = match input.read(&mut buf[..size]) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            if n == 0 {
                return Ok(());
            }
            if left == limit && file.metadata()?.len() != 0 {
                fs::rename(&path, &backup)?;
                file = File::create_new(&path)?;
            }
            file.write_all(&buf[..n])?;
            left -= n as u64;
            if left == 0 {
                left = limit
            }
        }
    };
    let result = write();
    if result.is_err() {
        let _ = io::copy(&mut input, &mut io::sink());
    }
    result
}

pub fn drain(child: &mut Child, dir: &Path, limit: u64) -> io::Result<()> {
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("stdout must be piped"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("stderr must be piped"))?;
    thread::scope(|s| {
        let out = s.spawn(move || rotate(stdout, dir, "stdout.log", limit));
        let err = rotate(stderr, dir, "stderr.log", limit);
        out.join()
            .map_err(|_| io::Error::other("log worker panicked"))??;
        err
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drains_both_streams_with_bounded_files() -> io::Result<()> {
        let dir = std::env::temp_dir().join(angel_core::RunId::random().to_string());
        fs::create_dir(&dir)?;
        let mut cmd = std::process::Command::new("sh");
        cmd.args([
            "-c",
            "ulimit -f 1; head -c 262144 /dev/zero >&2; head -c 262144 /dev/zero; printf end",
        ]);
        crate::pipe_output(&mut cmd);
        let mut child = cmd.spawn()?;
        drain(&mut child, &dir, 4096)?;
        assert!(child.wait()?.success());
        assert_eq!(fs::read(dir.join("stdout.log"))?, b"end");
        for path in ["stdout.log.1", "stderr.log", "stderr.log.1"] {
            assert_eq!(fs::metadata(dir.join(path))?.len(), 4096);
        }
        fs::remove_dir_all(dir)
    }
}
