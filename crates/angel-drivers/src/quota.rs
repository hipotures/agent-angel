use angel_core::*;
use serde_json::Value;
pub struct HttpJsonQuotaProvider {
    url: String,
    client: reqwest::Client,
    names: std::sync::RwLock<std::collections::HashMap<String, String>>,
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
        let err = |e: reqwest::Error| Error::Driver(e.without_url().to_string());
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

// Explicit profile IDs take precedence over auto-detected provider IDs.
fn resolve_profile<'a>(profiles: &'a Value, account: &str) -> Result<&'a str> {
    let profiles = profiles
        .as_array()
        .ok_or(Error::Invalid("invalid Agent Accounts profile list"))?;
    let profile = if let Some(exact) = profiles.iter().find(|p| p["id"] == account) {
        exact
    } else {
        let mut matches = profiles
            .iter()
            .filter(|p| p["account"]["provider_id"] == account);
        let first = matches.next().ok_or(Error::Invalid(
            "no Agent Accounts profile matches this account",
        ))?;
        if matches.next().is_some() {
            return Err(Error::Invalid(
                "multiple Agent Accounts profiles match; set A2_ACCOUNT to the profile ID",
            ));
        }
        first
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
        self.names.read().unwrap().get(account).cloned()
    }
    async fn check(&self, account: &str) -> Result<QuotaDecision> {
        if account.trim().is_empty() {
            return Err(Error::Invalid("missing quota account ID"));
        }
        // Resolve at check time so persisted wakes work after a Hub upgrade.
        // Custom quota endpoints retain their original direct substitution.
        let profiles;
        let id = if let Some(base) = self.url.strip_suffix("/api/v1/profiles/{id}/limits") {
            profiles = self.get_json(&format!("{base}/api/v1/profiles")).await?;
            let id = resolve_profile(&profiles, account)?;
            if let Some(name) = profiles
                .as_array()
                .and_then(|items| items.iter().find(|p| p["id"] == id))
                .and_then(|p| p["display_name"].as_str().or_else(|| p["name"].as_str()))
                .filter(|name| !name.trim().is_empty())
            {
                let mut names = self.names.write().unwrap();
                names.insert(account.to_owned(), name.to_owned());
                names.insert(id.to_owned(), name.to_owned());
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
        Ok(Self::decision(&self.get_json(&url).await?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_unambiguous_profiles_can_authorize_wakes() {
        let profiles = json!([
            {"id":"one","account":{"provider_id":"shared"}},
            {"id":"two","account":{"provider_id":"shared"}},
            {"id":"three","account":{"provider_id":"one"}},
            {"id":"four","enabled":false,"account":{"provider_id":"disabled"}},
            {"id":"five","deleting":true}
        ]);
        assert_eq!(resolve_profile(&profiles, "one"), Ok("one"));
        for id in ["shared", "unknown", "disabled", "five"] {
            assert!(resolve_profile(&profiles, id).is_err());
        }
    }
}
