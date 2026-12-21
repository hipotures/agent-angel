//! Correlate source rejections with a run without coupling its producer to delivery.
use super::*;

fn experiment_id(run_id: RunId, registration: &str) -> String {
    let run = run_id.to_string();
    let fields: Vec<_> = registration.split_whitespace().collect();
    match fields.as_slice() {
        [id, experiment] if *id == run && valid_id(experiment) => experiment.to_string(),
        _ => run,
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn rejection_pattern(pending: &Path) -> String {
    // mv-source prints the path with Rust's Debug escaping. Escape regex syntax
    // separately so a sibling experiment or a path containing punctuation cannot match.
    let quoted = format!("{pending:?}");
    let prefix = format!("retained {}/", quoted.trim_end_matches('"'));
    let mut pattern = String::from("^");
    for ch in prefix.chars() {
        if "\\.^$|?*+()[]{}".contains(ch) {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    pattern.push_str(r#"[A-Za-z0-9_-]+\.json": "#);
    pattern
}

pub(super) async fn rejection(r: &Record) -> Option<ProbeReport> {
    let spool = mv_spool(&home()).ok()??;
    let registration = r.path().join(".a2/mv-experiment");
    let registered = fs::symlink_metadata(&registration)
        .ok()
        .filter(|m| m.is_file() && m.len() <= 256)
        .and_then(|_| fs::read_to_string(registration).ok())
        .unwrap_or_default();
    let experiment = experiment_id(r.spec.id, &registered);
    let pending = spool.join(&experiment).join("pending");
    if !pending.is_dir() {
        return None;
    }
    let since = format!("@{}.{:03}", r.start / 1000, r.start % 1000);
    let output = tokio::time::timeout(
        Duration::from_secs(3),
        tokio::process::Command::new("journalctl")
            .args([
                "--user",
                "-u",
                "mv-source.service",
                "--since",
                &since,
                "--grep",
                &rejection_pattern(&pending),
                "--case-sensitive=yes",
                "--lines=1",
                "--output=cat",
                "--no-pager",
            ])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let diagnostic: String = String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()?
        .chars()
        .take(1024)
        .collect();
    if diagnostic.is_empty() {
        return None;
    }
    Some(ProbeReport {
        status: Severity::Warn,
        code: "TELEMETRY_REJECTED".into(),
        summary: diagnostic.clone(),
        details_json: json!({"experiment_id": experiment, "diagnostic": diagnostic}),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_is_run_scoped() {
        let run = RunId::random();
        assert_eq!(experiment_id(run, ""), run.to_string());
        assert_eq!(
            experiment_id(run, &format!("{run} custom-id\n")),
            "custom-id"
        );
        assert_eq!(
            experiment_id(run, &format!("{run} ../other")),
            run.to_string()
        );
        assert_eq!(
            experiment_id(run, &format!("{} custom-id", RunId::random())),
            run.to_string()
        );
    }

    #[test]
    fn journal_pattern_matches_exact_path() {
        assert_eq!(
            rejection_pattern(Path::new("/spool.with+punctuation/exp/pending")),
            r#"^retained "/spool\.with\+punctuation/exp/pending/[A-Za-z0-9_-]+\.json": "#
        );
    }
}
