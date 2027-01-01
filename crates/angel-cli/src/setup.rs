use angel_core::{ConsoleDriver, RunState, SandboxDriver};
use angel_drivers::{SystemdBwrapDriver, Terminal};
use angel_node::runtime::*;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    env, fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
    process::Command,
};
mod upgrade;

fn ok(command: &str, args: &[&str]) -> bool {
    Command::new(command)
        .args(args)
        .output()
        .is_ok_and(|o| o.status.success())
}

fn skill_paths() -> Vec<PathBuf> {
    let root = home();
    let mut paths = vec![
        root.join(".local/share/agent-angel/SKILL.md"),
        root.join(".agents/skills/a2/SKILL.md"),
        root.join(".claude/skills/a2/SKILL.md"),
        root.join(".gemini/config/skills/a2/SKILL.md"),
    ];
    for legacy in [
        ".codex/skills/a2",
        ".gemini/skills/a2",
        ".gemini/antigravity-cli/skills/a2",
    ] {
        let dir = root.join(legacy);
        if dir.exists() {
            paths.push(dir.join("SKILL.md"));
        }
    }
    for variable in ["CODEX_HOME", "CLAUDE_CONFIG_DIR"] {
        if let Some(dir) = env::var_os(variable).filter(|dir| !dir.is_empty()) {
            paths.push(PathBuf::from(dir).join("skills/a2/SKILL.md"));
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

pub fn skill_version(text: &str) -> Option<String> {
    let rest = text.strip_prefix("---\n")?;
    let end = rest.find("\n---\n")?;
    rest[..end].lines().find_map(|line| {
        let value = line.strip_prefix("version:")?.trim();
        let unquoted = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .unwrap_or(value)
            .trim();
        (!unquoted.is_empty()).then(|| unquoted.to_owned())
    })
}

pub fn skill_declared_hash(version: &str) -> Option<&str> {
    let start = version.rfind('(')?;
    let hash = version[start + 1..].strip_suffix(')')?;
    (hash.len() == 8 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then_some(hash)
}

pub fn skill_body_hash(text: &str) -> String {
    let body = text
        .strip_prefix("---\n")
        .and_then(|rest| {
            rest.find("\n---\n")
                .map(|pos| &rest[pos + "\n---\n".len()..])
        })
        .unwrap_or(text);
    angel_node::sha256_hex(body.as_bytes())[..8].to_owned()
}

pub fn skill_status() -> Value {
    let bundled = crate::SKILL;
    let version = skill_version(bundled);
    let body_hash = skill_body_hash(bundled);
    let declared_hash = version.as_deref().and_then(skill_declared_hash);
    let hash_ok = declared_hash.is_none_or(|declared| declared.eq_ignore_ascii_case(&body_hash));
    let mut synced = true;
    let mut copies = Vec::new();
    for path in skill_paths() {
        let content = fs::read_to_string(&path).ok();
        let copy_synced = content.as_deref() == Some(bundled);
        if !copy_synced {
            synced = false;
        }
        copies.push(json!({
            "path": path,
            "version": content.as_deref().and_then(skill_version),
            "synced": copy_synced,
        }));
    }
    json!({
        "version": version,
        "body_hash": body_hash,
        "hash_ok": hash_ok,
        "synced": synced,
        "copies": copies,
    })
}

fn install_skills(files: &mut upgrade::Changes) -> Result<Vec<PathBuf>> {
    let paths = skill_paths();
    for path in &paths {
        fs::create_dir_all(path.parent().unwrap())?;
        files.replace(path, Some(crate::SKILL.as_bytes()))?;
    }
    Ok(paths)
}

pub fn install(
    url: Option<String>,
    driver: Option<String>,
    defer: bool,
    wait: bool,
) -> Result<Value> {
    let _lock = upgrade::serialize(wait)?;
    if wait {
        upgrade::unstage_worker()?;
        eprintln!("Waiting for a safe handover from angeld...");
    }
    let bin = home().join(".local/bin");
    let units = home().join(".config/systemd/user");
    let was_active = ok(
        "systemctl",
        &["--user", "is-active", "--quiet", "angeld.service"],
    );
    let file = config_dir().join("node.toml");
    let read_config = || -> Result<Option<String>> {
        Ok(file
            .try_exists()?
            .then(|| fs::read_to_string(&file))
            .transpose()?)
    };
    let original = read_config()?;
    let mut conf: toml::Value = toml::from_str(original.as_deref().unwrap_or(DEFAULT))?;
    let changed = url.is_some() || driver.is_some();
    let switch_hub = url
        .as_deref()
        .is_some_and(|u| conf.get("hub_url").and_then(toml::Value::as_str) != Some(u));
    if let Some(url) = &url {
        conf["hub_url"] = url.clone().into()
    }
    if let Some(driver) = &driver {
        angel_drivers::Terminal::new(driver)?;
        conf["driver"] = driver.clone().into()
    }
    let validated: Config = conf.clone().try_into()?;
    for profile in validated.profiles.values() {
        profile.validate()?;
    }
    let lease = upgrade::acquire(wait, switch_hub)?;
    if matches!(lease, update::Handover::Busy) {
        ensure!(
            defer,
            "angeld has an outstanding run or command; use --defer or --wait"
        );
        ensure!(
            was_active,
            "angeld.service is not active, cannot defer the update"
        );
        return upgrade::defer(url.as_deref(), driver.as_deref());
    }
    ensure!(
        was_active || matches!(lease, update::Handover::Offline),
        "running angeld is not managed by the active user service"
    );
    ensure!(
        read_config()? == original,
        "node.toml changed while waiting for the update, retry installation"
    );
    for dir in [&bin, &units, &config_dir()] {
        fs::create_dir_all(dir)?
    }
    let link = bin.join("angeld");
    if link.is_symlink() {
        ensure!(
            fs::read_link(&link)? == std::path::Path::new("a2"),
            "angeld link conflict"
        )
    } else {
        ensure!(!link.try_exists()?, "angeld link conflict");
    }
    let mut files = upgrade::Changes::default();
    let skills = install_skills(&mut files)?;
    files.replace(
        &units.join("angeld.service"),
        Some(include_bytes!("../angeld.service")),
    )?;
    upgrade::verify(&lease, switch_hub)?;
    if changed || !file.try_exists()? {
        files.replace(&file, Some(toml::to_string_pretty(&conf)?.as_bytes()))?;
    }
    files.replace(&bin.join("a2"), None)?;
    if !link.is_symlink() {
        files.link(&link)?;
    }
    let activate = || -> Result<()> {
        ensure!(
            ok("systemctl", &["--user", "daemon-reload"])
                && ok("systemctl", &["--user", "enable", "angeld.service"]),
            "systemd user activation failed"
        );
        upgrade::verify(&lease, switch_hub)?;
        // Restart also starts an inactive service, which covers fresh installs.
        ensure!(
            ok("systemctl", &["--user", "restart", "angeld.service"]),
            "systemd user restart failed"
        );
        Ok(())
    };
    if let Err(e) = activate() {
        drop(files);
        if !ok("systemctl", &["--user", "daemon-reload"]) {
            eprintln!("Could not reload the previous systemd configuration");
        }
        // 'start' is a no-op if the old daemon never actually stopped.
        if was_active && !ok("systemctl", &["--user", "start", "angeld.service"]) {
            eprintln!("Could not start the previous angeld.service");
        }
        anyhow::bail!("{e}, rolled back installed files");
    }
    files.commit();
    Ok(
        json!({"deferred":false,"installed":bin,"service":"angeld.service","restarted":was_active,"skills":skills,"skill_version":skill_version(crate::SKILL),"skill_command":"a2 --skill"}),
    )
}
pub fn current_driver(c: &Config) -> &str {
    if env::var_os("A2_DRIVER").is_some() {
        &c.driver
    } else if env::var_os("HERDR_PANE_ID").is_some() {
        "herdr"
    } else if env::var_os("TMUX_PANE").is_some() {
        "tmux"
    } else {
        &c.driver
    }
}

pub fn is_unidentified_pane_error(error: &str) -> bool {
    error.contains("cannot identify the agent in this pane")
}

pub async fn console_status(c: &Config) -> Value {
    let driver = current_driver(c);
    let variable = if matches!(driver, "herdr" | "herder") {
        "HERDR_PANE_ID"
    } else {
        "TMUX_PANE"
    };
    let has_codex_thread = matches!(driver, "herdr" | "herder")
        && env::var_os("CODEX_THREAD_ID").is_some_and(|v| !v.is_empty());
    if env::var_os(variable).is_none() && !has_codex_thread {
        return json!({"driver":driver,"ready":false,"message":"Run a2 doctor from an agent pane to check its identity and account"});
    }
    let result = match Terminal::new(driver) {
        Ok(terminal) => terminal.detect_current().await,
        Err(error) => Err(error),
    };
    match result {
        Ok(console) => {
            json!({"driver":console.driver,"pane_id":console.target,"agent":console.agent,
            "account_id":console.account_id,"ready":!console.account_id.trim().is_empty()})
        }
        Err(error) if is_unidentified_pane_error(&error.to_string()) => {
            json!({
                "driver": driver,
                "ready": false,
                "shell_pane": true,
                "message": "shell pane (no agent detected; wakes require an agent pane, use --no-wake from a shell)"
            })
        }
        Err(error) => json!({"driver":driver,"ready":false,"error":error.to_string()}),
    }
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
    let systemd_ok = {
        let mut cmd = Command::new("systemctl");
        cmd.args(["--user", "show-environment"]);
        for (k, v) in angel_drivers::systemd_user_env() {
            cmd.env(k, v);
        }
        cmd.output().is_ok_and(|o| o.status.success())
    };
    let mut v = json!({"hub":reqwest::Client::new().get(format!("{}/healthz",c.hub_url.trim_end_matches('/'))).timeout(std::time::Duration::from_secs(5)).send().await.is_ok_and(|r|r.status().is_success()),
 "systemd":systemd_ok,"linger":status.is_ok_and(|s|s.stdout==b"yes\n"),"herdr":ok("herdr",&["pane","list"]),"tmux":ok("tmux",&["-V"]),"bwrap":ok("bwrap",&["--version"]),"nvml":angel_drivers::nvml_available(),"cgroups":std::path::Path::new("/sys/fs/cgroup/cgroup.controllers").exists(),"angeld":state().join("socket").exists()});
    v["console"] = console_status(c).await;
    v["skills"] = skill_status();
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
