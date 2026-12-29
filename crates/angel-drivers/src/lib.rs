//! Shared policy for console backends. Silence is measured from the last
//! panel change after submit, using a monotonic clock.
use angel_core::{Turn, Typing};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Send,
    Defer,
    TimedOut,
}

/// Default deadline for guarded wake delivery, leaving room for the node's
/// console lock (15s) and grace period (5s) inside the Hub's 120s WAKING lease.
pub const DELIVERY_TIMEOUT: Duration = Duration::from_secs(95);

pub fn delivery(turn: Turn, typing: Typing, quiet: Duration, elapsed: Duration) -> Delivery {
    delivery_within(turn, typing, quiet, elapsed, DELIVERY_TIMEOUT)
}

pub fn delivery_within(
    turn: Turn,
    typing: Typing,
    quiet: Duration,
    elapsed: Duration,
    timeout: Duration,
) -> Delivery {
    if elapsed >= timeout {
        return Delivery::TimedOut;
    }
    if typing == Typing::Active || matches!(turn, Turn::Blocked | Turn::Working) {
        return Delivery::Defer;
    }
    if (turn == Turn::Unsupported || typing == Typing::Unsupported)
        && quiet.min(elapsed) < Duration::from_secs(5)
    {
        return Delivery::Defer;
    }
    Delivery::Send
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guard() {
        use Delivery::*;
        let check = |t, k, s| delivery(t, k, Duration::from_secs(s), Duration::from_secs(s));
        assert_eq!(check(Turn::Working, Typing::Idle, 10), Defer);
        assert_eq!(check(Turn::Idle, Typing::Active, 10), Defer);
        assert_eq!(check(Turn::Idle, Typing::Idle, 1), Send);
        assert_eq!(check(Turn::Unsupported, Typing::Unsupported, 4), Defer);
        assert_eq!(check(Turn::Unsupported, Typing::Unsupported, 5), Send);
        assert_eq!(check(Turn::Working, Typing::Idle, 94), Defer);
        assert_eq!(check(Turn::Working, Typing::Idle, 95), TimedOut);
        assert_eq!(
            delivery_within(
                Turn::Working,
                Typing::Idle,
                Duration::from_secs(3),
                Duration::from_secs(3),
                Duration::from_secs(3),
            ),
            TimedOut
        );
    }
}
mod quota;
pub use quota::*;
mod sandbox;
pub use sandbox::*;
mod composer;
mod console;
pub use console::*;
mod health;
pub use health::*;
fn err(e: impl std::fmt::Display) -> angel_core::Error {
    angel_core::Error::Driver(e.to_string())
}
