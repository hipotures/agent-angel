//! Pure wake scheduling rules, independent of the database and transport.
use angel_core::*;

pub fn quota_ready(decision: &QuotaDecision) -> bool {
    decision.allowed
        && [decision.remaining_5h_pct, decision.remaining_weekly_pct]
            .into_iter()
            .all(|p| p.is_some_and(|n| (MIN_REMAINING_QUOTA_PCT..=100.0).contains(&n)))
}

/// Recheck quota frequently even when a provider reports a distant reset or cache expiry.
pub fn quota_retry_secs(decision: Option<&QuotaDecision>) -> u64 {
    decision
        .and_then(|d| d.retry_after_secs)
        .unwrap_or(60)
        .clamp(1, 60)
}

pub fn initial_wake(run: &RunSpec, drained: bool) -> Option<WakeState> {
    (!run.no_wake).then_some(if drained {
        WakeState::Held
    } else {
        WakeState::WaitingQuota
    })
}

pub fn retry_secs(attempt: u32) -> u64 {
    (30_u64 << attempt.min(5)).min(900)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn margin() {
        let mut d = QuotaDecision {
            allowed: true,
            remaining_5h_pct: Some(5.),
            remaining_weekly_pct: Some(5.),
            retry_after_secs: None,
        };
        assert!(quota_ready(&d));
        d.retry_after_secs = Some(543);
        assert_eq!(quota_retry_secs(Some(&d)), 60);
        d.retry_after_secs = Some(5);
        assert_eq!(quota_retry_secs(Some(&d)), 5);
        assert_eq!(quota_retry_secs(None), 60);
        for v in [None, Some(4.), Some(f64::NAN)] {
            d.remaining_weekly_pct = v;
            assert!(!quota_ready(&d));
        }
        assert_eq!(retry_secs(0), 30);
        assert_eq!(retry_secs(u32::MAX), 900);
    }
}
