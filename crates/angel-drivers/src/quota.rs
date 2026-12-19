use angel_core::*;
use serde_json::Value;
pub struct HttpJsonQuotaProvider {
    url: String,
    client: reqwest::Client,
}
impl HttpJsonQuotaProvider {
    pub fn new(url: String) -> Self {
        Self {
            url,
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
}
#[async_trait::async_trait]
impl QuotaProvider for HttpJsonQuotaProvider {
    async fn check(&self, id: &str) -> Result<QuotaDecision> {
        let url = self.url.replace(
            "{id}",
            &percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC)
                .to_string(),
        );
        let err = |e: reqwest::Error| Error::Driver(e.without_url().to_string());
        let v = self
            .client
            .get(url)
            .send()
            .await
            .map_err(err)?
            .error_for_status()
            .map_err(err)?
            .json()
            .await
            .map_err(err)?;
        Ok(Self::decision(&v))
    }
}
