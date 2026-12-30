//! What the latest request without a matching credential left behind, until
//! the user declines it.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Keeps a value for the latest request only.
///
/// Requests can overlap, so each one takes a [`Ticket`] when it starts, and
/// only the holder of the latest ticket can keep a value. A decline then never
/// reaches the verifier of a request that a later one replaced.
#[derive(Debug)]
pub(crate) struct LatestUnmatched<T>(Mutex<State<T>>);

#[derive(Debug)]
struct State<T> {
    latest: u64,
    kept: Option<T>,
}

/// Identifies one request, from [`LatestUnmatched::start`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ticket(u64);

impl<T> Default for LatestUnmatched<T> {
    fn default() -> Self {
        Self(Mutex::new(State {
            latest: 0,
            kept: None,
        }))
    }
}

impl<T> LatestUnmatched<T> {
    /// Start a request. Drops what an earlier one left.
    pub(crate) fn start(&self) -> Ticket {
        let mut state = self.lock();
        state.latest += 1;
        state.kept = None;
        Ticket(state.latest)
    }

    /// Keep `value` for the request of `ticket`, unless a later one started.
    pub(crate) fn keep(&self, ticket: Ticket, value: T) {
        let mut state = self.lock();
        if state.latest == ticket.0 {
            state.kept = Some(value);
        }
    }

    /// Take the kept value, with the ticket to put it back with.
    pub(crate) fn take(&self) -> Option<(Ticket, T)> {
        let mut state = self.lock();
        let ticket = Ticket(state.latest);
        state.kept.take().map(|value| (ticket, value))
    }

    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_taken_once() {
        let unmatched = LatestUnmatched::default();
        let ticket = unmatched.start();
        unmatched.keep(ticket, "request");
        assert_eq!(unmatched.take(), Some((ticket, "request")));
        // A second decline while the first one is being sent finds nothing.
        assert_eq!(unmatched.take(), None);
        // After a failed send, it can be taken again.
        unmatched.keep(ticket, "request");
        assert_eq!(unmatched.take(), Some((ticket, "request")));
    }

    #[test]
    fn a_later_request_replaces_an_earlier_one() {
        let unmatched = LatestUnmatched::default();
        let first = unmatched.start();
        unmatched.keep(first, "first");
        let later = unmatched.start();
        assert_eq!(unmatched.take(), None);

        // The earlier request finishes, or its decline fails, after the later
        // one started.
        unmatched.keep(first, "first");
        assert_eq!(unmatched.take(), None);
        unmatched.keep(later, "later");
        unmatched.keep(first, "first");
        assert_eq!(unmatched.take(), Some((later, "later")));
    }
}
