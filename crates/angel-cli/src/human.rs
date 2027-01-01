use serde_json::Value;
use std::io::IsTerminal;
use time::{OffsetDateTime, macros::format_description};

const RUN: &[(&str, &str)] = &[
    ("SESSION", "session_name"),
    ("RUN", "run_name"),
    ("TAGS", "tags"),
    ("ID", "run_id"),
    ("NODE", "hostname"),
    ("STATE", "state"),
    ("QUEUE", "queue"),
    ("STOP REASON", "stop_reason"),
    ("WAKE", "wake_state"),
    ("STARTED UTC", "started_at"),
    ("DURATION", "duration"),
    ("EXIT", "exit_code"),
    ("MEMO", "memo_title"),
];
const WAKE: &[(&str, &str)] = &[
    ("WAKE ID", "id"),
    ("RUN", "run_name"),
    ("RUN ID", "run_id"),
    ("SESSION", "session_name"),
    ("ACCOUNT", "account_id"),
    ("PROFILE", "account_name"),
    ("STATE", "state"),
    ("EVENT", "event_type"),
    ("ATTEMPTS", "attempts"),
    ("NEXT ATTEMPT UTC", "next_attempt_at"),
    ("LAST ERROR", "last_error"),
];
const NODE: &[(&str, &str)] = &[
    ("NODE", "hostname"),
    ("ID", "id"),
    ("STATUS", "status"),
    ("LAST SEEN UTC", "last_seen_at"),
    ("CAPABILITIES", "capabilities"),
];
const SESSION: &[(&str, &str)] = &[
    ("SESSION", "name"),
    ("TAGS", "tags"),
    ("ID", "id"),
    ("NODE", "hostname"),
    ("STATUS", "activity"),
    ("QUEUE", "queue"),
    ("RUNS", "run_count"),
    ("CREATED UTC", "created_at"),
    ("CLOSED UTC", "closed_at"),
    ("LAST MEMO", "memo_title"),
];

fn stamp(t: i64) -> String {
    OffsetDateTime::from_unix_timestamp(t)
        .ok()
        .and_then(|d| {
            d.format(format_description!(
                "[year]-[month]-[day] [hour]:[minute]:[second]"
            ))
            .ok()
        })
        .unwrap_or_else(|| "-".into())
}
fn clean(s: &str) -> String {
    if uuid::Uuid::try_parse(s).is_ok() {
        return s[..8].to_owned();
    }
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}
fn cell(row: &Value, key: &str) -> String {
    let value = if key == "activity" && row[key].is_null() {
        &row["status"]
    } else {
        &row[key]
    };
    if key == "duration" {
        let Some(start) = row["started_at"].as_i64() else {
            return "-".into();
        };
        let end = row["finished_at"]
            .as_i64()
            .unwrap_or_else(|| OffsetDateTime::now_utc().unix_timestamp());
        let t = (end - start).max(0);
        return format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60);
    }
    if (key.ends_with("_at") || key == "at")
        && let Some(t) = value.as_i64()
    {
        return if t > 0 { stamp(t) } else { "-".into() };
    }
    let text = match value {
        Value::Null => "-".into(),
        Value::String(s) => clean(s),
        Value::Array(values) => values
            .iter()
            .map(|v| clean(v.as_str().unwrap_or("-")))
            .collect::<Vec<_>>()
            .join(", "),
        _ => value.to_string(),
    };
    if key == "run_name" && row["is_test"] == true {
        format!("{text} [TEST]")
    } else if key == "memo_title" && text.chars().count() > 60 {
        format!("{}…", text.chars().take(59).collect::<String>())
    } else {
        text
    }
}
fn table(rows: &[Value], cols: &[(&str, &str)]) {
    let mut lines = vec![cols.iter().map(|c| c.0.to_owned()).collect::<Vec<_>>()];
    lines.extend(
        rows.iter()
            .map(|row| cols.iter().map(|c| cell(row, c.1)).collect()),
    );
    let widths: Vec<_> = (0..cols.len())
        .map(|i| {
            lines
                .iter()
                .map(|l| l[i].chars().count())
                .max()
                .unwrap_or_default()
        })
        .collect();
    for line in lines {
        println!(
            "{}",
            line.iter()
                .zip(&widths)
                .map(|(s, w)| format!("{s:w$}"))
                .collect::<Vec<_>>()
                .join("  ")
                .trim_end()
        );
    }
}
struct Palette {
    reset: &'static str,
    bold: &'static str,
    dim: &'static str,
    green: &'static str,
    red: &'static str,
    yellow: &'static str,
    cyan: &'static str,
}

impl Palette {
    fn detect() -> Self {
        let color =
            std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty());
        Self::new(color)
    }

    fn new(color: bool) -> Self {
        if color {
            Self {
                reset: "\x1b[0m",
                bold: "\x1b[1m",
                dim: "\x1b[2m",
                green: "\x1b[1;32m",
                red: "\x1b[1;31m",
                yellow: "\x1b[1;33m",
                cyan: "\x1b[1;36m",
            }
        } else {
            Self {
                reset: "",
                bold: "",
                dim: "",
                green: "",
                red: "",
                yellow: "",
                cyan: "",
            }
        }
    }

    fn section(&self, out: &mut Vec<String>, title: &str, first: bool) {
        if !first {
            out.push(String::new());
        }
        out.push(format!("{}{}{}", self.bold, title, self.reset));
    }

    fn row(&self, out: &mut Vec<String>, level: &str, label: &str, detail: &str) {
        let color = match level {
            "OK" => self.green,
            "FAIL" => self.red,
            "WARN" => self.yellow,
            "INFO" => self.cyan,
            _ => self.dim,
        };
        if detail.is_empty() {
            out.push(format!("  {color}{level:<4}{}  {label}", self.reset));
        } else {
            out.push(format!(
                "  {color}{level:<4}{}  {label:<10} {}{detail}{}",
                self.reset, self.dim, self.reset
            ));
        }
    }
}

fn short_path(path: &str) -> String {
    if let Some(home) = std::env::var_os("HOME").and_then(|h| h.into_string().ok())
        && !home.is_empty()
        && let Some(rest) = path.strip_prefix(&home)
    {
        return format!("~{rest}");
    }
    path.to_owned()
}

fn short_skill_location(path: &str) -> String {
    let short = short_path(path);
    for suffix in ["/skills/a2/SKILL.md", "/SKILL.md"] {
        if let Some(prefix) = short.strip_suffix(suffix) {
            return prefix.to_owned();
        }
    }
    short
}

fn format_install(value: &Value, p: &Palette) -> String {
    let mut out = Vec::new();
    let bin = short_path(value["installed"].as_str().unwrap_or("~/.local/bin"));
    let service = value["service"].as_str().unwrap_or("angeld.service");
    let state = if value["restarted"] == true {
        "restarted"
    } else {
        "started"
    };
    out.push("Agent Angel installed.".to_owned());
    p.section(&mut out, "Install", false);
    p.row(&mut out, "OK", "Binaries", &format!("{bin}/a2, {bin}/angeld"));
    p.row(&mut out, "OK", "Service", &format!("{service} ({state})"));
    if let Some(skills) = value["skills"].as_array() {
        let mut labels: Vec<String> = skills
            .iter()
            .filter_map(Value::as_str)
            .map(short_skill_location)
            .collect();
        labels.sort();
        labels.dedup();
        let labels_str = labels.join(", ");
        let detail = match value["skill_version"].as_str() {
            Some(version) => format!("{version} ({labels_str})"),
            None => labels_str,
        };
        p.section(&mut out, "Skills", false);
        p.row(&mut out, "OK", "Synced", &detail);
    }
    out.join("\n")
}

fn format_doctor(value: &Value, p: &Palette) -> String {
    let mut out = Vec::new();
    p.section(&mut out, "Service", true);
    if value["angeld"] == true {
        p.row(&mut out, "OK", "angeld", "running");
    } else {
        p.row(&mut out, "FAIL", "angeld", "socket missing");
    }
    if value["systemd"] == true {
        let detail = if value["linger"] == true {
            "user, linger enabled"
        } else {
            "user, linger disabled"
        };
        p.row(&mut out, "OK", "systemd", detail);
    } else {
        p.row(&mut out, "FAIL", "systemd", "user manager unavailable");
    }
    if value["hub"] == true {
        p.row(&mut out, "OK", "Hub", "reachable");
    } else {
        p.row(&mut out, "FAIL", "Hub", "unreachable");
    }

    p.section(&mut out, "Sandbox", false);
    if value["bwrap"] == true {
        p.row(&mut out, "OK", "bwrap", "available");
    } else {
        p.row(&mut out, "FAIL", "bwrap", "missing");
    }
    if value["cgroups"] == true {
        p.row(&mut out, "OK", "cgroups", "available");
    } else {
        p.row(&mut out, "FAIL", "cgroups", "unavailable");
    }
    if value["nvml"] == true {
        p.row(&mut out, "OK", "GPU", "NVML available");
    } else {
        p.row(&mut out, "INFO", "GPU", "NVML unavailable");
    }

    p.section(&mut out, "Console", false);
    let mut drivers = Vec::new();
    if value["herdr"] == true {
        drivers.push("herdr");
    }
    if value["tmux"] == true {
        drivers.push("tmux");
    }
    if drivers.is_empty() {
        p.row(&mut out, "INFO", "Drivers", "none found");
    } else {
        p.row(&mut out, "OK", "Drivers", &drivers.join(", "));
    }
    if let Some(console) = value["console"].as_object() {
        let driver = console
            .get("driver")
            .and_then(Value::as_str)
            .unwrap_or("-");
        if console.get("ready") == Some(&Value::Bool(true)) {
            let mut parts = Vec::new();
            if let Some(agent) = console.get("agent").and_then(Value::as_str) {
                parts.push(agent);
            }
            if let Some(pane) = console.get("pane_id").and_then(Value::as_str) {
                parts.push(pane);
            }
            if let Some(account) = console
                .get("account_id")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                parts.push(account);
            }
            let detail = if parts.is_empty() {
                driver.to_owned()
            } else {
                format!("{driver} ({})", parts.join(", "))
            };
            p.row(&mut out, "OK", "Pane", &detail);
        } else if let Some(message) = console.get("message").and_then(Value::as_str) {
            p.row(&mut out, "INFO", "Pane", &format!("{driver}: {message}"));
        } else if let Some(error) = console.get("error").and_then(Value::as_str) {
            p.row(&mut out, "WARN", "Pane", &format!("{driver}: {error}"));
        } else {
            p.row(&mut out, "WARN", "Pane", &format!("{driver}: account missing"));
        }
    }

    if let Some(skills) = value["skills"].as_object() {
        p.section(&mut out, "Skills", false);
        let version = skills
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("unversioned");
        let body_hash = skills
            .get("body_hash")
            .and_then(Value::as_str)
            .unwrap_or("-");
        if skills.get("hash_ok") == Some(&Value::Bool(false)) {
            p.row(
                &mut out,
                "WARN",
                "Hash",
                &format!("declared {version}, actual body {body_hash}"),
            );
        }
        let copies = skills
            .get("copies")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if skills.get("synced") == Some(&Value::Bool(true)) {
            let mut labels: Vec<String> = vec!["bundled".to_owned()];
            labels.extend(
                copies
                    .iter()
                    .filter_map(|c| c["path"].as_str())
                    .map(short_skill_location),
            );
            labels.dedup();
            p.row(
                &mut out,
                "OK",
                "Synced",
                &format!("{version} ({})", labels.join(", ")),
            );
        } else {
            let mut stale = Vec::new();
            for copy in copies {
                if copy["synced"] != true {
                    let loc = copy["path"]
                        .as_str()
                        .map(short_skill_location)
                        .unwrap_or_else(|| "?".to_owned());
                    let ver = copy["version"].as_str().unwrap_or("missing");
                    stale.push(format!("{loc} ({ver})"));
                }
            }
            p.row(
                &mut out,
                "FAIL",
                "Synced",
                &format!("bundled {version}; out of sync: {}", stale.join(", ")),
            );
        }
    }

    if let Some(profiles) = value["sandbox"].as_object() {
        for (name, result) in profiles {
            p.section(&mut out, &format!("Sandbox ({name})"), false);
            if let Some(tests) = result.as_array() {
                for test in tests {
                    let level = if test["passed"] == true { "OK" } else { "FAIL" };
                    let label = test["test"].as_str().unwrap_or("-");
                    let detail = test["detail"].as_str().unwrap_or("");
                    p.row(&mut out, level, label, detail);
                }
            } else if let Some(message) = result.as_str() {
                p.row(&mut out, "INFO", "Status", message);
            }
        }
    }
    out.join("\n")
}

fn format_quotas(rows: &[Value], p: &Palette) -> String {
    if rows.is_empty() {
        return "No quota profiles found.".to_owned();
    }
    let mut out = Vec::new();
    p.section(&mut out, "Quotas", true);
    let fmt_pct = |v: &Value| {
        v.as_f64()
            .filter(|n| n.is_finite())
            .map_or_else(|| "-".to_owned(), |n| format!("{n:.1}%"))
    };
    let name_w = rows
        .iter()
        .map(|r| {
            r["display_name"]
                .as_str()
                .or_else(|| r["id"].as_str())
                .unwrap_or("-")
                .chars()
                .count()
        })
        .max()
        .unwrap_or(1)
        .max(4);
    let prov_w = rows
        .iter()
        .map(|r| r["provider"].as_str().unwrap_or("-").chars().count())
        .max()
        .unwrap_or(1)
        .max(5);
    let email_w = rows
        .iter()
        .map(|r| r["email"].as_str().unwrap_or("-").chars().count())
        .max()
        .unwrap_or(1)
        .max(5);
    for r in rows {
        let status = r["status"].as_str().unwrap_or("unknown");
        let (level, color) = match status {
            "ok" => ("OK", p.green),
            "low" => ("LOW", p.yellow),
            "exhausted" => ("ZERO", p.red),
            "stale" => ("STALE", p.yellow),
            "disabled" => ("OFF", p.dim),
            "missing" => ("MISS", p.yellow),
            _ => ("ERR", p.red),
        };
        let provider = r["provider"].as_str().unwrap_or("-");
        let name = r["display_name"]
            .as_str()
            .or_else(|| r["id"].as_str())
            .unwrap_or("-");
        let email = r["email"].as_str().unwrap_or("-");
        let has_pct = r["remaining_5h_pct"].is_number() || r["remaining_weekly_pct"].is_number();
        let detail = if status == "disabled" {
            "disabled".to_owned()
        } else if has_pct {
            let mut s = format!(
                "5h: {:>6}  week: {:>6}",
                fmt_pct(&r["remaining_5h_pct"]),
                fmt_pct(&r["remaining_weekly_pct"])
            );
            if let Some(secs) = r["retry_after_secs"].as_u64() {
                s.push_str(&format!("  (retry {secs}s)"));
            }
            if let Some(err) = r["error"].as_str().filter(|s| !s.is_empty()) {
                s.push_str(&format!("  ({err})"));
            }
            s
        } else if let Some(err) = r["error"].as_str().filter(|s| !s.is_empty()) {
            err.to_owned()
        } else {
            format!(
                "5h: {:>6}  week: {:>6}",
                fmt_pct(&r["remaining_5h_pct"]),
                fmt_pct(&r["remaining_weekly_pct"])
            )
        };
        out.push(format!(
            "  {color}{level:<5}{}  {provider:<prov_w$}  {name:<name_w$}  {}{email:<email_w$}{}  {detail}",
            p.reset, p.dim, p.reset
        ));
    }
    out.join("\n")
}

#[derive(Clone, Copy)]
pub struct StatusOptions {
    pub limit: usize,
    pub no_tests: bool,
    pub wide: bool,
}

fn terminal_width() -> usize {
    if let Ok(cols) = std::env::var("COLUMNS")
        && let Ok(n) = cols.trim().parse::<usize>()
        && n >= 40
    {
        return n;
    }
    if std::io::stdout().is_terminal()
        && let Ok(out) = std::process::Command::new("stty")
            .arg("size")
            .stdin(std::process::Stdio::inherit())
            .output()
        && out.status.success()
        && let Ok(text) = std::str::from_utf8(&out.stdout)
        && let Some(cols) = text.split_whitespace().nth(1)
        && let Ok(n) = cols.parse::<usize>()
        && n >= 40
    {
        return n;
    }
    120
}

fn truncate_chars(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= max {
        text.to_owned()
    } else if max == 1 {
        "…".to_owned()
    } else {
        format!("{}…", text.chars().take(max - 1).collect::<String>())
    }
}

fn compact_stamp(t: i64) -> String {
    OffsetDateTime::from_unix_timestamp(t)
        .ok()
        .and_then(|d| d.format(format_description!("[month]-[day] [hour]:[minute]")).ok())
        .unwrap_or_else(|| "-".into())
}

fn is_active_run(row: &Value) -> bool {
    let state = row["state"].as_str().unwrap_or("");
    matches!(state, "RUNNING" | "QUEUED" | "PAUSED" | "SUBMITTED" | "HUNG")
        || row["wake_state"]
            .as_str()
            .is_some_and(|w| !w.is_empty() && w != "ACKED")
}

fn state_color<'a>(state: &str, p: &'a Palette) -> &'a str {
    match state {
        "DONE" | "ACKED" | "APPROVED" | "ACTIVE" => p.green,
        "RUNNING" | "WAKING" | "READY_TO_WAKE" => p.cyan,
        "QUEUED" | "PAUSED" | "WAITING_QUOTA" | "HELD" => p.yellow,
        "FAILED" | "HUNG" | "REVOKED" => p.red,
        _ => p.dim,
    }
}

fn format_runs_compact(rows: &[Value], opts: StatusOptions, width: usize, p: &Palette) -> String {
    if rows.is_empty() {
        return "No entries".to_owned();
    }
    if opts.wide {
        table(rows, RUN);
        return String::new();
    }
    let total = rows.len();
    let filtered: Vec<&Value> = rows
        .iter()
        .filter(|r| !opts.no_tests || r["is_test"] != true)
        .collect();
    let hidden_tests = total - filtered.len();

    let mut shown: Vec<&Value> = Vec::new();
    if opts.limit == 0 || filtered.len() <= opts.limit {
        shown.extend(filtered.iter().copied());
    } else {
        // Always include active runs so live jobs/unacked wakes are never hidden.
        let mut active = Vec::new();
        let mut recent = Vec::new();
        for row in &filtered {
            if is_active_run(row) {
                active.push(*row);
            } else {
                recent.push(*row);
            }
        }
        let room = opts.limit.saturating_sub(active.len());
        shown.extend(active);
        shown.extend(recent.into_iter().take(room));
    }
    if shown.is_empty() {
        return format!(
            "No runs to show ({total} hidden; use --limit 0 or omit --no-tests)."
        );
    }

    let raw_rows: Vec<(String, String, String, String, String, String, String, String, String)> =
        shown
            .iter()
            .map(|r| {
                let state = r["state"].as_str().unwrap_or("-").to_owned();
                let id = clean(r["run_id"].as_str().unwrap_or("-"));
                let node = clean(r["hostname"].as_str().unwrap_or("-"));
                let run = clean(r["run_name"].as_str().unwrap_or("-"));
                let time = r["started_at"]
                    .as_i64()
                    .filter(|&t| t > 0)
                    .map(compact_stamp)
                    .unwrap_or_else(|| "-".into());
                let dur = cell(r, "duration");
                let exit = cell(r, "exit_code");
                let wake = r["wake_state"].as_str().unwrap_or("-").to_owned();
                let tags = cell(r, "tags");
                let tags = if tags == "-" { String::new() } else { tags };
                (state, id, node, run, time, dur, exit, wake, tags)
            })
            .collect();

    let state_w = raw_rows.iter().map(|r| r.0.len()).max().unwrap_or(5).max(5);
    let id_w = raw_rows.iter().map(|r| r.1.chars().count()).max().unwrap_or(2).max(2);
    let node_w = raw_rows.iter().map(|r| r.2.chars().count()).max().unwrap_or(4).max(4);
    let time_w = raw_rows.iter().map(|r| r.4.len()).max().unwrap_or(4).max(4);
    let dur_w = raw_rows.iter().map(|r| r.5.len()).max().unwrap_or(3).max(3);
    let exit_w = raw_rows.iter().map(|r| r.6.len()).max().unwrap_or(4).max(4);
    let wake_w = raw_rows.iter().map(|r| r.7.len()).max().unwrap_or(4).max(4);
    let has_tags = raw_rows.iter().any(|r| !r.8.is_empty());

    let fixed_w = state_w + id_w + node_w + time_w + dur_w + exit_w + wake_w + 14;
    let remaining = width.saturating_sub(fixed_w);
    let max_run = raw_rows.iter().map(|r| r.3.chars().count()).max().unwrap_or(3).max(3);
    let run_w = if remaining >= 16 {
        max_run.clamp(12, remaining.min(40))
    } else {
        max_run.min(18)
    };
    let show_tags = has_tags && remaining > run_w + 8;

    let mut out = Vec::new();
    out.push(format!(
        "{}{:<state_w$}  {:<id_w$}  {:<node_w$}  {:<run_w$}  {:<time_w$}  {:<dur_w$}  {:>exit_w$}  {:<wake_w$}{}{}",
        p.bold, "STATE", "ID", "NODE", "RUN", "TIME", "DUR", "EXIT", "WAKE",
        if show_tags { "  TAGS" } else { "" },
        p.reset
    ));
    for r in &raw_rows {
        let color = state_color(&r.0, p);
        let run = truncate_chars(&r.3, run_w);
        let tags_part = if show_tags && !r.8.is_empty() {
            let max_tags = width.saturating_sub(fixed_w + run_w + 2);
            let t = truncate_chars(&format!("[{}]", r.8), max_tags.max(6));
            format!("  {}{t}{}", p.dim, p.reset)
        } else {
            String::new()
        };
        out.push(format!(
            "{color}{:<state_w$}{}  {}{:<id_w$}{}  {:<node_w$}  {:<run_w$}  {}{:<time_w$}{}  {:<dur_w$}  {:>exit_w$}  {:<wake_w$}{tags_part}",
            r.0, p.reset,
            p.dim, r.1, p.reset,
            r.2,
            run,
            p.dim, r.4, p.reset,
            r.5,
            r.6,
            r.7,
        ));
    }
    if shown.len() < total {
        let mut notes = Vec::new();
        if hidden_tests > 0 {
            notes.push(format!("{hidden_tests} test hidden"));
        }
        let extra = if notes.is_empty() {
            String::new()
        } else {
            format!(" ({})", notes.join(", "))
        };
        out.push(String::new());
        out.push(format!(
            "{}Showing {} of {} runs{extra}. Use --limit 0 for all, --no-tests to hide tests, or --wide for full table.{}",
            p.dim,
            shown.len(),
            total,
            p.reset
        ));
    }
    out.join("\n")
}

pub fn runs_compact(rows: &[Value], opts: StatusOptions) {
    let text = format_runs_compact(rows, opts, terminal_width(), &Palette::detect());
    if !text.is_empty() {
        println!("{text}");
    }
}

pub fn human(value: &Value) {
    match value {
        Value::Object(_) if value["deferred"] == true => {
            println!("Update scheduled. Current workloads will keep running.");
            println!("Follow progress with journalctl --user -fu angeld-update.service");
        }
        Value::Array(rows) if rows.is_empty() => println!("No entries"),
        Value::Array(rows)
            if rows[0].get("remaining_5h_pct").is_some()
                && rows[0].get("required_pct").is_some() =>
        {
            println!("{}", format_quotas(rows, &Palette::detect()));
        }
        Value::Object(_)
            if value.get("installed").is_some()
                && value.get("service").is_some()
                && value.get("skill_command").is_some() =>
        {
            println!("{}", format_install(value, &Palette::detect()));
        }
        Value::Object(_)
            if value.get("angeld").is_some()
                && value.get("systemd").is_some()
                && value.get("hub").is_some()
                && value.get("console").is_some() =>
        {
            println!("{}", format_doctor(value, &Palette::detect()));
        }
        Value::Array(rows) if rows[0].is_object() => {
            let first = &rows[0];
            if first.get("event_type").is_some() && first.get("attempts").is_some() {
                table(rows, WAKE)
            } else if first.get("session_id").is_some() {
                table(rows, RUN)
            } else if first.get("capabilities").is_some() {
                table(rows, NODE)
            } else if first.get("run_count").is_some() {
                table(rows, SESSION)
            } else {
                let keys: Vec<_> = first
                    .as_object()
                    .unwrap()
                    .keys()
                    .map(|k| (k.to_uppercase(), k.as_str()))
                    .collect();
                table(
                    rows,
                    &keys
                        .iter()
                        .map(|(title, k)| (title.as_str(), *k))
                        .collect::<Vec<_>>(),
                );
            }
        }
        Value::Object(_) if value.get("runs").is_some() => {
            table(std::slice::from_ref(value), SESSION);
            human(&value["runs"]);
            if let Some(events) = value["events"].as_array() {
                for event in events {
                    println!(
                        "{} {} {} {} {}",
                        cell(event, "at"),
                        cell(event, "run_id"),
                        cell(event, "kind"),
                        cell(
                            event,
                            if event["kind"] == "ALERT" {
                                "code"
                            } else {
                                "cause"
                            }
                        ),
                        cell(
                            event,
                            if event["kind"] == "ALERT" {
                                "summary"
                            } else {
                                "state"
                            }
                        )
                    );
                }
            }
        }
        Value::Object(_)
            if value.get("run_id").is_some()
                && value.get("state").is_some()
                && value.get("wake_id").is_none() =>
        {
            table(std::slice::from_ref(value), RUN)
        }
        Value::Object(map) => {
            for (k, v) in map {
                if k == "sandbox"
                    && let Some(profiles) = v.as_object()
                {
                    for (name, tests) in profiles {
                        println!("{name}");
                        human(tests);
                    }
                } else {
                    println!("{k:18} {}", cell(value, k))
                }
            }
        }
        _ => println!("{}", clean(value.as_str().unwrap_or("-"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn display_preserves_raw_data() {
        let run = serde_json::json!({"run_id":"8bb32d94-7242-4caa-a972-f153564d4d81","started_at":1704067200,"finished_at":1704070923});
        assert_eq!(cell(&run, "run_id"), "8bb32d94");
        assert_eq!(cell(&run, "started_at"), "2024-01-01 00:00:00");
        assert_eq!(cell(&run, "duration"), "01:02:03");
        assert_eq!(run["started_at"], 1704067200);
    }

    #[test]
    fn formats_install_and_doctor_like_sections() {
        let home = std::env::var("HOME").unwrap_or_default();
        let install = serde_json::json!({
            "installed": format!("{home}/.local/bin"),
            "service": "angeld.service",
            "restarted": true,
            "skill_command": "a2 --skill",
            "skills": [
                format!("{home}/.agents/skills/a2/SKILL.md"),
                format!("{home}/.claude/skills/a2/SKILL.md"),
                format!("{home}/.local/share/agent-angel/SKILL.md"),
            ]
        });
        let text = format_install(&install, &Palette::new(false));
        assert!(text.contains("Agent Angel installed."));
        assert!(text.contains("Install\n  OK    Binaries   ~/.local/bin/a2, ~/.local/bin/angeld"));
        assert!(text.contains("angeld.service (restarted)"));
        assert!(text.contains("Skills\n  OK    Synced     ~/.agents, ~/.claude, ~/.local/share/agent-angel"));

        let doctor = serde_json::json!({
            "angeld": true,
            "systemd": true,
            "linger": true,
            "hub": true,
            "bwrap": true,
            "cgroups": true,
            "nvml": false,
            "herdr": true,
            "tmux": true,
            "console": {
                "driver": "herdr",
                "agent": "ANTIGRAVITY",
                "pane_id": "w1:p1",
                "account_id": "user@example.com",
                "ready": true
            }
        });
        let text = format_doctor(&doctor, &Palette::new(false));
        assert!(text.contains("Service\n  OK    angeld     running"));
        assert!(text.contains("Sandbox\n  OK    bwrap      available"));
        assert!(text.contains("INFO  GPU        NVML unavailable"));
        assert!(text.contains("Console\n  OK    Drivers    herdr, tmux"));
        assert!(text.contains("OK    Pane       herdr (ANTIGRAVITY, w1:p1, user@example.com)"));
    }

    #[test]
    fn bundled_skill_version_hash_matches_body() {
        let skill = include_str!("../../../skills/a2/SKILL.md");
        let version = crate::setup::skill_version(skill).expect("missing version in SKILL.md");
        let declared =
            crate::setup::skill_declared_hash(&version).expect("version must end with (<sha8>)");
        let actual = crate::setup::skill_body_hash(skill);
        assert_eq!(
            declared, actual,
            "skills/a2/SKILL.md body hash changed; update version to include ({actual})"
        );
    }

    #[test]
    fn formats_quotas_table() {
        let rows = vec![
            serde_json::json!({
                "id": "p1",
                "provider": "antigravity",
                "display_name": "Main",
                "email": "user@example.com",
                "enabled": true,
                "status": "ok",
                "allowed": true,
                "remaining_5h_pct": 82.5,
                "remaining_weekly_pct": 64.0,
                "required_pct": 5.0,
                "retry_after_secs": null,
                "error": null,
            }),
            serde_json::json!({
                "id": "p2",
                "provider": "codex",
                "display_name": "Work",
                "email": "work@example.com",
                "enabled": true,
                "status": "low",
                "allowed": false,
                "remaining_5h_pct": 1.2,
                "remaining_weekly_pct": 40.0,
                "required_pct": 5.0,
                "retry_after_secs": 60,
                "error": null,
            }),
            serde_json::json!({
                "id": "p3",
                "provider": "codex",
                "display_name": "WeeklyOnly",
                "email": "weekly@example.com",
                "enabled": true,
                "status": "missing",
                "allowed": false,
                "remaining_5h_pct": null,
                "remaining_weekly_pct": 99.0,
                "required_pct": 5.0,
                "retry_after_secs": null,
                "error": "missing 5h remaining percentage",
            }),
        ];
        let text = format_quotas(&rows, &Palette::new(false));
        assert!(text.contains("Quotas\n"));
        assert!(text.contains("OK     antigravity  Main"));
        assert!(text.contains("5h:  82.5%  week:  64.0%"));
        assert!(text.contains("LOW    codex        Work"));
        assert!(text.contains("(retry 60s)"));
        assert!(text.contains("5h:      -  week:  99.0%  (missing 5h remaining percentage)"));
    }

    #[test]
    fn formats_compact_runs_without_wrapping() {
        let mut rows = vec![serde_json::json!({
            "run_id": "1b00cb04-0000-0000-0000-000000000000",
            "session_id": "s1",
            "session_name": "watch-1b00cb04",
            "run_name": "zenodo-draft-25730204-full",
            "hostname": "gpu",
            "state": "RUNNING",
            "started_at": 1798492620,
            "finished_at": null,
            "exit_code": null,
            "wake_state": null,
            "tags": ["watch"],
            "is_test": false,
        })];
        for i in 0..25 {
            rows.push(serde_json::json!({
                "run_id": format!("{i:08x}-0000-0000-0000-000000000000"),
                "session_id": "s2",
                "session_name": "test-session-very-long-name-1234567890",
                "run_name": format!("step-{i}"),
                "hostname": "gpu",
                "state": "DONE",
                "started_at": 1798400000 - i * 60,
                "finished_at": 1798400060 - i * 60,
                "exit_code": 0,
                "wake_state": "ACKED",
                "tags": ["test"],
                "is_test": true,
            }));
        }
        let text = format_runs_compact(
            &rows,
            StatusOptions {
                limit: 5,
                no_tests: false,
                wide: false,
            },
            110,
            &Palette::new(false),
        );
        assert!(text.contains("RUNNING"));
        assert!(text.contains("zenodo-draft-25730204-full"));
        assert!(text.contains("Showing 5 of 26 runs"));
        for line in text.lines() {
            if !line.starts_with("Showing ") {
                assert!(
                    line.chars().count() <= 110,
                    "line wrapped ({}): {line}",
                    line.chars().count()
                );
            }
        }
    }
}
