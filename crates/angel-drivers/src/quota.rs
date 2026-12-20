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
        let limit = |mins: i64, key: &str| {
            if let Ok(path) = std::env::var(key) {
                return v.pointer(&path).and_then(Value::as_f64);
            }
            v["snapshot"]["limits"]
                .as_array()?
                .iter()
                .filter(|l| l["window_minutes"] == mins)
                .filter_map(|l| {
                    if l["exhausted"] == true {
                        Some(0.)
                    } else {
                        l["used_percent"].as_f64().map(|n| 100. - n)
                    }
                })
                .reduce(f64::min)
        };
        let a = limit(300, "A2_5H_POINTER");
        let b = limit(10080, "A2_WEEKLY_POINTER");
        QuotaDecision {
            allowed: v["stale"] != true
                && v["error"].is_null()
                && [a, b]
                    .iter()
                    .all(|n| n.is_some_and(|x| (10.0..=100.0).contains(&x))),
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
}
