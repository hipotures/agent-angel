use angel_core::SandboxDriver;
use angel_drivers::SystemdBwrapDriver;
use angel_node::runtime::*;
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    process::Command,
};
fn ok(command: &str, args: &[&str]) -> bool {
    Command::new(command)
        .args(args)
        .output()
        .is_ok_and(|o| o.status.success())
}
pub fn install(url: Option<String>, driver: Option<String>) -> Result<Value> {
    let bin = home().join(".local/bin");
    let units = home().join(".config/systemd/user");
    let share = home().join(".local/share/agent-angel");
    for dir in [&bin, &units, &share, &config_dir(), &state()] {
        fs::create_dir_all(dir)?
    }
    let file = config_dir().join("node.toml");
    let mut conf: toml::Value = toml::from_str(&if file.exists() {
        fs::read_to_string(&file)?
    } else {
        DEFAULT.into()
    })?;
    let changed = url.is_some() || driver.is_some();
    if let Some(url) = url {
        conf["hub_url"] = url.into()
    }
    if let Some(driver) = driver {
        angel_drivers::Terminal::new(&driver)?;
        conf["driver"] = driver.into()
    }
    if changed || !file.exists() {
        atomic(&file, toml::to_string_pretty(&conf)?.as_bytes())?
    }
    config()?;
    let tmp = bin.join(format!(".a2-{}", std::process::id()));
    fs::copy(std::env::current_exe()?, &tmp)?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))?;
    fs::rename(tmp, bin.join("a2"))?;
    let link = bin.join("angeld");
    if link.is_symlink() {
        ensure!(
            fs::read_link(&link)? == std::path::Path::new("a2"),
            "angeld link conflict"
        )
    } else {
        symlink("a2", link)?
    }
    atomic(
        &share.join("SKILL.md"),
        include_bytes!("../../../skills/a2/SKILL.md"),
    )?;
    atomic(
        &units.join("angeld.service"),
        include_bytes!("../angeld.service"),
    )?;
    ensure!(
        ok("systemctl", &["--user", "daemon-reload"])
            && ok(
                "systemctl",
                &["--user", "enable", "--now", "angeld.service"]
            ),
        "systemd user activation failed"
    );
    Ok(json!({"installed":bin,"service":"angeld.service"}))
}
pub async fn doctor(c: &Config, verify: bool) -> Result<Value> {
    let status = Command::new("loginctl")
        .args([
            "show-user",
            &nix::unistd::getuid().to_string(),
            "-p",
            "Linger",
            "--value",
        ])
        .output();
    let mut v = json!({"hub":reqwest::Client::new().get(format!("{}/healthz",c.hub_url.trim_end_matches('/'))).timeout(std::time::Duration::from_secs(5)).send().await.is_ok_and(|r|r.status().is_success()),
 "systemd":ok("systemctl",&["--user","show-environment"]),"linger":status.is_ok_and(|s|s.stdout==b"yes\n"),"herdr":ok("herdr",&["pane","list"]),"tmux":ok("tmux",&["-V"]),"bwrap":ok("bwrap",&["--version"]),"nvml":angel_drivers::nvml_available(),"cgroups":std::path::Path::new("/sys/fs/cgroup/cgroup.controllers").exists(),"angeld":state().join("socket").exists()});
    if verify {
        for (name, p) in &c.profiles {
            if p.gpu && !std::path::Path::new("/dev/nvidiactl").exists() {
                v["sandbox"][name] = json!("GPU unavailable");
                continue;
            }
            let report = SystemdBwrapDriver.verify_self_test(p).await?;
            v["sandbox"][name] = json!(
                report
                    .iter()
                    .map(|t| json!({"test":t.name,"passed":t.passed,"detail":t.detail}))
                    .collect::<Vec<_>>()
            );
        }
    }
    Ok(v)
}
