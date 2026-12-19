use serde_json::Value;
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
pub fn human(value: &Value) {
    match value {
        Value::Array(rows) if rows.is_empty() => println!("No entries"),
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
}
