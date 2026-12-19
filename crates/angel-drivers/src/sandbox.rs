use super::err;
use angel_core::*;
use std::{fs, path::Path};
pub struct SystemdBwrapDriver;
#[async_trait::async_trait]
impl SandboxDriver for SystemdBwrapDriver {
    fn wrap(&self, cmd: CommandSpec, p: &SandboxPolicy) -> Result<CommandSpec> {
        p.validate()?;
        let dir = cmd.cwd.canonicalize().map_err(err)?;
        let home = std::env::home_dir().ok_or(Error::Invalid("home"))?;
        if dir != cmd.cwd
            || home.starts_with(&dir)
            || [
                ".ssh", ".config", ".local", ".claude", ".codex", ".gemini", ".gnupg",
            ]
            .iter()
            .any(|d| dir.starts_with(home.join(d)))
            || ["/etc", "/proc", "/dev", "/sys", "/usr", "/run"]
                .iter()
                .any(|d| dir.starts_with(d))
        {
            return Err(Error::Invalid("unsafe session directory"));
        }
        let mut argv = vec![
            "systemd-run".into(),
            "--user".into(),
            "--scope".into(),
            "--quiet".into(),
            format!("--unit=a2-run-{}.scope", cmd.run_id),
            format!("--property=MemoryMax={}", p.memory_max_bytes),
            format!("--property=CPUQuota={}%", p.cpu_quota_pct),
            format!("--property=TasksMax={}", p.tasks_max),
        ];
        let mut args = vec![
            "bwrap",
            "--die-with-parent",
            "--new-session",
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-uts",
            "--unshare-user",
            "--disable-userns",
            "--cap-drop",
            "ALL",
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/local/bin:/usr/bin:/bin",
            "--setenv",
            "HOME",
            "/tmp",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--tmpfs",
            "/tmp",
            "--tmpfs",
            "/dev/shm",
        ];
        if !p.network {
            args.push("--unshare-net")
        }
        for s in [
            "/usr",
            "/lib",
            "/lib64",
            "/bin",
            "/etc/ld.so.cache",
            "/etc/alternatives",
            "/etc/ssl/certs",
            "/etc/resolv.conf",
            "/etc/hosts",
        ] {
            if Path::new(s).exists() {
                args.extend(["--ro-bind", s, s]);
            }
        }
        argv.extend(args.into_iter().map(String::from));
        if p.gpu {
            if !Path::new("/dev/nvidiactl").exists() {
                return Err(Error::Invalid("GPU unavailable"));
            }
            for entry in fs::read_dir("/dev").map_err(err)? {
                let path = entry.map_err(err)?.path().display().to_string();
                if path.starts_with("/dev/nvidia") {
                    argv.extend(["--dev-bind".into(), path.clone(), path])
                }
            }
            for s in ["/sys", "/proc/driver/nvidia"] {
                if Path::new(s).exists() {
                    argv.extend(["--ro-bind".into(), s.into(), s.into()]);
                }
            }
        }
        if let Some(ProgressChannel::UnixSocket { host_path }) = &p.progress {
            argv.extend([
                "--ro-bind".into(),
                host_path.display().to_string(),
                "/run/a2-progress.sock".into(),
                "--setenv".into(),
                "A2_PROGRESS_SOCKET".into(),
                "/run/a2-progress.sock".into(),
            ]);
        }
        for (k, v) in cmd.env {
            argv.extend(["--setenv".into(), k, v]);
        }
        let path = dir.display().to_string();
        argv.extend([
            "--bind".into(),
            path.clone(),
            path.clone(),
            "--chdir".into(),
            path,
            "--ro-bind".into(),
            std::env::current_exe().map_err(err)?.display().to_string(),
            "/a2".into(),
            "--remount-ro".into(),
            "/".into(),
            "--".into(),
            "/a2".into(),
            "_exec".into(),
            serde_json::to_string(p).map_err(err)?,
        ]);
        argv.extend(cmd.argv);
        Ok(CommandSpec {
            run_id: cmd.run_id,
            argv,
            cwd: dir,
            env: Environment::new(),
        })
    }
    async fn verify_self_test(&self, p: &SandboxPolicy) -> Result<Vec<SandboxTestResult>> {
        let cwd = std::env::temp_dir().join(RunId::random().to_string());
        fs::create_dir(&cwd).map_err(err)?;
        let mut test = p.clone();
        test.rlimit_fsize = 1024;
        let home = std::env::home_dir().unwrap_or_default();
        let mut tests = vec![
            (
                "home",
                format!(
                    "test ! -e '{0}/.ssh' && test ! -e '{0}/.config/agent-angel/token' && test ! -e '{0}/.codex'",
                    home.display()
                ),
            ),
            (
                "write",
                "touch local && ! touch /usr/forbidden 2>/dev/null".into(),
            ),
            (
                "fsize",
                "! dd if=/dev/zero of=test bs=4096 count=1 2>/dev/null".into(),
            ),
            (
                "gpu",
                format!("test {} -e /dev/nvidiactl", if p.gpu { "" } else { "!" }),
            ),
        ];
        if !p.network {
            tests.push((
                "network",
                format!(
                    "test \"$(readlink /proc/self/ns/net)\" != '{}'",
                    fs::read_link("/proc/self/ns/net").map_err(err)?.display()
                ),
            ))
        }
        let mut out = vec![];
        for (name, script) in tests {
            let cmd = self.wrap(
                CommandSpec {
                    run_id: RunId::random(),
                    argv: vec!["sh".into(), "-c".into(), script],
                    env: Environment::new(),
                    cwd: cwd.clone(),
                },
                &test,
            )?;
            let r = tokio::process::Command::new(&cmd.argv[0])
                .args(&cmd.argv[1..])
                .output()
                .await
                .map_err(err)?;
            out.push(SandboxTestResult {
                name: name.into(),
                passed: r.status.success(),
                detail: String::from_utf8_lossy(&r.stderr).into_owned(),
            });
        }
        fs::remove_dir_all(cwd).map_err(err)?;
        Ok(out)
    }
}
