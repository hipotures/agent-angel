use angel_core::*;
use serde_json::Value;
pub struct HttpJsonQuotaProvider {
    url: String,
    client: reqwest::Client,
    names: std::sync::RwLock<std::collections::HashMap<(String, Option<&'static str>), String>>,
}
impl HttpJsonQuotaProvider {
    pub fn new(url: String) -> Self {
        Self {
            url,
            names: Default::default(),
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(5))
                .build()
                .unwrap(),
        }
    }
    pub fn decision(v: &Value) -> QuotaDecision {
        let p5 = std::env::var("A2_5H_POINTER").ok();
        let pw = std::env::var("A2_WEEKLY_POINTER").ok();
        let (a, b) = if p5.is_some() || pw.is_some() {
            let limit = |mins: i64, ptr: Option<&str>| {
                if let Some(path) = ptr {
                    return v.pointer(path).and_then(Value::as_f64);
                }
                v["snapshot"]["limits"]
                    .as_array()?
                    .iter()
                    .filter(|l| l["window_minutes"] == mins)
                    .filter_map(remaining_pct)
                    .reduce(f64::min)
            };
            (limit(300, p5.as_deref()), limit(10080, pw.as_deref()))
        } else {
            effective_limits(v)
        };
        QuotaDecision {
            allowed: v["stale"] != true
                && v["error"].is_null()
                && [a, b]
                    .iter()
                    .all(|n| n.is_some_and(|x| (MIN_REMAINING_QUOTA_PCT..=100.0).contains(&x))),
            remaining_5h_pct: a,
            remaining_weekly_pct: b,
            retry_after_secs: v["retry_after"].as_u64(),
        }
    }

    async fn get_json(&self, url: &str) -> Result<Value> {
        let path = reqwest::Url::parse(url).ok().map(|u| u.path().to_owned());
        let err = |e: reqwest::Error| {
            Error::Driver(format!(
                "{} ({})",
                e.without_url(),
                path.as_deref().unwrap_or("invalid endpoint")
            ))
        };
        let response = self.client.get(url).send().await.map_err(err)?;
        if response.error_for_status_ref().is_err() {
            // Exclude credentials and query parameters from persisted diagnostics.
            return Err(Error::Driver(format!(
                "HTTP {} ({})",
                response.status(),
                response.url().path()
            )));
        }
        response.json().await.map_err(err)
    }
}

fn remaining_pct(limit: &Value) -> Option<f64> {
    if limit["exhausted"] == true {
        Some(0.)
    } else {
        limit["used_percent"].as_f64().map(|n| 100. - n)
    }
}

fn is_gemini_limit(limit: &Value) -> bool {
    limit["model"]
        .as_str()
        .is_some_and(|m| m.to_ascii_lowercase().contains("gemini"))
        || limit["id"]
            .as_str()
            .is_some_and(|id| id.to_ascii_lowercase().starts_with("gemini"))
}

/// Evaluates 5h and weekly remaining percentages. When a snapshot exposes a
/// Gemini bucket alongside third-party demo buckets (Antigravity's `3p-*`),
/// only the Gemini limits (plus any unscoped account-wide limits) are used.
fn effective_limits(v: &Value) -> (Option<f64>, Option<f64>) {
    let Some(limits) = v["snapshot"]["limits"].as_array() else {
        return (None, None);
    };
    let mut shared_5h: Option<f64> = None;
    let mut shared_weekly: Option<f64> = None;
    let mut gemini_5h: Option<f64> = None;
    let mut gemini_weekly: Option<f64> = None;
    let mut other_5h: Option<f64> = None;
    let mut other_weekly: Option<f64> = None;
    let merge = |slot: &mut Option<f64>, pct: f64| {
        *slot = Some(slot.map_or(pct, |cur| cur.min(pct)));
    };
    for limit in limits {
        let Some(pct) = remaining_pct(limit) else {
            continue;
        };
        let is_5h = match limit["window_minutes"].as_i64() {
            Some(300) => true,
            Some(10080) => false,
            _ => continue,
        };
        let has_model = limit["model"]
            .as_str()
            .is_some_and(|m| !m.trim().is_empty());
        if is_gemini_limit(limit) {
            if is_5h {
                merge(&mut gemini_5h, pct);
            } else {
                merge(&mut gemini_weekly, pct);
            }
        } else if !has_model {
            if is_5h {
                merge(&mut shared_5h, pct);
            } else {
                merge(&mut shared_weekly, pct);
            }
        } else if is_5h {
            merge(&mut other_5h, pct);
        } else {
            merge(&mut other_weekly, pct);
        }
    }
    let combine = |a: Option<f64>, b: Option<f64>| match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    };
    if gemini_5h.is_some() || gemini_weekly.is_some() {
        (
            combine(shared_5h, gemini_5h),
            combine(shared_weekly, gemini_weekly),
        )
    } else {
        (
            combine(shared_5h, other_5h),
            combine(shared_weekly, other_weekly),
        )
    }
}

fn provider_name(agent: AgentType) -> &'static str {
    match agent {
        AgentType::Codex => "codex",
        AgentType::ClaudeCode => "claude",
        AgentType::Gemini => "gemini",
        AgentType::Antigravity => "antigravity",
    }
}

// Explicit profile IDs take precedence over auto-detected provider IDs and emails.
fn resolve_profile<'a>(
    profiles: &'a Value,
    account: &str,
    agent: Option<AgentType>,
) -> Result<&'a str> {
    let profiles = profiles
        .as_array()
        .ok_or(Error::Invalid("invalid Agent Accounts profile list"))?;
    let compatible = |profile: &Value| {
        agent.is_none_or(|agent| {
            profile["provider"]
                .as_str()
                .is_none_or(|p| p == provider_name(agent))
        })
    };
    let profile = if let Some(exact) = profiles.iter().find(|p| p["id"] == account) {
        if !compatible(exact) {
            return Err(Error::Invalid(
                "Agent Accounts profile belongs to a different agent type",
            ));
        }
        exact
    } else {
        let eligible = profiles.iter().filter(|p| compatible(p));
        let mut matches: Vec<_> = eligible
            .clone()
            .filter(|p| p["account"]["provider_id"] == account)
            .collect();
        if matches.is_empty() {
            matches = eligible
                .clone()
                .filter(|p| {
                    p["account"]["email"]
                        .as_str()
                        .is_some_and(|email| email.eq_ignore_ascii_case(account))
                })
                .collect();
        }
        // Some Antigravity profiles expose no account identity yet. Operators
        // can use the exact signed-in email as their profile's display name.
        if matches.is_empty()
            && let Some(agent) = agent
            && account.split_once('@').is_some_and(|(local, domain)| {
                !local.is_empty()
                    && !domain.is_empty()
                    && !domain.contains('@')
                    && !account.chars().any(char::is_whitespace)
            })
        {
            matches = eligible
                .filter(|p| {
                    p["provider"] == provider_name(agent)
                        && ["provider_id", "email"].iter().all(|key| {
                            p["account"][key]
                                .as_str()
                                .is_none_or(|value| value.trim().is_empty())
                        })
                        && p["display_name"]
                            .as_str()
                            .is_some_and(|name| name.trim().eq_ignore_ascii_case(account))
                })
                .collect();
        }
        match matches.as_slice() {
            [profile] => *profile,
            [] => {
                return Err(Error::Invalid(
                    "no Agent Accounts profile matches this account",
                ));
            }
            _ => {
                return Err(Error::Invalid(
                    "multiple Agent Accounts profiles match; set A2_ACCOUNT to the profile ID",
                ));
            }
        }
    };
    if profile["enabled"] == false || profile["deleting"] == true {
        return Err(Error::Invalid(
            "Agent Accounts profile disabled or being deleted",
        ));
    }
    profile["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or(Error::Invalid("missing Agent Accounts profile ID"))
}

#[async_trait::async_trait]
impl QuotaProvider for HttpJsonQuotaProvider {
    fn account_name(&self, account: &str) -> Option<String> {
        self.account_name_for_agent(account, None)
    }
    fn account_name_for_agent(&self, account: &str, agent: Option<AgentType>) -> Option<String> {
        self.names
            .read()
            .unwrap()
            .get(&(account.to_owned(), agent.map(provider_name)))
            .cloned()
    }
    async fn check(&self, account: &str) -> Result<QuotaDecision> {
        self.check_for_agent(account, None).await
    }
    async fn check_for_agent(
        &self,
        account: &str,
        agent: Option<AgentType>,
    ) -> Result<QuotaDecision> {
        if account.trim().is_empty() {
            return Err(Error::Invalid("missing quota account ID"));
        }
        // Resolve at check time so persisted wakes work after a Hub upgrade.
        // Custom quota endpoints retain their original direct substitution.
        let profiles;
        let id = if let Some(base) = self.url.strip_suffix("/api/v1/profiles/{id}/limits") {
            profiles = self.get_json(&format!("{base}/api/v1/profiles")).await?;
            let id = resolve_profile(&profiles, account, agent)?;
            if let Some(name) = profiles
                .as_array()
                .and_then(|items| items.iter().find(|p| p["id"] == id))
                .and_then(|p| p["display_name"].as_str().or_else(|| p["name"].as_str()))
                .filter(|name| !name.trim().is_empty())
            {
                let mut names = self.names.write().unwrap();
                names.insert(
                    (account.to_owned(), agent.map(provider_name)),
                    name.to_owned(),
                );
                names.insert((id.to_owned(), agent.map(provider_name)), name.to_owned());
            }
            id
        } else {
            account
        };
        let url = self.url.replace(
            "{id}",
            &percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC)
                .to_string(),
        );
        let snapshot = self.get_json(&url).await?;
        let decision = Self::decision(&snapshot);
        let reason = if snapshot["stale"] == true {
            Some("stale quota snapshot")
        } else if !snapshot["error"].is_null() {
            Some("quota provider reported an error")
        } else if decision.remaining_5h_pct.is_none() || decision.remaining_weekly_pct.is_none() {
            Some("quota snapshot missing 5h or weekly remaining percentage")
        } else {
            None
        };
        if let Some(reason) = reason {
            let path = reqwest::Url::parse(&url).ok().map(|u| u.path().to_owned());
            return Err(Error::Driver(format!(
                "{reason} ({})",
                path.as_deref().unwrap_or("invalid endpoint")
            )));
        }
        Ok(decision)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn email_matches_the_submitting_agent_provider() {
        let profiles = json!([
            {"id":"codex","provider":"codex","account":{"email":"person@example.com"}},
            {"id":"agy","provider":"antigravity","account":{"email":"Person@example.com"}},
        ]);
        assert_eq!(
            resolve_profile(
                &profiles,
                "person@example.com",
                Some(AgentType::Antigravity)
            ),
            Ok("agy")
        );
        assert_eq!(
            resolve_profile(&profiles, "person@example.com", Some(AgentType::Codex)),
            Ok("codex")
        );
        assert!(resolve_profile(&profiles, "person@example.com", None).is_err());
        assert!(resolve_profile(&profiles, "codex", Some(AgentType::Antigravity)).is_err());
        let mut ambiguous = profiles.clone();
        ambiguous.as_array_mut().unwrap().push(
            json!({"id":"agy2","provider":"antigravity","account":{"email":"person@example.com"}}),
        );
        assert!(
            resolve_profile(
                &ambiguous,
                "person@example.com",
                Some(AgentType::Antigravity)
            )
            .is_err()
        );
        assert_eq!(
            resolve_profile(&ambiguous, "agy2", Some(AgentType::Antigravity)),
            Ok("agy2")
        );
    }

    #[test]
    fn email_named_profile_is_a_fallback_when_identity_is_unavailable() {
        let profiles = json!([
            {"id":"codex","provider":"codex","display_name":"user@example.com","account":{"email":"user@example.com"}},
            {"id":"agy","provider":"antigravity","display_name":"USER@example.com","account":{"email":null,"provider_id":null}},
            {"id":"other","provider":"antigravity","display_name":"other@example.com","account":{"email":"different@example.com"}},
        ]);
        assert_eq!(
            resolve_profile(&profiles, "user@example.com", Some(AgentType::Antigravity)),
            Ok("agy")
        );
        assert_eq!(
            resolve_profile(&profiles, "user@example.com", Some(AgentType::Codex)),
            Ok("codex")
        );
        assert!(
            resolve_profile(&profiles, "other@example.com", Some(AgentType::Antigravity)).is_err()
        );
        let mut ambiguous = profiles.clone();
        ambiguous
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"agy2","provider":"antigravity","display_name":"user@example.com"}));
        assert!(
            resolve_profile(&ambiguous, "user@example.com", Some(AgentType::Antigravity)).is_err()
        );
    }

    #[test]
    fn only_unambiguous_profiles_can_authorize_wakes() {
        let profiles = json!([
            {"id":"one","account":{"provider_id":"shared"}},
            {"id":"two","account":{"provider_id":"shared"}},
            {"id":"three","account":{"provider_id":"one"}},
            {"id":"four","enabled":false,"account":{"provider_id":"disabled"}},
            {"id":"five","deleting":true}
        ]);
        assert_eq!(resolve_profile(&profiles, "one", None), Ok("one"));
        for id in ["shared", "unknown", "disabled", "five"] {
            assert!(resolve_profile(&profiles, id, None).is_err());
        }
    }

    #[test]
    fn antigravity_uses_only_gemini_limits_and_ignores_third_party_demo_bucket() {
        let gemini_ok_3p_exhausted = json!({
            "error": null,
            "stale": false,
            "snapshot": {
                "limits": [
                    {
                        "id": "gemini-weekly",
                        "label": "Gemini Models",
                        "model": "Gemini Models",
                        "window_minutes": 10080,
                        "used_percent": 47.95,
                        "exhausted": null
                    },
                    {
                        "id": "gemini-5h",
                        "label": "Gemini Models",
                        "model": "Gemini Models",
                        "window_minutes": 300,
                        "used_percent": 15.75,
                        "exhausted": null
                    },
                    {
                        "id": "3p-weekly",
                        "label": "Claude and GPT models",
                        "model": "Claude and GPT models",
                        "window_minutes": 10080,
                        "used_percent": 100.0,
                        "exhausted": true
                    },
                    {
                        "id": "3p-5h",
                        "label": "Claude and GPT models",
                        "model": "Claude and GPT models",
                        "window_minutes": 300,
                        "used_percent": 0.0,
                        "exhausted": null
                    }
                ]
            }
        });
        let d = HttpJsonQuotaProvider::decision(&gemini_ok_3p_exhausted);
        assert!(d.allowed);
        assert!((d.remaining_5h_pct.unwrap() - 84.25).abs() < 1e-9);
        assert!((d.remaining_weekly_pct.unwrap() - 52.05).abs() < 1e-9);

        // Even when the demo 3p bucket still has 100% left, exhausted Gemini must block.
        let gemini_exhausted_3p_full = json!({
            "error": null,
            "stale": false,
            "snapshot": {
                "limits": [
                    {"id": "gemini-5h", "model": "Gemini Models", "window_minutes": 300, "used_percent": 20.0},
                    {"id": "gemini-weekly", "model": "Gemini Models", "window_minutes": 10080, "used_percent": 96.0},
                    {"id": "3p-5h", "model": "Claude and GPT models", "window_minutes": 300, "used_percent": 0.0},
                    {"id": "3p-weekly", "model": "Claude and GPT models", "window_minutes": 10080, "used_percent": 0.0}
                ]
            }
        });
        let d = HttpJsonQuotaProvider::decision(&gemini_exhausted_3p_full);
        assert!(!d.allowed);
        assert_eq!(d.remaining_5h_pct, Some(80.0));
        assert_eq!(d.remaining_weekly_pct, Some(4.0));

        // When both have quota, report Gemini values rather than the unused 3p bucket.
        let both_usable = json!({
            "error": null,
            "stale": false,
            "snapshot": {
                "limits": [
                    {"id": "gemini-5h", "model": "Gemini Models", "window_minutes": 300, "used_percent": 20.0},
                    {"id": "gemini-weekly", "model": "Gemini Models", "window_minutes": 10080, "used_percent": 60.0},
                    {"id": "3p-5h", "model": "Claude and GPT models", "window_minutes": 300, "used_percent": 0.0},
                    {"id": "3p-weekly", "model": "Claude and GPT models", "window_minutes": 10080, "used_percent": 0.0}
                ]
            }
        });
        let d = HttpJsonQuotaProvider::decision(&both_usable);
        assert!(d.allowed);
        assert_eq!(d.remaining_5h_pct, Some(80.0));
        assert_eq!(d.remaining_weekly_pct, Some(40.0));

        // Still matches Gemini by ID prefix even if model metadata is omitted.
        let id_only = json!({
            "error": null,
            "stale": false,
            "snapshot": {
                "limits": [
                    {"id": "gemini-5h", "model": null, "window_minutes": 300, "used_percent": 10.0},
                    {"id": "gemini-weekly", "model": null, "window_minutes": 10080, "used_percent": 30.0},
                    {"id": "3p-weekly", "model": "Claude and GPT models", "window_minutes": 10080, "used_percent": 100.0, "exhausted": true}
                ]
            }
        });
        let d = HttpJsonQuotaProvider::decision(&id_only);
        assert!(d.allowed);
        assert_eq!(d.remaining_5h_pct, Some(90.0));
        assert_eq!(d.remaining_weekly_pct, Some(70.0));
    }

    #[test]
    fn shared_and_non_gemini_limits_keep_minimum_behavior() {
        let shared_cap = json!({
            "error": null,
            "stale": false,
            "snapshot": {
                "limits": [
                    {"id": "five_hour", "label": "5-hour", "model": null, "window_minutes": 300, "used_percent": 20.0},
                    {"id": "seven_day", "label": "7-day", "model": null, "window_minutes": 10080, "used_percent": 96.0},
                    {"id": "seven_day_sonnet", "label": "Sonnet", "model": "sonnet", "window_minutes": 10080, "used_percent": 10.0}
                ]
            }
        });
        let d = HttpJsonQuotaProvider::decision(&shared_cap);
        assert!(!d.allowed);
        assert_eq!(d.remaining_5h_pct, Some(80.0));
        assert_eq!(d.remaining_weekly_pct, Some(4.0));

        let shared_cap_with_gemini = json!({
            "error": null,
            "stale": false,
            "snapshot": {
                "limits": [
                    {"id": "seven_day", "label": "7-day", "model": null, "window_minutes": 10080, "used_percent": 96.0},
                    {"id": "gemini-5h", "model": "Gemini Models", "window_minutes": 300, "used_percent": 10.0},
                    {"id": "gemini-weekly", "model": "Gemini Models", "window_minutes": 10080, "used_percent": 10.0}
                ]
            }
        });
        let d = HttpJsonQuotaProvider::decision(&shared_cap_with_gemini);
        assert!(!d.allowed);
        assert_eq!(d.remaining_5h_pct, Some(90.0));
        assert_eq!(d.remaining_weekly_pct, Some(4.0));

        let claude_unscoped = json!({
            "error": null,
            "stale": false,
            "snapshot": {
                "limits": [
                    {"id": "five_hour", "label": "5-hour", "model": null, "window_minutes": 300, "used_percent": 70.0},
                    {"id": "seven_day", "label": "7-day", "model": null, "window_minutes": 10080, "used_percent": 23.0}
                ]
            }
        });
        let d = HttpJsonQuotaProvider::decision(&claude_unscoped);
        assert!(d.allowed);
        assert_eq!(d.remaining_5h_pct, Some(30.0));
        assert_eq!(d.remaining_weekly_pct, Some(77.0));
    }

    #[test]
    fn stale_and_error_snapshots_remain_blocked() {
        let base = json!([
            {"model": "Gemini Models", "window_minutes": 300, "used_percent": 10.0},
            {"model": "Gemini Models", "window_minutes": 10080, "used_percent": 10.0}
        ]);
        assert!(!HttpJsonQuotaProvider::decision(&json!({"stale": true, "error": null, "snapshot": {"limits": base}})).allowed);
        assert!(!HttpJsonQuotaProvider::decision(&json!({"stale": false, "error": "boom", "snapshot": {"limits": base}})).allowed);
    }
}
