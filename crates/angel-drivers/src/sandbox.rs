use super::err;
use angel_core::*;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};
pub struct SystemdBwrapDriver;

/// Return standard systemd user-bus variables when unset and the socket exists
/// (for example under Codex's detached `managed-daemon`).
pub fn systemd_user_env() -> Vec<(&'static str, String)> {
    let runtime_unset = std::env::var_os("XDG_RUNTIME_DIR").is_none_or(|v| v.is_empty());
    let bus_unset = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none_or(|v| v.is_empty());
    if !runtime_unset && !bus_unset {
        return vec![];
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", nix::unistd::getuid())));
    if !runtime.join("bus").exists() {
        return vec![];
    }
    let mut out = vec![];
    if runtime_unset {
        out.push(("XDG_RUNTIME_DIR", runtime.display().to_string()));
    }
    if bus_unset {
        out.push((
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}/bus", runtime.display()),
        ));
    }
    out
}

fn supports_literal_scope_arguments() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        let mut cmd = Command::new("systemd-run");
        cmd.args(["--expand-environment=no", "--help"]);
        for (k, v) in systemd_user_env() {
            cmd.env(k, v);
        }
        cmd.output().is_ok_and(|output| output.status.success())
    })
}

// The Visualis installer writes an absolute, unquoted VISUALIS_SPOOL into its private
// service environment. Read only that setting; never source the file or
// propagate the source's authentication token into a workload. Fall back to the
// legacy Machina Visualis config path and MV_SPOOL key during migration.
pub fn visualis_spool(home: &Path) -> Result<Option<PathBuf>> {
    let config = [
        home.join(".config/visualis/source.env"),
        home.join(".config/machina-visualis/source.env"),
    ]
    .into_iter()
    .find(|path| path.exists());
    let Some(config) = config else {
        return Ok(None);
    };
    let content = match fs::read_to_string(&config) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(err(format!("Visualis source configuration: {e}"))),
    };
    let key = if content.lines().any(|line| line.starts_with("VISUALIS_SPOOL=")) {
        "VISUALIS_SPOOL"
    } else {
        "MV_SPOOL"
    };
    let prefix = format!("{key}=");
    let mut values = content
        .lines()
        .filter_map(|line| line.strip_prefix(&prefix));
    let value = values
        .next()
        .ok_or(Error::Invalid("missing VISUALIS_SPOOL in source.env"))?;
    let path = PathBuf::from(value);
    if values.next().is_some() || !path.is_absolute() || value.chars().any(char::is_control) {
        return Err(if key == "MV_SPOOL" {
            Error::Invalid("MV_SPOOL must be one absolute path")
        } else {
            Error::Invalid("VISUALIS_SPOOL must be one absolute path")
        });
    }
    let canonical = path
        .canonicalize()
        .map_err(|e| err(format!("VISUALIS_SPOOL: {e}")))?;
    if canonical != path
        || !canonical.is_dir()
        || home.starts_with(&canonical)
        || ["/tmp", "/var/tmp"]
            .iter()
            .any(|d| Path::new(d).starts_with(&canonical))
        || [
            ".ssh",
            ".config",
            ".claude",
            ".codex",
            ".gemini",
            ".gnupg",
            ".local/state/agent-angel",
            ".local/bin",
        ]
        .iter()
        .any(|d| canonical.starts_with(home.join(d)) || home.join(d).starts_with(&canonical))
        || [
            "/etc", "/proc", "/dev", "/sys", "/usr", "/run", "/lib", "/lib64", "/bin", "/boot",
        ]
        .iter()
        .any(|d| canonical.starts_with(d) || Path::new(d).starts_with(&canonical))
    {
        return Err(Error::Invalid("unsafe VISUALIS_SPOOL directory"));
    }
    Ok(Some(canonical))
}

impl SystemdBwrapDriver {
    fn wrap_host_watch_scope(&self, cmd: CommandSpec, p: &SandboxPolicy) -> Result<CommandSpec> {
        p.validate()?;
        let home = std::env::home_dir().ok_or(Error::Invalid("home directory unavailable"))?;
        let dir = cmd.cwd.canonicalize().map_err(err)?;
        if !dir.is_dir() {
            return Err(Error::Invalid("session directory"));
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
            format!("--working-directory={}", dir.display()),
        ];
        if supports_literal_scope_arguments() {
            argv.push("--expand-environment=no".into());
        }
        argv.push("--".into());
        argv.push("env".into());
        argv.push("--".into());
        let local_bin = format!("{}/.local/bin", home.display());
        let path_env = match std::env::var("PATH") {
            Ok(existing) if !existing.trim().is_empty() => {
                if existing.split(':').any(|e| e == local_bin) {
                    existing
                } else {
                    format!("{local_bin}:{existing}")
                }
            }
            _ => format!("{local_bin}:/usr/local/bin:/usr/bin:/bin"),
        };
        argv.push(format!("PATH={path_env}"));
        for (k, v) in &cmd.env {
            argv.push(format!("{k}={v}"));
        }
        argv.extend(cmd.argv.clone());
        let mut env: Environment = systemd_user_env()
            .into_iter()
            .map(|(k, v)| (k.into(), v))
            .collect();
        for (k, v) in cmd.env {
            env.insert(k, v);
        }
        Ok(CommandSpec {
            run_id: cmd.run_id,
            argv,
            env,
            cwd: dir,
        })
    }

    fn wrap_for_home(
        &self,
        cmd: CommandSpec,
        p: &SandboxPolicy,
        home: &Path,
    ) -> Result<CommandSpec> {
        p.validate()?;
        let dir = cmd.cwd.canonicalize().map_err(err)?;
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
        // Newer systemd-run versions expand $VAR and ${VAR} in scope
        // arguments on the host. Pass literal arguments to bwrap so only the
        // sandbox's shell can expand its environment. Pre-254 versions do
        // not support this option and did not expand scope arguments.
        if supports_literal_scope_arguments() {
            argv.push("--expand-environment=no".into());
        }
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
        // Trusted CPU/GPU experiment profiles may publish directly into the
        // installed Visualis source. The strict untrusted profile retains its own
        // session-only writable filesystem.
        if p.seccomp == "none"
            && let Some(spool) = visualis_spool(home)?
        {
            let path = spool
                .to_str()
                .ok_or(Error::Invalid("VISUALIS_SPOOL path"))?
                .to_owned();
            argv.extend(["--setenv".into(), "VISUALIS_SPOOL".into(), path.clone()]);
            // A spool already inside the session is visible via its bind.
            if !spool.starts_with(&dir) {
                argv.extend(["--bind".into(), path.clone(), path]);
            }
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
}

#[async_trait::async_trait]
impl SandboxDriver for SystemdBwrapDriver {
    fn wrap(&self, cmd: CommandSpec, p: &SandboxPolicy) -> Result<CommandSpec> {
        let home = std::env::home_dir().ok_or(Error::Invalid("home"))?;
        self.wrap_for_home(cmd, p, &home)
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
        if p.seccomp == "none" && visualis_spool(&home)?.is_some() {
            tests.push((
                "visualis-spool",
                "test -n \"$VISUALIS_SPOOL\" && test -d \"$VISUALIS_SPOOL\" && test -w \"$VISUALIS_SPOOL\" && test -z \"${VISUALIS_SOURCE_TOKEN+x}\"".into(),
            ));
        }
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
            let mut proc = tokio::process::Command::new(&cmd.argv[0]);
            proc.args(&cmd.argv[1..]);
            for (k, v) in systemd_user_env() {
                proc.env(k, v);
            }
            let r = proc.output().await.map_err(err)?;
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

pub fn wrap_host_watch(cmd: CommandSpec, p: &SandboxPolicy) -> Result<CommandSpec> {
    SystemdBwrapDriver.wrap_host_watch_scope(cmd, p)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        root: PathBuf,
        home: PathBuf,
        session: PathBuf,
        spool: PathBuf,
        config: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(RunId::random().to_string());
            let home = root.join("home");
            let session = root.join("session");
            let spool = home.join(".local/share/visualis/spool");
            let config = home.join(".config/visualis/source.env");
            for path in [&session, &spool, config.parent().unwrap()] {
                fs::create_dir_all(path).unwrap();
            }
            fs::write(
                &config,
                format!(
                    "VISUALIS_SPOOL={}\nVISUALIS_SOURCE_TOKEN=test-private-token\n",
                    spool.display()
                ),
            )
            .unwrap();
            Self {
                root,
                home,
                session,
                spool,
                config,
            }
        }

        fn command(&self, seccomp: &str) -> Result<CommandSpec> {
            SystemdBwrapDriver.wrap_for_home(
                CommandSpec {
                    run_id: RunId::random(),
                    argv: vec!["true".into()],
                    env: Environment::new(),
                    cwd: self.session.clone(),
                },
                &SandboxPolicy {
                    gpu: false,
                    network: false,
                    memory_max_bytes: 1024 * 1024 * 1024,
                    cpu_quota_pct: 100,
                    tasks_max: 64,
                    rlimit_as: None,
                    rlimit_fsize: 1024 * 1024,
                    rlimit_nofile: 128,
                    seccomp: seccomp.into(),
                    timeout_secs: None,
                    progress: None,
                },
                &self.home,
            )
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.root).unwrap();
        }
    }

    #[test]
    fn host_watch_uses_systemd_scope_without_bwrap() {
        let f = Fixture::new();
        let run_id = RunId::random();
        let cmd = wrap_host_watch(
            CommandSpec {
                run_id,
                argv: vec!["gh".into(), "run".into(), "watch".into()],
                env: Environment::from([("A2_RUN_ID".into(), run_id.to_string())]),
                cwd: f.session.clone(),
            },
            &SandboxPolicy {
                gpu: false,
                network: true,
                memory_max_bytes: 512 * 1024 * 1024,
                cpu_quota_pct: 100,
                tasks_max: 64,
                rlimit_as: None,
                rlimit_fsize: 64 * 1024 * 1024,
                rlimit_nofile: 1024,
                seccomp: "watch".into(),
                timeout_secs: None,
                progress: None,
            },
        )
        .unwrap();
        assert_eq!(cmd.argv[0], "systemd-run");
        assert!(cmd.argv.iter().any(|a| a == "--scope"));
        assert!(
            cmd.argv
                .iter()
                .any(|a| a == &format!("--unit=a2-run-{run_id}.scope"))
        );
        assert!(!cmd.argv.iter().any(|a| a == "bwrap" || a == "--unshare-net"));
        assert!(cmd.argv.windows(3).any(|w| w == ["gh", "run", "watch"]));
        // Verify `--` is never placed between NAME=VALUE assignments and the command
        // (GNU env would try to execute `--` as a program and exit 127).
        let env_pos = cmd.argv.iter().position(|a| a == "env").unwrap();
        let after_env = &cmd.argv[env_pos + 1..];
        let first_assign = after_env.iter().position(|a| a.contains('=')).unwrap();
        assert!(
            !after_env[first_assign..].iter().any(|a| a == "--"),
            "unexpected `--` after env assignments: {after_env:?}"
        );
    }

    #[test]
    fn visualis_spool_falls_back_to_legacy_config() {
        let f = Fixture::new();
        fs::remove_file(&f.config).unwrap();
        let legacy = f.home.join(".config/machina-visualis/source.env");
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        fs::write(&legacy, format!("MV_SPOOL={}\n", f.spool.display())).unwrap();
        let path = f.spool.to_str().unwrap();
        let argv = f.command("none").unwrap().argv;
        assert!(argv.windows(3).any(|w| w == ["--bind", path, path]));
        assert!(
            argv.windows(3)
                .any(|w| w == ["--setenv", "VISUALIS_SPOOL", path])
        );
    }

    #[test]
    fn visualis_spool_bind_is_limited_to_trusted_workloads() {
        let f = Fixture::new();
        let path = f.spool.to_str().unwrap();
        let argv = f.command("none").unwrap().argv;
        assert!(argv.windows(3).any(|w| w == ["--bind", path, path]));
        assert!(
            argv.windows(3)
                .any(|w| w == ["--setenv", "VISUALIS_SPOOL", path])
        );
        assert!(
            !argv
                .iter()
                .any(|v| v.contains("test-private-token") || v == f.config.to_str().unwrap())
        );
        let argv = f.command("strict-cpu").unwrap().argv;
        assert!(!argv.iter().any(|v| v == "VISUALIS_SPOOL" || v == path));
        fs::remove_file(&f.config).unwrap();
        assert!(
            !f.command("none")
                .unwrap()
                .argv
                .iter()
                .any(|v| v == "VISUALIS_SPOOL")
        );
    }

    #[test]
    fn visualis_spool_rejects_sensitive_and_ambiguous_paths() {
        let f = Fixture::new();
        for path in [&f.home, f.config.parent().unwrap(), Path::new("/tmp")] {
            fs::write(&f.config, format!("VISUALIS_SPOOL={}\n", path.display())).unwrap();
            assert!(f.command("none").is_err());
        }
        fs::write(
            &f.config,
            format!(
                "VISUALIS_SPOOL={0}\nVISUALIS_SPOOL={0}\n",
                f.spool.display()
            ),
        )
        .unwrap();
        assert!(f.command("none").is_err());
        let link = f.home.join("spool-link");
        std::os::unix::fs::symlink(&f.spool, &link).unwrap();
        fs::write(&f.config, format!("VISUALIS_SPOOL={}\n", link.display())).unwrap();
        assert!(f.command("none").is_err());
    }

    #[test]
    #[ignore = "requires systemd user manager, bubblewrap and user namespaces on Linux"]
    fn visualis_spool_live_bind() {
        let f = Fixture::new();
        for seccomp in ["none", "strict-cpu"] {
            let cmd = f.command(seccomp).unwrap();
            let end = cmd.argv.iter().position(|v| v == "--").unwrap();
            // Exercise the actual systemd scope and bwrap arguments, replacing
            // only the CLI resource-limit shim with a test shell.
            let script = if seccomp == "none" {
                "inside=ok; test \"${inside}\" = ok && test -z \"${VISUALIS_SOURCE_TOKEN+x}\" && test ! -e \"$1\" && mkdir \"$VISUALIS_SPOOL/test-experiment\" && printf sample > \"$VISUALIS_SPOOL/test-experiment/pending.json\""
            } else {
                "test -z \"${VISUALIS_SPOOL+x}\" && test ! -e \"$1\" && test ! -e \"$2\""
            };
            let output = Command::new(&cmd.argv[0])
                .args(&cmd.argv[1..=end])
                .env("VISUALIS_SOURCE_TOKEN", "test-host-token")
                .args([
                    "sh",
                    "-c",
                    script,
                    "sh",
                    f.config.to_str().unwrap(),
                    f.spool.to_str().unwrap(),
                ])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                output.stderr.is_empty(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        assert_eq!(
            fs::read_to_string(f.spool.join("test-experiment/pending.json")).unwrap(),
            "sample"
        );
    }
}
