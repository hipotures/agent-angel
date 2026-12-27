//! Monitor telemetry availability and correlate source rejections with a run.
use super::*;

const DEFAULT_HEALTH_URL: &str = "http://127.0.0.1:8790/health";

pub(super) fn health_url(configured: &str, home: &Path) -> Result<String> {
    if configured != DEFAULT_HEALTH_URL {
        return Ok(configured.to_owned());
    }
    let path = [
        home.join(".config/visualis/source.env"),
        home.join(".config/machina-visualis/source.env"),
    ]
    .into_iter()
    .find(|path| path.exists());
    let Some(path) = path else {
        return Ok(configured.to_owned());
    };
    let config = match fs::read_to_string(path) {
        Ok(config) => config,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(configured.to_owned()),
        Err(e) => return Err(e).context("read Visualis source configuration"),
    };
    let key = if config
        .lines()
        .any(|line| line.starts_with("VISUALIS_SOURCE_BIND="))
    {
        "VISUALIS_SOURCE_BIND"
    } else {
        "MV_SOURCE_BIND"
    };
    let prefix = format!("{key}=");
    let mut bindings = config
        .lines()
        .filter_map(|line| line.strip_prefix(&prefix));
    let mut addr: std::net::SocketAddr = bindings
        .next()
        .and_then(|value| value.parse().ok())
        .with_context(|| format!("invalid {key}"))?;
    ensure!(
        bindings.next().is_none() && addr.port() != 0,
        "invalid {key}"
    );
    if addr.ip().is_unspecified() {
        addr.set_ip(if addr.is_ipv4() {
            std::net::Ipv4Addr::LOCALHOST.into()
        } else {
            std::net::Ipv6Addr::LOCALHOST.into()
        });
    }
    Ok(format!("http://{addr}/health"))
}

fn registered_id(run_id: RunId, registration: &str) -> Option<String> {
    let run = run_id.to_string();
    let fields: Vec<_> = registration.split_whitespace().collect();
    match fields.as_slice() {
        [id, experiment] if *id == run && valid_id(experiment) => Some(experiment.to_string()),
        _ => None,
    }
}

fn registered_experiment_in(dir: &Path, run_id: RunId) -> Option<String> {
    for rel in [".a2/visualis-experiment", ".a2/mv-experiment"] {
        let registration = dir.join(rel);
        let registered = fs::symlink_metadata(&registration)
            .ok()
            .filter(|m| m.is_file() && m.len() <= 256)
            .and_then(|_| fs::read_to_string(registration).ok());
        if let Some(id) = registered.and_then(|text| registered_id(run_id, &text)) {
            return Some(id);
        }
    }
    None
}

fn registered_experiment(r: &Record) -> Option<String> {
    registered_experiment_in(r.path(), r.spec.id)
}

pub(super) fn uses_visualis(r: &Record) -> bool {
    registered_experiment(r).is_some()
        || visualis_spool(&home())
            .ok()
            .flatten()
            .is_some_and(|spool| spool.join(r.spec.id.to_string()).is_dir())
}

#[derive(Serialize, Deserialize)]
struct Outage {
    since_ms: i64,
    event_id: EventId,
    reported: bool,
}

pub(super) struct Availability {
    marker: PathBuf,
    legacy_marker: Option<PathBuf>,
    outage: Option<Outage>,
}

impl Availability {
    pub(super) fn load(marker: PathBuf) -> Self {
        Self::load_inner(marker, None)
    }

    pub(super) fn load_with_legacy(marker: PathBuf, legacy_marker: PathBuf) -> Self {
        Self::load_inner(marker, Some(legacy_marker))
    }

    fn load_inner(marker: PathBuf, legacy_marker: Option<PathBuf>) -> Self {
        let outage = fs::read(&marker)
            .ok()
            .or_else(|| legacy_marker.as_ref().and_then(|p| fs::read(p).ok()))
            .and_then(|bytes| from_slice(&bytes).ok());
        Self {
            marker,
            legacy_marker,
            outage,
        }
    }

    pub(super) fn has_outage(&self) -> bool {
        self.outage.is_some()
    }

    fn save(&self) {
        if let Some(outage) = &self.outage
            && let Err(e) = to_vec(outage)
                .map_err(anyhow::Error::from)
                .and_then(|bytes| atomic(&self.marker, &bytes))
        {
            eprintln!("telemetry outage marker: {e:#}");
        }
    }

    pub(super) fn mark_reported(&mut self) {
        if let Some(outage) = &mut self.outage {
            outage.reported = true;
            self.save();
        }
    }

    /// One advisory per sustained outage. A successful sample rearms the check.
    pub(super) fn observe(
        &mut self,
        now_ms: i64,
        source: &str,
        errors: &Value,
    ) -> Option<(EventId, ProbeReport)> {
        if errors.as_object().is_some_and(|errors| errors.is_empty()) {
            if self.outage.take().is_some() {
                for path in std::iter::once(&self.marker).chain(self.legacy_marker.iter()) {
                    if let Err(e) = fs::remove_file(path)
                        && e.kind() != std::io::ErrorKind::NotFound
                    {
                        eprintln!("remove telemetry outage marker: {e}");
                    }
                }
            }
            return None;
        }
        if self.outage.is_none() {
            self.outage = Some(Outage {
                since_ms: now_ms,
                event_id: EventId::random(),
                reported: false,
            });
            self.save();
        }
        let outage = self.outage.as_ref()?;
        let age = now_ms.saturating_sub(outage.since_ms) / 1000;
        if outage.reported || age < 300 {
            return None;
        }
        Some((
            outage.event_id,
            ProbeReport {
                status: Severity::Warn,
                code: "TELEMETRY_UNAVAILABLE".into(),
                summary: format!("{source} telemetry unavailable for {age} seconds"),
                details_json: json!({"source":source,"unavailable_secs":age,"errors":errors}),
            },
        ))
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
    // visualis-source prints the path with Rust's Debug escaping. Escape regex syntax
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
    let spool = visualis_spool(&home()).ok()??;
    let experiment = registered_experiment(r).unwrap_or_else(|| r.spec.id.to_string());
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
                "visualis-source.service",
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
    fn health_url_follows_source_listener() {
        let home = env::temp_dir().join(EventId::random().to_string());
        let config = home.join(".config/visualis/source.env");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        assert_eq!(
            health_url(DEFAULT_HEALTH_URL, &home).unwrap(),
            DEFAULT_HEALTH_URL
        );
        for (binding, expected) in [
            ("192.168.100.215:8790", "http://192.168.100.215:8790/health"),
            ("0.0.0.0:8888", "http://127.0.0.1:8888/health"),
            ("[::]:8790", "http://[::1]:8790/health"),
            ("[fd00::1]:8790", "http://[fd00::1]:8790/health"),
        ] {
            fs::write(&config, format!("VISUALIS_SOURCE_BIND={binding}\n")).unwrap();
            assert_eq!(health_url(DEFAULT_HEALTH_URL, &home).unwrap(), expected);
        }
        assert_eq!(
            health_url("http://custom/health", &home).unwrap(),
            "http://custom/health"
        );
        fs::write(&config, "VISUALIS_SOURCE_BIND=invalid\n").unwrap();
        assert!(health_url(DEFAULT_HEALTH_URL, &home).is_err());
        fs::remove_file(&config).unwrap();
        let legacy = home.join(".config/machina-visualis/source.env");
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        fs::write(&legacy, "MV_SOURCE_BIND=127.0.0.1:8791\n").unwrap();
        assert_eq!(
            health_url(DEFAULT_HEALTH_URL, &home).unwrap(),
            "http://127.0.0.1:8791/health"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn registration_is_run_scoped() {
        let run = RunId::random();
        assert_eq!(registered_id(run, ""), None);
        assert_eq!(
            registered_id(run, &format!("{run} custom-id\n")),
            Some("custom-id".into())
        );
        assert_eq!(registered_id(run, &format!("{run} ../other")), None);
        assert_eq!(
            registered_id(run, &format!("{} custom-id", RunId::random())),
            None
        );
        let dir = env::temp_dir().join(EventId::random().to_string());
        fs::create_dir_all(dir.join(".a2")).unwrap();
        fs::write(dir.join(".a2/mv-experiment"), format!("{run} legacy-exp\n")).unwrap();
        assert_eq!(
            registered_experiment_in(&dir, run),
            Some("legacy-exp".into())
        );
        fs::write(
            dir.join(".a2/visualis-experiment"),
            format!("{run} new-exp\n"),
        )
        .unwrap();
        assert_eq!(registered_experiment_in(&dir, run), Some("new-exp".into()));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn availability_loads_and_clears_legacy_marker() {
        let dir = env::temp_dir().join(EventId::random().to_string());
        fs::create_dir_all(&dir).unwrap();
        let current = dir.join("visualis-outage.json");
        let legacy = dir.join("mv-outage.json");
        let start = 2_000_000;
        let missing = json!({"visualis_source":"timeout"});
        let mut old = Availability::load(legacy.clone());
        assert!(old.observe(start, "visualis", &missing).is_none());
        assert!(legacy.exists());
        let mut migrated = Availability::load_with_legacy(current.clone(), legacy.clone());
        assert!(migrated.has_outage());
        assert!(migrated.observe(start + 300_000, "visualis", &missing).is_some());
        assert!(migrated.observe(start + 301_000, "visualis", &json!({})).is_none());
        assert!(!current.exists());
        assert!(!legacy.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unavailable_telemetry_debounces_and_rearms() {
        let marker = env::temp_dir().join(EventId::random().to_string());
        let mut availability = Availability::load(marker.clone());
        let start = 1_000_000;
        let missing = json!({"nvml":"driver unavailable"});
        assert!(availability.observe(start, "resources", &missing).is_none());
        assert!(
            availability
                .observe(start + 299_000, "resources", &missing)
                .is_none()
        );
        let (id, report) = availability
            .observe(start + 300_000, "resources", &missing)
            .unwrap();
        assert_eq!(report.code, "TELEMETRY_UNAVAILABLE");
        assert_eq!(report.details_json["errors"], missing);
        // A restart before recording the successful emit retries the same event.
        let mut availability = Availability::load(marker.clone());
        assert_eq!(
            availability
                .observe(start + 301_000, "resources", &missing)
                .unwrap()
                .0,
            id
        );
        availability.mark_reported();
        let mut availability = Availability::load(marker.clone());
        assert!(
            availability
                .observe(start + 600_000, "resources", &missing)
                .is_none()
        );
        assert!(
            availability
                .observe(start + 601_000, "resources", &json!({}))
                .is_none()
        );
        assert!(!marker.exists());
        assert!(
            availability
                .observe(start + 602_000, "resources", &missing)
                .is_none()
        );
        let (next_id, _) = availability
            .observe(start + 902_000, "resources", &missing)
            .unwrap();
        assert_ne!(id, next_id);
        fs::remove_file(marker).unwrap();
    }

    #[test]
    fn journal_pattern_matches_exact_path() {
        assert_eq!(
            rejection_pattern(Path::new("/spool.with+punctuation/exp/pending")),
            r#"^retained "/spool\.with\+punctuation/exp/pending/[A-Za-z0-9_-]+\.json": "#
        );
    }
}
