use anyhow::{Result, bail};
use nix::{
    libc,
    sys::resource::{Resource::*, setrlimit},
};
use std::os::unix::process::CommandExt;
pub fn exec(args: &[String]) -> Result<()> {
    if args.len() < 2 {
        bail!("missing sandbox arguments")
    }
    let p: angel_core::SandboxPolicy = serde_json::from_str(&args[0])?;
    p.validate()?;
    setrlimit(RLIMIT_FSIZE, p.rlimit_fsize, p.rlimit_fsize)?;
    setrlimit(RLIMIT_NOFILE, p.rlimit_nofile, p.rlimit_nofile)?;
    if let Some(n) = p.rlimit_as {
        setrlimit(RLIMIT_AS, n, n)?
    }
    match p.seccomp.as_str() {
        "none" => {}
        "strict-cpu" => {
            use seccompiler::*;
            let filter: BpfProgram = SeccompFilter::new(
                [
                    libc::SYS_socket,
                    libc::SYS_ptrace,
                    libc::SYS_mount,
                    libc::SYS_unshare,
                    libc::SYS_bpf,
                    libc::SYS_setns,
                    libc::SYS_perf_event_open,
                    libc::SYS_keyctl,
                    libc::SYS_process_vm_writev,
                    libc::SYS_io_uring_setup,
                ]
                .into_iter()
                .map(|n| (n, vec![]))
                .collect(),
                SeccompAction::Allow,
                SeccompAction::Errno(libc::EPERM as u32),
                std::env::consts::ARCH.try_into()?,
            )?
            .try_into()?;
            apply_filter(&filter)?;
        }
        _ => bail!("unsupported seccomp profile"),
    }
    Err(std::process::Command::new(&args[1])
        .args(&args[2..])
        .exec()
        .into())
}
