//! When a poll writes `agent_presence` (connector protocol, section 12).

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use ember_domain::PollState;

/// How long an unchanged presence is not written again.
pub(crate) const PRESENCE_AGE: Duration = Duration::from_secs(45);

struct Written {
    at: Instant,
    state: Option<PollState>,
    slots: Option<u8>,
}

/// The last write of each agent, in this instance. After a restart, or with
/// several instances, there are a few more writes.
#[derive(Default)]
pub(crate) struct PresenceThrottle(Mutex<HashMap<String, Written>>);

impl PresenceThrottle {
    /// Whether to write now. It counts as written from here on.
    pub(crate) fn due(
        &self,
        agent_id: &str,
        state: Option<PollState>,
        slots: Option<u8>,
        now: Instant,
    ) -> bool {
        let mut written = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let fresh = written.get(agent_id).is_some_and(|last| {
            (last.state, last.slots) == (state, slots)
                && now.saturating_duration_since(last.at) < PRESENCE_AGE
        });
        if !fresh {
            let next = Written {
                at: now,
                state,
                slots,
            };
            written.insert(agent_id.to_owned(), next);
        }
        !fresh
    }

    /// The write failed: the next poll writes.
    pub(crate) fn forget(&self, agent_id: &str) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(agent_id);
    }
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
