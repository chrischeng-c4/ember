//! When a poll writes `agent_presence` (connector protocol, section 12).

use std::time::{Duration, Instant};

use ember_domain::PollState;

/// How long an unchanged presence is not written again.
pub(crate) const PRESENCE_AGE: Duration = Duration::from_secs(45);

/// The last write of each agent, in this instance.
#[derive(Default)]
pub(crate) struct PresenceThrottle;

impl PresenceThrottle {
    /// Whether to write now. It counts as written from here on.
    pub(crate) fn due(
        &self,
        _agent_id: &str,
        _state: Option<PollState>,
        _slots: Option<u8>,
        _now: Instant,
    ) -> bool {
        false
    }

    /// The write failed: the next poll writes.
    pub(crate) fn forget(&self, _agent_id: &str) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unchanged_presence_is_written_every_45_seconds() {
        let throttle = PresenceThrottle::default();
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let due = |id, state, slots, secs| throttle.due(id, state, slots, at(secs));
        let idle = Some(PollState::Idle);
        assert!(due("a", idle, Some(1), 0), "the first one");
        assert!(!due("a", idle, Some(1), 44));
        assert!(due("b", idle, Some(1), 44), "each agent for itself");
        assert!(due("a", idle, Some(1), 45));
        assert!(!due("a", idle, Some(1), 89), "from the last write");
        assert!(
            due("a", Some(PollState::Busy), Some(1), 89),
            "state changed"
        );
        assert!(
            due("a", Some(PollState::Busy), Some(0), 89),
            "slots changed"
        );
        assert!(due("a", None, None, 90));
        throttle.forget("a");
        assert!(due("a", None, None, 90));
    }
}
