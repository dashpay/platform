//! The peers a node knows, and which of them it connects to.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use platform_consensus::proto::p2p as pb;
use platform_consensus::Time;
use rand::seq::SliceRandom;
use rand::Rng;

use crate::address::NodeAddress;
use crate::identity::NodeId;

/// The score of peers whose place is kept for them.
const RESERVED: i64 = i16::MAX as i64;

/// Which peers a node wants, and how many.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerSettings {
    /// The peers to stay connected to.
    pub persistent: Vec<NodeAddress>,
    /// Peers to begin with.
    pub bootstrap: Vec<NodeAddress>,
    /// The peers not to tell others about.
    pub private: BTreeSet<NodeId>,
    /// Where others reach this node, to tell them.
    pub own_address: Option<NodeAddress>,
    /// The most connections.
    pub max_connected: usize,
    /// The most connections this node starts.
    pub max_outgoing: usize,
    /// How many more there can be while better peers take the place of others.
    pub max_extra: usize,
}

impl Default for PeerSettings {
    fn default() -> Self {
        Self {
            persistent: Vec::new(),
            bootstrap: Vec::new(),
            private: BTreeSet::new(),
            own_address: None,
            max_connected: 64,
            max_outgoing: 12,
            max_extra: 4,
        }
    }
}

/// How many addresses of a peer to take from others.
const MAX_ADDRESSES: usize = 8;
const RETRY_STEP: i64 = 250;
const RETRY_JITTER: i64 = 5_000;
const MAX_RETRY: i64 = 30 * 60_000;
const MAX_RETRY_RESERVED: i64 = 5 * 60_000;
/// The rest after a connection ended, before the next try.
const COOLDOWN: i64 = 2_000;
/// A connection that ends sooner was of little use. A seed has few places and hangs up when they are
/// taken, so a node that has other peers leaves it to those that need it.
const BRIEF: i64 = 10_000;
const MAX_BRIEF: i64 = 10;

/// How a connection came about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// The peer called.
    Incoming,
    /// This node called.
    Outgoing,
}

/// The tries to reach an address. The times are in milliseconds.
#[derive(Debug, Clone, Default)]
struct Tries {
    failures: u32,
    last_failure: Option<i64>,
    last_success: Option<i64>,
    /// When to try again.
    next: i64,
}

#[derive(Debug, Clone, Default)]
struct Known {
    addresses: BTreeMap<NodeAddress, Tries>,
    score: i64,
    is_persistent: bool,
    /// Whether the peer is one of the validators this node has to reach.
    is_protected: bool,
    /// Whether this node needs the peer for now.
    is_on_demand: bool,
    /// Whether the peer turned out to be of no use. It can still call.
    is_unfit: bool,
    pro_tx_hash: Vec<u8>,
    last_connected: Option<i64>,
    /// How many connections in a row were brief.
    brief: i64,
    rests_until: i64,
}

impl Known {
    fn is_reserved(&self) -> bool {
        self.is_persistent || self.is_protected || self.is_on_demand
    }

    fn rank(&self) -> i64 {
        if self.is_reserved() {
            return RESERVED;
        }
        let failures: i64 = self
            .addresses
            .values()
            .map(|tries| i64::from(tries.failures))
            .sum();
        (self.score.min(RESERVED - 1) - failures).max(i64::from(i16::MIN))
    }
}

/// What the dialer does next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Dial {
    /// It calls this address.
    Now(NodeAddress),
    /// It waits this long, or until something changes.
    Later(Option<Duration>),
}

/// Why a connection cannot be kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// A node called itself.
    #[error("this is the node itself")]
    Oneself,
    /// There is a connection to the peer.
    #[error("the peer is connected already")]
    Connected,
    /// There is no place left.
    #[error("there are too many peers")]
    Full,
}

/// The address book, with the connections there are. A time is in milliseconds.
pub(crate) struct Peers {
    own: NodeId,
    settings: PeerSettings,
    known: BTreeMap<NodeId, Known>,
    connected: BTreeMap<NodeId, Direction>,
    dialing: BTreeSet<NodeId>,
}

impl Peers {
    pub(crate) fn new(own: NodeId, settings: PeerSettings) -> Self {
        let mut peers = Self {
            own,
            known: BTreeMap::new(),
            connected: BTreeMap::new(),
            dialing: BTreeSet::new(),
            settings,
        };
        for address in peers.settings.bootstrap.clone() {
            peers.trust(address);
        }
        for address in peers.settings.persistent.clone() {
            let id = address.id;
            peers.trust(address);
            if let Some(known) = peers.known.get_mut(&id) {
                known.is_persistent = true;
            }
        }
        peers
    }

    fn capacity(&self) -> usize {
        self.settings.max_extra + 4 * self.settings.max_connected
    }

    /// How much of the address book is used.
    pub(crate) fn fullness(&self) -> f64 {
        self.known.len() as f64 / self.capacity().max(1) as f64
    }

    /// Adds an address that a peer told. Gives whether it is new.
    pub(crate) fn add(&mut self, address: NodeAddress) -> bool {
        let known = self.known.get(&address.id);
        let is_full = known.is_some_and(|known| known.addresses.len() >= MAX_ADDRESSES);
        !is_full && self.trust(address)
    }

    /// Adds an address from the settings or of a validator. Gives whether it is new.
    fn trust(&mut self, address: NodeAddress) -> bool {
        if address.id == self.own {
            return false;
        }
        let known = self.known.entry(address.id).or_default();
        if known.is_unfit || known.addresses.contains_key(&address) {
            return false;
        }
        known.addresses.insert(address, Tries::default());
        self.forget_worst();
        true
    }

    fn forget_worst(&mut self) {
        while self.known.len() > self.capacity() {
            let worst = self
                .known
                .iter()
                .filter(|(id, known)| {
                    !known.is_reserved()
                        && !self.connected.contains_key(id)
                        && !self.dialing.contains(id)
                })
                .min_by_key(|(_, known)| known.rank())
                .map(|(id, _)| *id);
            let Some(worst) = worst else { return };
            self.known.remove(&worst);
        }
    }

    /// Keeps a place for these peers, and for no others but the persistent ones.
    pub(crate) fn protect(&mut self, addresses: &[NodeAddress]) {
        for known in self.known.values_mut() {
            known.is_protected = false;
        }
        for address in addresses {
            self.trust(address.clone());
            if let Some(known) = self.known.get_mut(&address.id) {
                known.is_protected = true;
                known.brief = 0;
                known.rests_until = 0;
            }
        }
    }

    /// Keeps a place for one more peer for now. Gives the one that has no place any more, when
    /// this node called it for nothing else.
    pub(crate) fn call_on_demand(&mut self, address: Option<&NodeAddress>) -> Option<NodeId> {
        let id = address.map(|address| address.id);
        let mut left = None;
        for (known_id, known) in &mut self.known {
            if known.is_on_demand && Some(*known_id) != id {
                known.is_on_demand = false;
                let is_ours = self.connected.get(known_id) == Some(&Direction::Outgoing);
                left = left.or((is_ours && !known.is_reserved()).then_some(*known_id));
            }
        }
        if let Some(address) = address {
            self.trust(address.clone());
            if let Some(known) = self.known.get_mut(&address.id) {
                known.is_on_demand = true;
                known.brief = 0;
                known.rests_until = 0;
            }
        }
        left
    }

    fn outgoing(&self) -> usize {
        let connected = self
            .connected
            .values()
            .filter(|direction| **direction == Direction::Outgoing);
        connected.count() + self.dialing.len()
    }

    /// The connected peer to give up for a better one.
    fn worst_connected(&self, than: i64, only: Option<Direction>) -> Option<NodeId> {
        self.connected
            .iter()
            .filter(|(_, direction)| only.is_none_or(|only| only == **direction))
            .filter_map(|(id, _)| Some((self.known.get(id)?.rank(), *id)))
            .filter(|(rank, _)| *rank < than)
            .min()
            .map(|(_, id)| id)
    }

    /// The next address to call. It counts as being called from now on.
    pub(crate) fn next_dial(&mut self, now: i64) -> Dial {
        let PeerSettings {
            max_connected,
            max_outgoing,
            max_extra,
            ..
        } = self.settings;
        let total = self.connected.len() + self.dialing.len();
        let outgoing = self.outgoing();
        if total >= max_connected + max_extra || outgoing >= max_outgoing + max_extra {
            return Dial::Later(None);
        }
        let is_full = total >= max_connected || outgoing >= max_outgoing;
        let mut candidates: Vec<_> = self
            .known
            .iter()
            .filter(|(id, known)| {
                !self.connected.contains_key(id)
                    && !self.dialing.contains(id)
                    && !known.is_unfit
                    && (!is_full || known.is_reserved())
            })
            .collect();
        // Equals take turns by chance, so that not all nodes call the same few.
        candidates.shuffle(&mut rand::thread_rng());
        candidates.sort_by_key(|(_, known)| -known.rank());
        let mut wait = None;
        for (id, known) in candidates {
            let only = (outgoing >= max_outgoing).then_some(Direction::Outgoing);
            if is_full && self.worst_connected(known.rank(), only).is_none() {
                break;
            }
            for (address, tries) in &known.addresses {
                let ready = tries.next.max(known.rests_until);
                if ready <= now {
                    let (id, address) = (*id, address.clone());
                    self.dialing.insert(id);
                    return Dial::Now(address);
                }
                wait = Some(wait.map_or(ready, |wait: i64| wait.min(ready)));
            }
        }
        Dial::Later(wait.map(|ready| Duration::from_millis(ready.abs_diff(now))))
    }

    /// Counts a call that led to nothing.
    pub(crate) fn dial_failed(&mut self, address: &NodeAddress, now: i64) {
        self.dialing.remove(&address.id);
        let Some(known) = self.known.get_mut(&address.id) else {
            return;
        };
        let limit = if known.is_reserved() {
            MAX_RETRY_RESERVED
        } else {
            MAX_RETRY
        };
        if let Some(tries) = known.addresses.get_mut(address) {
            tries.failures = tries.failures.saturating_add(1);
            tries.last_failure = Some(now);
            let delay = RETRY_STEP * i64::from(tries.failures)
                + rand::thread_rng().gen_range(0..RETRY_JITTER);
            tries.next = now + delay.min(limit);
        }
    }

    /// Takes a peer in. `address` is where this node called it. Gives the peer that has to go
    /// for it, if any.
    pub(crate) fn connected(
        &mut self,
        id: NodeId,
        address: Option<&NodeAddress>,
        pro_tx_hash: &[u8],
        now: i64,
    ) -> Result<Option<NodeId>, Refusal> {
        self.dialing.remove(&id);
        if id == self.own {
            return Err(Refusal::Oneself);
        }
        if self.connected.contains_key(&id) {
            return Err(Refusal::Connected);
        }
        let direction = match address {
            Some(_) => Direction::Outgoing,
            None => Direction::Incoming,
        };
        let rank = self.known.get(&id).map_or(0, Known::rank);
        let mut leaves = None;
        if self.connected.len() >= self.settings.max_connected {
            leaves = self.worst_connected(rank, None);
            let is_over =
                self.connected.len() >= self.settings.max_connected + self.settings.max_extra;
            if leaves.is_none() || is_over {
                return Err(Refusal::Full);
            }
        } else if direction == Direction::Outgoing && self.outgoing() >= self.settings.max_outgoing
        {
            leaves = self.worst_connected(rank, Some(direction));
            if leaves.is_none() {
                return Err(Refusal::Full);
            }
        }
        let known = self.known.entry(id).or_default();
        known.is_unfit = false;
        known.last_connected = Some(now);
        known.pro_tx_hash = pro_tx_hash.to_vec();
        match address {
            Some(address) => {
                if let Some(tries) = known.addresses.get_mut(address) {
                    *tries = Tries {
                        last_success: Some(now),
                        ..Tries::default()
                    };
                }
            }
            // The peer is there, so it is worth calling again.
            None => known.addresses.values_mut().for_each(|tries| {
                tries.failures = 0;
                tries.next = 0;
            }),
        }
        self.connected.insert(id, direction);
        self.forget_worst();
        Ok(leaves)
    }

    /// Counts a connection that ended.
    pub(crate) fn disconnected(&mut self, id: NodeId, now: i64) {
        self.connected.remove(&id);
        let is_alone = self.connected.is_empty();
        if let Some(known) = self.known.get_mut(&id) {
            let is_brief = known
                .last_connected
                .is_some_and(|start| (0..BRIEF).contains(&(now - start)));
            known.brief = match is_brief {
                true => (known.brief + 1).min(MAX_BRIEF),
                false => 0,
            };
            let pauses = match is_alone || known.is_reserved() {
                true => 1,
                false => 1 + known.brief,
            };
            known.rests_until = now + COOLDOWN * pauses;
        }
    }

    /// Does not call a peer again.
    pub(crate) fn give_up(&mut self, id: NodeId) {
        if let Some(known) = self.known.get_mut(&id) {
            known.is_unfit = true;
        }
    }

    /// Thinks better or worse of a peer.
    pub(crate) fn rate(&mut self, id: NodeId, change: i64) {
        if let Some(known) = self.known.get_mut(&id) {
            if change > 0 || !known.is_reserved() {
                known.score = (known.score + change).clamp(i64::from(i16::MIN), RESERVED - 1);
            }
        }
    }

    /// Whether all places are taken, so that a peer that errs loses its own.
    pub(crate) fn is_full(&self) -> bool {
        self.connected.len() >= self.settings.max_connected
    }

    pub(crate) fn is_reserved(&self, id: NodeId) -> bool {
        self.known.get(&id).is_some_and(Known::is_reserved)
    }

    /// Up to `limit` addresses to tell a peer about, mostly of those thought best of.
    pub(crate) fn advertise(&self, to: NodeId, limit: usize) -> Vec<NodeAddress> {
        let mut known: Vec<_> = self
            .known
            .iter()
            .filter(|(id, _)| **id != to && !self.settings.private.contains(id))
            .collect();
        let random = &mut rand::thread_rng();
        known.shuffle(random);
        known.sort_by_key(|(_, known)| -known.rank());
        let own = self.settings.own_address.iter().cloned();
        let (mut chosen, mut left): (Vec<_>, Vec<_>) = known
            .iter()
            .flat_map(|(_, known)| known.addresses.keys().cloned())
            .enumerate()
            // The later in the ranks, the less likely.
            .partition(|(place, _)| random.gen_range(0..limit.max(1) * 2) >= *place / 2);
        left.shuffle(random);
        chosen.extend(left);
        own.chain(chosen.into_iter().map(|(_, address)| address))
            .take(limit)
            .collect()
    }

    /// The addresses of a peer.
    pub(crate) fn addresses(&self) -> impl Iterator<Item = &NodeAddress> {
        self.known.values().flat_map(|known| known.addresses.keys())
    }

    /// The address book as Tenderdash writes it.
    pub(crate) fn export(&self) -> Vec<pb::PeerInfo> {
        let time = |time: Option<i64>| time.map(|time| Time(i128::from(time) * 1_000_000).into());
        self.known
            .iter()
            .map(|(id, known)| pb::PeerInfo {
                id: id.to_string(),
                address_info: known
                    .addresses
                    .iter()
                    .map(|(address, tries)| pb::PeerAddressInfo {
                        address: address.to_string(),
                        last_dial_success: time(tries.last_success),
                        last_dial_failure: time(tries.last_failure),
                        dial_failures: tries.failures,
                    })
                    .collect(),
                last_connected: time(known.last_connected),
                inactive: known.is_unfit,
                pro_tx_hash: known.pro_tx_hash.clone(),
            })
            .collect()
    }

    /// Adds the peers of an address book.
    pub(crate) fn import(&mut self, book: &[pb::PeerInfo]) {
        for info in book {
            for address in &info.address_info {
                if let Ok(parsed) = address.address.parse::<NodeAddress>() {
                    if self.add(parsed.clone()) {
                        if let Some(tries) = self
                            .known
                            .get_mut(&parsed.id)
                            .and_then(|known| known.addresses.get_mut(&parsed))
                        {
                            tries.failures = address.dial_failures;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(number: u8) -> NodeAddress {
        NodeAddress {
            id: NodeId([number; 20]),
            host: format!("10.0.0.{number}"),
            port: 26656,
        }
    }

    fn peers(settings: PeerSettings) -> Peers {
        Peers::new(NodeId([0; 20]), settings)
    }

    #[test]
    fn should_call_known_peers_until_there_are_enough() {
        let mut peers = peers(PeerSettings {
            max_connected: 4,
            max_outgoing: 2,
            max_extra: 1,
            bootstrap: (1..=5).map(address).collect(),
            ..PeerSettings::default()
        });
        for _ in 0..2 {
            let Dial::Now(address) = peers.next_dial(0) else {
                panic!("there is a peer to call");
            };
            assert_eq!(
                peers.connected(address.id, Some(&address), &[], 0),
                Ok(None)
            );
        }
        assert_eq!(peers.next_dial(0), Dial::Later(None));

        // A place is kept for a validator, for which another has to go.
        peers.protect(&[address(9)]);
        assert_eq!(peers.next_dial(0), Dial::Now(address(9)));
        let leaves = peers.connected(address(9).id, Some(&address(9)), &[], 0);
        assert!(matches!(leaves, Ok(Some(_))), "{leaves:?}");
    }

    #[test]
    fn should_take_few_addresses_of_a_peer_from_others() {
        let mut peers = peers(PeerSettings::default());
        let other = |port| NodeAddress { port, ..address(1) };
        let taken = (1..=100).filter(|port| peers.add(other(*port)));
        assert_eq!(taken.count(), MAX_ADDRESSES);
        // The one of a validator still finds room.
        peers.protect(&[other(200)]);
        assert!(peers.known[&address(1).id]
            .addresses
            .contains_key(&other(200)));
    }

    #[test]
    fn should_wait_longer_after_each_failed_call() {
        let mut peers = peers(PeerSettings {
            persistent: vec![address(1)],
            ..PeerSettings::default()
        });
        let mut now = 0;
        for failures in 1..50 {
            assert_eq!(peers.next_dial(now), Dial::Now(address(1)));
            peers.dial_failed(&address(1), now);
            let Dial::Later(Some(wait)) = peers.next_dial(now) else {
                panic!("the call comes later");
            };
            let wait = wait.as_millis() as i64;
            assert!((RETRY_STEP * failures..RETRY_STEP * failures + RETRY_JITTER).contains(&wait));
            now += wait;
        }
    }

    #[test]
    fn should_leave_a_seed_that_hangs_up_to_others() {
        let mut peers = peers(PeerSettings {
            bootstrap: vec![address(1)],
            ..PeerSettings::default()
        });
        let mut now = 0;
        let mut visit = |peers: &mut Peers| {
            assert_eq!(peers.next_dial(now), Dial::Now(address(1)));
            let connected = peers.connected(address(1).id, Some(&address(1)), &[], now);
            assert_eq!(connected, Ok(None));
            peers.disconnected(address(1).id, now + 1);
            let Dial::Later(Some(wait)) = peers.next_dial(now + 1) else {
                panic!("the call comes later");
            };
            now += 1 + wait.as_millis() as i64;
            wait.as_millis() as i64
        };
        // Without other peers it needs the seed.
        assert_eq!([visit(&mut peers), visit(&mut peers)], [COOLDOWN; 2]);
        assert_eq!(peers.connected(address(2).id, None, &[], 0), Ok(None));
        assert_eq!(visit(&mut peers), 4 * COOLDOWN);
        assert_eq!(visit(&mut peers), 5 * COOLDOWN);
    }

    #[test]
    fn should_refuse_connections_beyond_its_limits() {
        let mut peers = peers(PeerSettings {
            max_connected: 2,
            max_extra: 1,
            persistent: vec![address(8)],
            ..PeerSettings::default()
        });
        assert_eq!(
            peers.connected(NodeId([0; 20]), None, &[], 0),
            Err(Refusal::Oneself)
        );
        assert_eq!(peers.connected(address(1).id, None, &[], 0), Ok(None));
        assert_eq!(
            peers.connected(address(1).id, None, &[], 0),
            Err(Refusal::Connected)
        );
        assert_eq!(peers.connected(address(2).id, None, &[], 0), Ok(None));
        assert_eq!(
            peers.connected(address(3).id, None, &[], 0),
            Err(Refusal::Full)
        );
        peers.rate(address(2).id, -1);
        assert_eq!(
            peers.connected(address(8).id, None, &[], 0),
            Ok(Some(address(2).id))
        );
        peers.disconnected(address(2).id, 0);
        assert!(peers.is_full() && peers.is_reserved(address(8).id));
    }

    #[test]
    fn should_tell_peers_about_others_but_not_the_private_ones() {
        let peers = peers(PeerSettings {
            bootstrap: (1..=9).map(address).collect(),
            private: [address(3).id].into(),
            own_address: Some(address(0)),
            ..PeerSettings::default()
        });
        let told = peers.advertise(address(1).id, 100);
        assert_eq!(told.len(), 8);
        assert_eq!(told[0], address(0));
        assert!(!told.contains(&address(1)) && !told.contains(&address(3)));
        assert_eq!(peers.advertise(address(1).id, 5).len(), 5);
    }

    #[test]
    fn should_keep_its_address_book() {
        let mut one = peers(PeerSettings {
            bootstrap: vec![address(1), address(2)],
            ..PeerSettings::default()
        });
        assert!(matches!(one.next_dial(0), Dial::Now(_)));
        one.dial_failed(&address(1), 5);
        let mut other = peers(PeerSettings::default());
        other.import(&one.export());
        assert_eq!(other.addresses().count(), 2);
        assert_eq!(other.known[&address(1).id].rank(), -1);
    }
}
