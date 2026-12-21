use super::err;
use angel_core::*;
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    sync::Mutex,
    time::{Duration, SystemTime},
};
pub struct FileA2Control;
pub fn control_dir(d: &Path) -> Result<std::path::PathBuf> {
    let a = d.join(".a2");
    if let Err(e) = fs::create_dir(&a)
        && e.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(err(e));
    }
    if !a.symlink_metadata().map_err(err)?.is_dir() {
        return Err(Error::Invalid("unsafe .a2"));
    }
    Ok(a)
}
pub fn write_marker(d: &Path, name: &str, text: &str) -> Result<()> {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    if !matches!(name, "pause" | "stop" | "session_id" | "summary.txt") {
        return Err(Error::Invalid("unknown marker"));
    }
    let fd = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_DIRECTORY)
        .open(control_dir(d)?)
        .map_err(err)?;
    let a = std::path::PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd()));
    let temp = a.join(EventId::random().to_string());
    let mut f = fs::File::create_new(&temp).map_err(err)?;
    f.write_all(text.as_bytes()).map_err(err)?;
    fs::rename(temp, a.join(name)).map_err(err)
}
impl JobControl for FileA2Control {
    fn request_pause(&self, d: &Path, r: &str) -> Result<()> {
        write_marker(
            d,
            "pause",
            &format!(
                "reason={r}\nts={}\n",
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
            ),
        )
    }
    fn clear_pause(&self, d: &Path) -> Result<()> {
        match fs::remove_file(control_dir(d)?.join("pause")) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            r => r.map_err(err),
        }
    }
    fn is_paused(&self, d: &Path) -> Result<bool> {
        Ok(control_dir(d)?.join("paused").is_file())
    }
    fn request_stop(&self, d: &Path) -> Result<()> {
        write_marker(d, "stop", "")
    }
}
pub struct DiskInodeProbe;
pub struct CgroupOomProbe;
pub struct FdLeakProbe;
#[derive(Default)]
pub struct GpuNvmlProbe {
    idle: Mutex<u32>,
}
pub struct MetricsHeartbeatProbe {
    pub start: SystemTime,
    pub path: std::path::PathBuf,
}
fn report(status: Severity, code: &str, v: Value) -> ProbeReport {
    ProbeReport {
        status,
        code: code.into(),
        summary: format!("{code} {v}"),
        details_json: v,
    }
}
pub fn disk_status(free: u64, inodes: f64) -> (Severity, &'static str) {
    if inodes < 2. {
        (Severity::Critical, "LOW_INODES")
    } else if free < 2_000_000_000 {
        (Severity::Critical, "LOW_DISK")
    } else if inodes < 15. {
        (Severity::Warn, "LOW_INODES")
    } else if free < 20_000_000_000 {
        (Severity::Warn, "LOW_DISK")
    } else {
        (Severity::Ok, "DISK")
    }
}
#[async_trait::async_trait]
impl HealthProbe for DiskInodeProbe {
    fn name(&self) -> &str {
        "disk"
    }
    async fn check(&self, c: &ProbeContext<'_>) -> Result<ProbeReport> {
        self.check_local(c.session_dir)
    }
}
impl DiskInodeProbe {
    pub fn check_local(&self, dir: &Path) -> Result<ProbeReport> {
        let mut worst = report(Severity::Ok, "DISK", json!({}));
        for path in [dir, Path::new("/tmp")] {
            let s = nix::sys::statvfs::statvfs(path).map_err(err)?;
            let bytes = s.blocks_available().saturating_mul(s.fragment_size());
            let pct = if s.files() == 0 {
                100.
            } else {
                s.files_available() as f64 * 100. / s.files() as f64
            };
            let capacity = s.blocks().saturating_mul(s.fragment_size());
            let (level, code) = if capacity <= 20_000_000_000 && capacity > 0 {
                let ratio = bytes as f64 / capacity as f64;
                let normalized = if ratio < 0.02 {
                    0
                } else if ratio < 0.15 {
                    2_000_000_000
                } else {
                    20_000_000_000
                };
                disk_status(normalized, pct)
            } else {
                disk_status(bytes, pct)
            };
            if worst.status == Severity::Ok || level == Severity::Critical {
                worst = report(
                    level,
                    code,
                    json!({"path":path,"free":bytes,"inodes_pct":pct}),
                );
            }
        }
        Ok(worst)
    }
}
pub async fn top(dir: &Path, inodes: bool) -> Vec<String> {
    let mut cmd = tokio::process::Command::new("du");
    cmd.kill_on_drop(true)
        .args([
            "-x",
            "--max-depth=1",
            if inodes { "--inodes" } else { "-k" },
            "--",
        ])
        .arg(dir);
    let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(8), cmd.output()).await else {
        return vec![];
    };
    let mut lines: Vec<_> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(String::from)
        .collect();
    lines.sort_by_cached_key(|s| {
        std::cmp::Reverse(
            s.split_whitespace()
                .next()
                .unwrap_or("")
                .parse::<u64>()
                .unwrap_or_default(),
        )
    });
    lines.into_iter().skip(1).take(5).collect()
}
#[async_trait::async_trait]
impl HealthProbe for CgroupOomProbe {
    fn name(&self) -> &str {
        "oom"
    }
    async fn check(&self, c: &ProbeContext<'_>) -> Result<ProbeReport> {
        let events = fs::read_to_string(c.cgroup.join("memory.events")).map_err(err)?;
        let oom = events
            .lines()
            .any(|l| l.starts_with("oom_kill ") && l != "oom_kill 0");
        Ok(report(
            if oom {
                Severity::Critical
            } else {
                Severity::Ok
            },
            "OOM",
            json!(events),
        ))
    }
}
#[async_trait::async_trait]
impl HealthProbe for FdLeakProbe {
    fn name(&self) -> &str {
        "fd"
    }
    async fn check(&self, c: &ProbeContext<'_>) -> Result<ProbeReport> {
        let d = format!("/proc/{}", c.pid);
        let n = fs::read_dir(format!("{d}/fd")).map_err(err)?.count();
        let limits = fs::read_to_string(format!("{d}/limits")).map_err(err)?;
        let limit = limits
            .lines()
            .find(|l| l.starts_with("Max open files"))
            .and_then(|l| l.split_whitespace().nth(3)?.parse::<usize>().ok())
            .unwrap_or(usize::MAX);
        let pct = n as f64 * 100. / limit as f64;
        Ok(report(
            if pct >= 95. {
                Severity::Critical
            } else if pct >= 80. {
                Severity::Warn
            } else {
                Severity::Ok
            },
            "FD_LEAK",
            json!({"open":n,"limit":limit}),
        ))
    }
}
#[async_trait::async_trait]
impl HealthProbe for MetricsHeartbeatProbe {
    fn name(&self) -> &str {
        "heartbeat"
    }
    async fn check(&self, c: &ProbeContext<'_>) -> Result<ProbeReport> {
        let updated = c
            .session_dir
            .join(&self.path)
            .symlink_metadata()
            .and_then(|m| m.modified())
            .unwrap_or(self.start)
            .max(self.start);
        let age = updated.elapsed().unwrap_or_default();
        Ok(report(
            if !c.paused && age >= Duration::from_secs(120) {
                Severity::Warn
            } else {
                Severity::Ok
            },
            "HUNG",
            json!({"age":age.as_secs()}),
        ))
    }
}
#[async_trait::async_trait]
impl HealthProbe for GpuNvmlProbe {
    fn name(&self) -> &str {
        "nvml"
    }
    async fn check(&self, c: &ProbeContext<'_>) -> Result<ProbeReport> {
        let nv = nvml_wrapper::Nvml::init().map_err(err)?;
        let mut used = 0;
        let mut util = 0;
        let count = nv.device_count().map_err(err)?;
        if count == 0 {
            return Err(Error::Invalid("no NVML devices"));
        }
        for i in 0..count {
            let d = nv.device_by_index(i).map_err(err)?;
            used += d.memory_info().map_err(err)?.used;
            util += d.utilization_rates().map_err(err)?.gpu;
        }
        let mut n = self.idle.lock().unwrap();
        *n = if util == 0 && !c.paused { *n + 1 } else { 0 };
        Ok(report(
            if *n >= 10 {
                Severity::Warn
            } else {
                Severity::Ok
            },
            "GPU_IDLE",
            json!({"vram":used,"util":util}),
        ))
    }
}
pub fn nvml_available() -> bool {
    nvml_wrapper::Nvml::init().is_ok()
}

/// NVML registrations must remain alive between probe ticks.
pub fn xid_events() -> tokio::sync::mpsc::Receiver<String> {
    let (tx, rx) = tokio::sync::mpsc::channel(16);
    std::thread::spawn(move || {
        use nvml_wrapper::{Nvml, bitmasks::event::EventTypes, error::NvmlError};
        let listen = || -> std::result::Result<(), Box<dyn std::error::Error>> {
            let nv = Nvml::init()?;
            let mut set = nv.create_event_set()?;
            for i in 0..nv.device_count()? {
                set = nv
                    .device_by_index(i)?
                    .register_events(EventTypes::CRITICAL_XID_ERROR, set)?;
            }
            while !tx.is_closed() {
                match set.wait(1000) {
                    Ok(data) => {
                        let _ = tx.try_send(format!(
                            "GPU {:?} Xid {:?}",
                            data.device.index(),
                            data.event_data
                        ));
                    }
                    Err(NvmlError::Timeout) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            Ok(())
        };
        if let Err(e) = listen() {
            eprintln!("NVML events: {e}")
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn thresholds() {
        assert_eq!(
            disk_status(30_000_000_000, 14.),
            (Severity::Warn, "LOW_INODES")
        );
        assert_eq!(
            disk_status(30_000_000_000, 1.),
            (Severity::Critical, "LOW_INODES")
        );
        assert_eq!(
            disk_status(1_000_000_000, 14.),
            (Severity::Critical, "LOW_DISK")
        );
    }
    #[test]
    fn file_contract() {
        let d = std::env::temp_dir().join(RunId::random().to_string());
        fs::create_dir(&d).unwrap();
        FileA2Control.request_pause(&d, "test").unwrap();
        assert!(!FileA2Control.is_paused(&d).unwrap());
        fs::write(d.join(".a2/paused"), "").unwrap();
        assert!(FileA2Control.is_paused(&d).unwrap());
        FileA2Control.request_stop(&d).unwrap();
        FileA2Control.clear_pause(&d).unwrap();
        assert!(d.join(".a2/stop").exists());
        fs::remove_dir_all(d).unwrap()
    }
}
