//! Puts the packets of a peer together to messages, within the memory that all peers share.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use platform_consensus::proto::p2p::PacketMsg;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use crate::connection::{Channel, ConnectionSettings};
use crate::secret::{broken, ConnectionError};

/// What each connection has to itself for the channels of small messages, so that they go on when
/// the shared memory is used up.
const OWN_MEMORY: usize = 2 << 20;
const SMALL_MESSAGE: usize = OWN_MEMORY / 2;

/// The memory that the messages of all peers share while they arrive and wait.
#[derive(Debug, Clone)]
pub(crate) struct SharedMemory(Option<Arc<Semaphore>>);

/// A piece of the shared memory. It goes back when this goes.
#[derive(Debug, Default)]
pub(crate) struct Loan(Option<OwnedSemaphorePermit>);

impl SharedMemory {
    /// This many bytes, or no limit for 0.
    pub(crate) fn new(bytes: usize) -> Self {
        let bytes = bytes.min(Semaphore::MAX_PERMITS);
        Self((bytes > 0).then(|| Arc::new(Semaphore::new(bytes))))
    }

    /// Adds to a loan. Gives `false` when there is not enough left.
    fn lend(&self, bytes: usize, loan: &mut Loan) -> bool {
        let Some(memory) = &self.0 else { return true };
        let Ok(bytes) = u32::try_from(bytes) else {
            return false;
        };
        let Ok(more) = memory.clone().try_acquire_many_owned(bytes) else {
            return false;
        };
        match &mut loan.0 {
            Some(loan) => loan.merge(more),
            None => loan.0 = Some(more),
        }
        true
    }
}

/// A message that is not complete yet.
#[derive(Default)]
struct Incomplete {
    bytes: Vec<u8>,
    /// The bytes so far, of which some may be dropped.
    size: usize,
    /// What it takes of the connection's own memory.
    own: usize,
    loan: Loan,
    /// When it has to be complete, once it takes shared memory.
    deadline: Option<Instant>,
    is_dropped: bool,
}

impl Incomplete {
    /// Makes room for the bytes so far, in the connection's own memory if there is some left.
    /// Gives `false` when there is no memory.
    fn make_room(
        &mut self,
        limit: usize,
        own_left: &mut usize,
        memory: &SharedMemory,
        deadline: Instant,
    ) -> bool {
        let capacity = self.bytes.capacity();
        let missing = self.size.saturating_sub(capacity);
        if missing == 0 {
            return true;
        }
        // It grows as a vector does, but what it grows by is asked for first.
        let more = missing.max(capacity).min(limit);
        if limit <= SMALL_MESSAGE && more <= *own_left {
            *own_left -= more;
            self.own += more;
        } else if memory.lend(more, &mut self.loan) {
            self.deadline.get_or_insert(deadline);
        } else {
            return false;
        }
        self.bytes.reserve_exact(capacity + more - self.bytes.len());
        true
    }
}

/// The messages that a peer is sending, at most one a channel.
pub(crate) struct Assembly {
    /// The channels this node speaks on, with their largest messages.
    channels: BTreeMap<u8, (usize, Incomplete)>,
    own_left: usize,
    memory: SharedMemory,
    receive_rate: u64,
    silence: Duration,
}

impl Assembly {
    pub(crate) fn new<'a>(
        channels: impl Iterator<Item = &'a Channel>,
        memory: SharedMemory,
        settings: &ConnectionSettings,
    ) -> Self {
        Self {
            channels: channels
                .map(|channel| (channel.id, (channel.max_message, Incomplete::default())))
                .collect(),
            own_left: OWN_MEMORY,
            memory,
            receive_rate: settings.receive_rate.max(1),
            silence: settings.silence,
        }
    }

    /// Adds a packet. Gives the message that it completes, with its channel. A message for which
    /// there is no memory is left out, and the ones after it can come again.
    pub(crate) fn add(
        &mut self,
        packet: PacketMsg,
    ) -> Result<Option<(u8, Vec<u8>, Loan)>, ConnectionError> {
        let now = Instant::now();
        let is_late = |(_, message): &(usize, Incomplete)| {
            message.deadline.is_some_and(|deadline| deadline < now)
        };
        if self.channels.values().any(is_late) {
            return Err(broken("a large message takes too long"));
        }
        let found = u8::try_from(packet.channel_id)
            .ok()
            .and_then(|id| Some((id, self.channels.get_mut(&id)?)));
        let Some((id, (limit, message))) = found else {
            return Err(broken(format!("an unknown channel, {}", packet.channel_id)));
        };
        message.size += packet.data.len();
        if message.size > *limit {
            return Err(broken("a message is longer than its channel allows"));
        }
        let time = Duration::from_secs(*limit as u64 / self.receive_rate + 1);
        let deadline = now + self.silence + time;
        if !message.is_dropped
            && !message.make_room(*limit, &mut self.own_left, &self.memory, deadline)
        {
            message.is_dropped = true;
            message.bytes = Vec::new();
            message.loan = Loan::default();
        }
        if !message.is_dropped {
            message.bytes.extend_from_slice(&packet.data);
        }
        if !packet.eof {
            return Ok(None);
        }
        let message = std::mem::take(message);
        self.own_left += message.own;
        Ok((!message.is_dropped).then_some((id, message.bytes, message.loan)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMALL: u8 = 1;
    const LARGE: u8 = 2;

    fn assembly(memory: &SharedMemory) -> Assembly {
        let channel = |id, max_message| Channel {
            id,
            priority: 1,
            send_capacity: 1,
            max_message,
        };
        let channels = [channel(SMALL, 1 << 20), channel(LARGE, 100 << 20)];
        let settings = ConnectionSettings::default();
        Assembly::new(channels.iter(), memory.clone(), &settings)
    }

    fn packet(channel: u8, size: usize, eof: bool) -> PacketMsg {
        PacketMsg {
            channel_id: channel.into(),
            eof,
            data: vec![channel; size],
        }
    }

    #[tokio::test]
    async fn should_not_hold_up_small_messages_for_a_large_one() {
        let mut assembly = assembly(&SharedMemory::new(100 << 20));
        let add = |assembly: &mut Assembly, packet| assembly.add(packet).expect("no damage");
        assert!(add(&mut assembly, packet(LARGE, 1000, false)).is_none());
        let (channel, message, _) =
            add(&mut assembly, packet(SMALL, 10, true)).expect("it is whole");
        assert_eq!((channel, message.len()), (SMALL, 10));
        let (channel, message, _) =
            add(&mut assembly, packet(LARGE, 1000, true)).expect("it is whole");
        assert_eq!((channel, message.len()), (LARGE, 2000));
    }

    /// Sends a message in packets of 64 KiB. Gives whether it came through.
    fn send(assembly: &mut Assembly, channel: u8, size: usize) -> Option<Loan> {
        let mut left = size;
        loop {
            let part = left.min(1 << 16);
            left -= part;
            let added = assembly.add(packet(channel, part, left == 0));
            let added = added.expect("the peer does nothing wrong");
            if left == 0 {
                return added.map(|(id, bytes, loan)| {
                    assert_eq!((id, bytes.len()), (channel, size));
                    loan
                });
            }
        }
    }

    #[tokio::test]
    async fn should_let_messages_through_that_are_as_large_as_their_channel_allows() {
        let memory = SharedMemory::new(256 << 20);
        let mut assembly = assembly(&memory);
        assert!(send(&mut assembly, LARGE, 100 << 20).is_some());
        assert!(send(&mut assembly, SMALL, 1 << 20).is_some());
        let error = assembly.add(packet(SMALL, (1 << 20) + 1, false));
        assert!(matches!(error, Err(ConnectionError::Broken(_))));
    }

    #[tokio::test]
    async fn should_leave_out_large_messages_while_the_memory_is_used_up() {
        let memory = SharedMemory::new(10 << 20);
        let (mut one, mut other) = (assembly(&memory), assembly(&memory));
        let loan = send(&mut one, LARGE, 5 << 20).expect("there is room");
        assert!(send(&mut other, LARGE, 9 << 20).is_none());
        // Small ones have memory of their own.
        assert!(send(&mut other, SMALL, 1 << 20).is_some());
        drop(loan);
        assert!(send(&mut other, LARGE, 5 << 20).is_some());
        let left = memory.0.as_ref().map(|memory| memory.available_permits());
        assert_eq!(left, Some(10 << 20), "all of it came back");
    }

    #[tokio::test(start_paused = true)]
    async fn should_not_wait_for_ever_for_the_rest_of_a_large_message() {
        let memory = SharedMemory::new(0);
        let mut slow = assembly(&memory);
        assert!(matches!(slow.add(packet(LARGE, 10, false)), Ok(None)));
        tokio::time::advance(Duration::from_secs(60)).await;
        assert!(matches!(slow.add(packet(SMALL, 10, true)), Ok(Some(_))));
        tokio::time::advance(Duration::from_secs(120)).await;
        assert!(slow.add(packet(SMALL, 10, true)).is_err());
    }
}
