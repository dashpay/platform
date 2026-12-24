//! What this client knows of the state transitions it sent itself, kept in memory for a client
//! that also watches the network and wants to tell its own work from news.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// How many transitions the record holds. The one recorded first is forgotten first, which
/// only makes it look like another client's.
const MAX_OWN_SUBMISSIONS: usize = 512;

/// What this client knows of a state transition it sent; see [`Sdk::own_submission`].
///
/// [`Sdk::own_submission`]: crate::Sdk::own_submission
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnSubmission {
    /// It is being sent, or a wait for its result is running. The caller of that send or wait
    /// will learn the outcome, unless the wait fails.
    InFlight,
    /// A wait for its result returned a verified result: the transition executed, and the
    /// caller of that wait was given what it changed.
    Executed,
}

struct Entry {
    /// Sends and waits of this transition that are running.
    running: usize,
    executed: bool,
}

#[derive(Default)]
struct Record {
    entries: HashMap<[u8; 32], Entry>,
    /// The ids in `entries`, in the order they were first recorded.
    order: VecDeque<[u8; 32]>,
}

/// The transitions an SDK and its clones sent, by id (the SHA-256 of the bytes a block holds).
///
/// A transition is in the record only while a send or a wait of it runs, and after a wait
/// returned its verified result. One whose wait failed, timed out or was dropped, and one that
/// was sent without a wait, leaves the record: this client never learned what became of it, so
/// to this client it is news like anyone else's. Nothing is written to disk, so a restart starts
/// empty.
#[derive(Default)]
pub(crate) struct OwnSubmissions {
    record: Mutex<Record>,
}

impl OwnSubmissions {
    fn record(&self) -> MutexGuard<'_, Record> {
        // The record is plain data, valid after any panic that left the lock.
        self.record.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Record that a send or a wait of the transition `id` runs, until the returned guard is
    /// dropped or says that the transition executed.
    pub(crate) fn running(self: &Arc<Self>, id: [u8; 32]) -> Running {
        let mut record = self.record();
        if let Some(entry) = record.entries.get_mut(&id) {
            entry.running += 1;
        } else {
            if record.order.len() >= MAX_OWN_SUBMISSIONS {
                if let Some(oldest) = record.order.pop_front() {
                    record.entries.remove(&oldest);
                }
            }
            record.order.push_back(id);
            record.entries.insert(
                id,
                Entry {
                    running: 1,
                    executed: false,
                },
            );
        }
        Running {
            submissions: Arc::clone(self),
            id,
            executed: false,
        }
    }

    pub(crate) fn get(&self, id: &[u8; 32]) -> Option<OwnSubmission> {
        self.record().entries.get(id).map(|entry| {
            if entry.executed {
                OwnSubmission::Executed
            } else {
                OwnSubmission::InFlight
            }
        })
    }

    fn finished(&self, id: &[u8; 32], executed: bool) {
        let mut record = self.record();
        // An entry forgotten meanwhile, to make room, stays forgotten.
        let Some(entry) = record.entries.get_mut(id) else {
            return;
        };
        entry.running = entry.running.saturating_sub(1);
        entry.executed |= executed;
        if entry.running == 0 && !entry.executed {
            record.entries.remove(id);
            record.order.retain(|recorded| recorded != id);
        }
    }
}

/// A send or a wait of one transition that runs. Dropped without [`Self::executed`], it says
/// the outcome was not learned here: an error, a timeout, or a caller that stopped waiting.
///
/// Only the SDK makes one, when it sends or waits; with the `mocks` feature a test can too
/// ([`Sdk::mock_own_submission`](crate::Sdk::mock_own_submission)).
pub struct Running {
    submissions: Arc<OwnSubmissions>,
    id: [u8; 32],
    executed: bool,
}

impl Running {
    /// The wait returned a verified result.
    pub fn executed(mut self) {
        self.executed = true;
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.submissions.finished(&self.id, self.executed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u16) -> [u8; 32] {
        let mut id = [0u8; 32];
        id[..2].copy_from_slice(&n.to_be_bytes());
        id
    }

    #[test]
    fn should_know_a_transition_as_in_flight_while_it_is_sent_or_waited_for() {
        let own = Arc::new(OwnSubmissions::default());
        assert_eq!(own.get(&id(1)), None);

        let sending = own.running(id(1));
        assert_eq!(own.get(&id(1)), Some(OwnSubmission::InFlight));
        let waiting = own.running(id(1));
        drop(sending);
        assert_eq!(
            own.get(&id(1)),
            Some(OwnSubmission::InFlight),
            "the wait still runs"
        );
        waiting.executed();
        assert_eq!(own.get(&id(1)), Some(OwnSubmission::Executed));
        assert_eq!(own.get(&id(2)), None);
    }

    #[test]
    fn should_forget_a_transition_whose_outcome_was_never_learned() {
        let own = Arc::new(OwnSubmissions::default());

        drop(own.running(id(1)));
        assert_eq!(own.get(&id(1)), None, "sent, and nobody waited");

        let sending = own.running(id(2));
        let waiting = own.running(id(2));
        drop(sending);
        drop(waiting);
        assert_eq!(own.get(&id(2)), None, "the wait failed or was dropped");
        assert!(own.record().order.is_empty());
    }

    #[test]
    fn should_keep_an_executed_transition_when_another_wait_of_it_fails() {
        let own = Arc::new(OwnSubmissions::default());
        let first = own.running(id(1));
        let second = own.running(id(1));
        first.executed();
        drop(second);
        assert_eq!(own.get(&id(1)), Some(OwnSubmission::Executed));

        drop(own.running(id(1)));
        assert_eq!(own.get(&id(1)), Some(OwnSubmission::Executed));
    }

    /// The record is freed with the SDK that holds it, whatever became of its transitions.
    #[test]
    fn should_not_keep_the_record_alive_once_a_send_or_wait_ended() {
        let own = Arc::new(OwnSubmissions::default());
        own.running(id(1)).executed();
        drop(own.running(id(2)));
        assert_eq!(Arc::strong_count(&own), 1);
    }

    #[test]
    fn should_hold_a_bounded_number_and_forget_the_oldest_first() {
        let own = Arc::new(OwnSubmissions::default());
        let oldest = own.running(id(0));
        for n in 1..=MAX_OWN_SUBMISSIONS as u16 {
            own.running(id(n)).executed();
        }
        assert_eq!(own.record().entries.len(), MAX_OWN_SUBMISSIONS);
        assert_eq!(own.record().order.len(), MAX_OWN_SUBMISSIONS);
        assert_eq!(own.get(&id(0)), None, "forgotten to make room");
        assert_eq!(own.get(&id(1)), Some(OwnSubmission::Executed));

        // The guard of a forgotten transition changes nothing, and does not bring it back.
        oldest.executed();
        assert_eq!(own.get(&id(0)), None);
        assert_eq!(own.record().entries.len(), MAX_OWN_SUBMISSIONS);
    }
}
