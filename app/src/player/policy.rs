//! The single choke point for player API failures. Every player call the
//! session runner makes passes through here, so 401 refresh, 429
//! cooldown and the 403 halt rule are applied exactly once, in exactly
//! one place, shared by every endpoint.
//!
//! Rules:
//! - 401: refresh the access token once and retry the call.
//! - 429: honor Retry-After (or exponential backoff when Spotify does
//!   not send it) as a cooldown window during which no player call is
//!   even attempted. More than `max_rate_limit_strikes` 429s in a row
//!   (no success in between) halts the session: something is wrong
//!   beyond ordinary throttling.
//! - 403 carrying a restriction reason: halt immediately. Spotify is
//!   saying the account or app was flagged; retrying is how a warning
//!   becomes a ban.
//! - Anything else propagates untouched.
//!
//! Time is supplied by the caller as monotonic seconds, so tests drive
//! the policy with a fake clock.

use crate::error::EngineError;

pub const DEFAULT_MAX_RATE_LIMIT_STRIKES: u32 = 3;
const BACKOFF_BASE_SECS: u64 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyAction {
    /// 401: refresh the token, then retry the same call once.
    RetryAfterRefresh,
    /// 429: no player call may be attempted before this time.
    Cooldown { until_secs: u64 },
    /// Stop the session and surface the reason; do not retry.
    Halt(String),
    /// Not a policy case: propagate the original error.
    Fail,
}

#[derive(Debug, Clone)]
pub struct ApiPolicy {
    cooldown_until_secs: Option<u64>,
    rate_limit_strikes: u32,
    max_rate_limit_strikes: u32,
}

impl Default for ApiPolicy {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_RATE_LIMIT_STRIKES)
    }
}

impl ApiPolicy {
    pub fn new(max_rate_limit_strikes: u32) -> Self {
        Self {
            cooldown_until_secs: None,
            rate_limit_strikes: 0,
            max_rate_limit_strikes,
        }
    }

    /// Seconds of cooldown remaining at `now_secs`, if any.
    pub fn in_cooldown(&self, now_secs: u64) -> Option<u64> {
        self.cooldown_until_secs
            .filter(|until| now_secs < *until)
            .map(|until| until - now_secs)
    }

    /// Entry check for every player call. Inside a cooldown the call is
    /// refused locally with a typed RateLimited error.
    pub fn gate(&self, now_secs: u64) -> Result<(), EngineError> {
        match self.in_cooldown(now_secs) {
            Some(remaining) => Err(EngineError::RateLimited {
                retry_after_secs: Some(remaining),
            }),
            None => Ok(()),
        }
    }

    pub fn on_success(&mut self) {
        self.rate_limit_strikes = 0;
    }

    pub fn on_error(&mut self, err: &EngineError, now_secs: u64) -> PolicyAction {
        match err {
            EngineError::Api { status: 401, .. } => PolicyAction::RetryAfterRefresh,
            EngineError::Api {
                status: 403, body, ..
            } if is_restriction(body) => PolicyAction::Halt(format!(
                "spotify restriction (403): {body}"
            )),
            EngineError::Api {
                status: 429,
                retry_after_secs,
                ..
            } => {
                self.rate_limit_strikes += 1;
                if self.rate_limit_strikes > self.max_rate_limit_strikes {
                    return PolicyAction::Halt(format!(
                        "rate limited {} times in a row with no success in between",
                        self.rate_limit_strikes
                    ));
                }
                let wait = retry_after_secs.unwrap_or_else(|| {
                    BACKOFF_BASE_SECS * 2u64.pow(self.rate_limit_strikes - 1)
                });
                let until = now_secs + wait;
                self.cooldown_until_secs = Some(until);
                PolicyAction::Cooldown { until_secs: until }
            }
            _ => PolicyAction::Fail,
        }
    }
}

/// Spotify's restriction payloads name the restriction (for example
/// "Restriction violated" in the error message). A bare 403 without one
/// is an ordinary API error (for example a non-Premium account trying to
/// control playback) and must NOT trigger the halt rule.
fn is_restriction(body: &str) -> bool {
    body.to_lowercase().contains("restrict")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn api(status: u16, body: &str, retry_after_secs: Option<u64>) -> EngineError {
        EngineError::Api {
            status,
            body: body.to_string(),
            retry_after_secs,
        }
    }

    #[test]
    fn unauthorized_maps_to_refresh() {
        let mut p = ApiPolicy::default();
        assert_eq!(
            p.on_error(&api(401, "token expired", None), 100),
            PolicyAction::RetryAfterRefresh
        );
    }

    #[test]
    fn restriction_403_halts_but_plain_403_fails() {
        let mut p = ApiPolicy::default();
        match p.on_error(&api(403, "{\"error\":{\"message\":\"Restriction violated\"}}", None), 0) {
            PolicyAction::Halt(reason) => assert!(reason.contains("Restriction")),
            other => panic!("expected Halt, got {other:?}"),
        }
        let mut p2 = ApiPolicy::default();
        assert_eq!(
            p2.on_error(&api(403, "premium required", None), 0),
            PolicyAction::Fail
        );
    }

    #[test]
    fn rate_limit_honors_retry_after_and_gate_blocks() {
        let mut p = ApiPolicy::default();
        let action = p.on_error(&api(429, "slow down", Some(30)), 1_000);
        assert_eq!(action, PolicyAction::Cooldown { until_secs: 1_030 });
        assert_eq!(p.in_cooldown(1_010), Some(20));
        match p.gate(1_010) {
            Err(EngineError::RateLimited {
                retry_after_secs: Some(20),
            }) => {}
            other => panic!("expected RateLimited(20), got {other:?}"),
        }
        assert!(p.gate(1_030).is_ok());
        assert_eq!(p.in_cooldown(1_030), None);
    }

    #[test]
    fn rate_limit_without_retry_after_uses_backoff() {
        let mut p = ApiPolicy::default();
        match p.on_error(&api(429, "", None), 100) {
            PolicyAction::Cooldown { until_secs } => {
                assert!(until_secs > 100 && until_secs <= 100 + BACKOFF_BASE_SECS);
            }
            other => panic!("expected Cooldown, got {other:?}"),
        }
    }

    #[test]
    fn repeated_rate_limits_halt_and_success_resets_strikes() {
        let mut p = ApiPolicy::new(3);
        for i in 0..3 {
            match p.on_error(&api(429, "", Some(1)), i * 10) {
                PolicyAction::Cooldown { .. } => {}
                other => panic!("strike {} expected Cooldown, got {other:?}", i + 1),
            }
        }
        match p.on_error(&api(429, "", Some(1)), 100) {
            PolicyAction::Halt(_) => {}
            other => panic!("4th strike expected Halt, got {other:?}"),
        }

        let mut p2 = ApiPolicy::new(3);
        let _ = p2.on_error(&api(429, "", Some(1)), 0);
        let _ = p2.on_error(&api(429, "", Some(1)), 10);
        p2.on_success();
        // Strikes were reset: two more 429s are still just cooldowns.
        match p2.on_error(&api(429, "", Some(1)), 20) {
            PolicyAction::Cooldown { .. } => {}
            other => panic!("expected Cooldown after reset, got {other:?}"),
        }
    }

    #[test]
    fn other_errors_fail_through() {
        let mut p = ApiPolicy::default();
        assert_eq!(p.on_error(&api(500, "boom", None), 0), PolicyAction::Fail);
        assert_eq!(
            p.on_error(&EngineError::NoActiveDevice, 0),
            PolicyAction::Fail
        );
    }
}
