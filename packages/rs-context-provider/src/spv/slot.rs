use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use arc_swap::ArcSwapOption;
use dpp::dashcore::Network;

use crate::ContextProviderError;

/// How far a published SPV client has synced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpvReadiness {
    /// No usable list yet.
    NotReady,
    /// Synced to a tip whose time is out of range. Held keys are usable,
    /// but the client may lack newer quorums.
    TipStale,
    /// Synced to a current tip.
    Ready,
}

/// The result of a quorum lookup on one SPV client.
#[derive(Debug)]
pub enum SpvQuorumRead {
    /// The client has no usable list. Says nothing about the quorum.
    NotReady,
    /// The client was synced when it was asked.
    Answered {
        /// Its tip time is out of range, so it may lack newer quorums.
        tip_is_stale: bool,
        /// The SPV-verified key, or why this client cannot give it.
        key: Result<[u8; 48], ContextProviderError>,
    },
}

/// The quorum keys of an SPV client, as [`SpvSourceLease::publish`] serves them.
///
/// Implementations must serve only SPV-verified keys. The slot does not track
/// changes to how they verify them.
pub trait SpvQuorumReader: Send + Sync {
    /// The network whose quorums it serves. `None` makes no claim.
    fn network(&self) -> Option<Network>;

    /// How far the client has synced now, for choosing and reporting a source.
    /// Never judge a [`Self::read_quorum_key`] result by it: the client can be
    /// replaced between the two calls.
    fn readiness(&self) -> Result<SpvReadiness, ContextProviderError>;

    /// Check that the client is synced and read the key from that same client,
    /// so a client stopped and started meanwhile cannot answer for it.
    ///
    /// An outer `Err` means the client could not be asked at all. Return
    /// [`SpvQuorumRead::NotReady`] when the client has no usable list.
    ///
    /// Set the `key` in [`SpvQuorumRead::Answered`] to the appropriate error
    /// when the lookup fails.
    ///
    /// - [`ContextProviderError::QuorumHistoryNotCovered`] for missing local history.
    /// - [`ContextProviderError::Generic`] for a quorum the client does not hold,
    ///   or holds as invalid.
    /// - [`ContextProviderError::QuorumSourceUnavailable`] for an unavailable source
    ///   or a key that has yet to be verified.
    /// - [`ContextProviderError::InvalidQuorum`] for a disallowed quorum type.
    ///
    /// Callers use these distinctions to decide whether a failed lookup counts
    /// against the node that supplied the proof.
    fn read_quorum_key(
        &self,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        core_chain_locked_height: u32,
    ) -> Result<SpvQuorumRead, ContextProviderError>;
}

/// By default Auto can still use verified keys held at a stale tip.
pub(crate) const AUTO_SERVES_STALE_TIP: bool = true;
/// Strict SPV defaults to waiting for a current tip before serving keys.
pub(crate) const STRICT_SERVES_STALE_TIP: bool = false;

/// A usable SPV client's answer to one lookup.
pub(crate) struct UsableRead {
    pub(crate) tip_is_stale: bool,
    pub(crate) key: Result<[u8; 48], ContextProviderError>,
}

/// One lease's hold on the slot; `source` is set once the holder publishes.
struct SlotClaim {
    lease_id: u64,
    source: Option<Arc<dyn SpvQuorumReader>>,
}

/// The slot an SPV client publishes its quorum keys into.
///
/// Only one lease holds the slot at a time, so two SPV clients can never both
/// answer for the same SDK.
pub struct SpvSourceSlot {
    claim: ArcSwapOption<SlotClaim>,
    next_lease_id: AtomicU64,
}

impl Default for SpvSourceSlot {
    fn default() -> Self {
        Self {
            claim: ArcSwapOption::empty(),
            next_lease_id: AtomicU64::new(1),
        }
    }
}

/// Returned by [`SpvSourceSlot::claim`] when another lease holds the
/// slot.
#[derive(Debug, thiserror::Error)]
#[error("another SPV client already serves this SDK's quorum keys")]
pub struct SpvSourceSlotTaken;

impl SpvSourceSlot {
    /// Claim the slot. Only an empty slot can be claimed; the lease empties it
    /// again when dropped.
    pub fn claim(self: &Arc<Self>) -> Result<SpvSourceLease, SpvSourceSlotTaken> {
        let lease_id = self.next_lease_id.fetch_add(1, Ordering::Relaxed);
        let claim = Arc::new(SlotClaim {
            lease_id,
            source: None,
        });
        let previous = self
            .claim
            .compare_and_swap(std::ptr::null::<SlotClaim>(), Some(claim));
        if previous.is_some() {
            return Err(SpvSourceSlotTaken);
        }
        Ok(SpvSourceLease {
            slot: Arc::downgrade(self),
            lease_id,
        })
    }

    fn publish(&self, lease_id: u64, source: Arc<dyn SpvQuorumReader>) {
        self.claim.rcu(|current| match current {
            Some(claim) if claim.lease_id == lease_id => Some(Arc::new(SlotClaim {
                lease_id,
                source: Some(source.clone()),
            })),
            _ => current.clone(),
        });
    }

    fn release(&self, lease_id: u64) {
        self.claim.rcu(|current| match current {
            Some(claim) if claim.lease_id == lease_id => None,
            _ => current.clone(),
        });
    }

    /// A client on another network would vouch for another chain's proofs.
    /// A reader that declares no network is usable.
    fn reader(&self, network: Network) -> Result<Arc<dyn SpvQuorumReader>, ContextProviderError> {
        let source = self
            .claim
            .load_full()
            .and_then(|claim| claim.source.clone())
            .ok_or_else(|| {
                ContextProviderError::QuorumSourceUnavailable(
                    "SPV context source is not active".to_string(),
                )
            })?;
        if let Some(source_network) = source.network() {
            if source_network != network {
                return Err(ContextProviderError::QuorumSourceUnavailable(format!(
                    "the published SPV context source serves {source_network:?}, not {network:?}"
                )));
            }
        }
        Ok(source)
    }

    /// An outer error means the source was unavailable, so the SDK must not
    /// blame the node. An inner error is the usable client's own verdict.
    pub(crate) fn read_quorum_key(
        &self,
        network: Network,
        serves_stale_tip: bool,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        core_chain_locked_height: u32,
    ) -> Result<UsableRead, ContextProviderError> {
        let reader = self.reader(network)?;
        match reader.read_quorum_key(quorum_type, quorum_hash, core_chain_locked_height) {
            Ok(SpvQuorumRead::Answered {
                tip_is_stale: true, ..
            }) if !serves_stale_tip => Err(ContextProviderError::QuorumSourceUnavailable(
                "SPV header tip time is out of range".to_string(),
            )),
            Ok(SpvQuorumRead::Answered { tip_is_stale, key }) => {
                Ok(UsableRead { tip_is_stale, key })
            }
            Ok(SpvQuorumRead::NotReady) => Err(ContextProviderError::QuorumSourceUnavailable(
                "SPV context source is not ready".to_string(),
            )),
            Err(error) => Err(ContextProviderError::QuorumSourceUnavailable(format!(
                "SPV context source readiness is unknown: {error}"
            ))),
        }
    }

    /// Sample readiness only to choose or report a source.
    pub(crate) fn is_ready(&self, network: Network, serves_stale_tip: bool) -> bool {
        match self.reader(network).and_then(|reader| reader.readiness()) {
            Ok(SpvReadiness::Ready) => true,
            Ok(SpvReadiness::TipStale) => serves_stale_tip,
            Ok(SpvReadiness::NotReady) | Err(_) => false,
        }
    }
}

/// A claim on an [`SpvSourceSlot`] slot. Dropping it empties the slot,
/// unless a later lease holds it by then.
pub struct SpvSourceLease {
    slot: Weak<SpvSourceSlot>,
    lease_id: u64,
}

impl SpvSourceLease {
    /// Serve the quorum keys of `reader`.
    pub fn publish(&self, reader: Arc<dyn SpvQuorumReader>) {
        if let Some(slot) = self.slot.upgrade() {
            slot.publish(self.lease_id, reader);
        }
    }
}

impl Drop for SpvSourceLease {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.upgrade() {
            slot.release(self.lease_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use dpp::dashcore::Network;

    use super::{SpvReadiness, SpvSourceSlot, STRICT_SERVES_STALE_TIP};
    use crate::test_support::{publish, quorums, reader};

    #[test]
    fn should_let_one_lease_hold_the_slot_until_it_is_dropped() {
        let slot = Arc::new(SpvSourceSlot::default());
        let lease = publish(&slot, quorums("spv", 0x22), true);
        assert!(slot.claim().is_err());

        drop(lease);
        let _replacement = publish(&slot, quorums("other", 0x33), true);
        assert_eq!(
            slot.read_quorum_key(Network::Testnet, STRICT_SERVES_STALE_TIP, 1, [2; 32], 3)
                .unwrap()
                .key
                .unwrap(),
            [0x33; 48]
        );
    }

    /// The empty-slot swap is the only thing keeping two SPV clients from
    /// answering for one SDK, so concurrent claims must yield exactly one
    /// lease.
    #[test]
    fn should_grant_exactly_one_of_concurrent_claims() {
        let slot = Arc::new(SpvSourceSlot::default());
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let claims: Vec<_> = (0..8)
            .map(|_| {
                let slot = Arc::clone(&slot);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    slot.claim().ok()
                })
            })
            .collect();
        let leases: Vec<_> = claims
            .into_iter()
            .filter_map(|claim| claim.join().expect("claim thread"))
            .collect();
        assert_eq!(leases.len(), 1);
    }

    /// An SDK may be destroyed before the wallet manager holding its slot's
    /// lease; publishing through or dropping that lease must then do nothing.
    #[test]
    fn should_ignore_a_lease_whose_slot_is_gone() {
        let slot = Arc::new(SpvSourceSlot::default());
        let lease = slot.claim().expect("empty slot");
        drop(slot);

        lease.publish(reader(
            quorums("spv", 0x22),
            Arc::new(|| Ok(SpvReadiness::Ready)),
        ));
        drop(lease);
    }
}
