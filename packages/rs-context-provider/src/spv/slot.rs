use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use arc_swap::ArcSwapOption;
use dpp::dashcore::Network;

use crate::{ContextProvider, ContextProviderError};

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

/// Samples the published client's current sync state.
pub type Readiness = Arc<dyn Fn() -> Result<SpvReadiness, ContextProviderError> + Send + Sync>;

/// By default Auto can still use verified keys held at a stale tip.
pub(crate) const AUTO_SERVES_STALE_TIP: bool = true;
/// Strict SPV defaults to waiting for a current tip before serving keys.
pub(crate) const STRICT_SERVES_STALE_TIP: bool = false;

pub(crate) struct ReadySource {
    pub(crate) provider: Arc<dyn ContextProvider>,
    pub(crate) tip_is_stale: bool,
}

/// A published SPV client: its quorum lookups and whether it is synced.
#[derive(Clone)]
pub(crate) struct SpvContextSource {
    pub(crate) provider: Arc<dyn ContextProvider>,
    readiness: Readiness,
}

/// One lease's hold on the slot; `source` is set once the holder publishes.
struct SlotClaim {
    lease_id: u64,
    source: Option<SpvContextSource>,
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

    fn publish(&self, lease_id: u64, source: SpvContextSource) {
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

    /// The published source, if it is synced and serves `network`, the
    /// network of the provider reading the slot. A source that declares
    /// another network is not usable: its quorums would vouch for another
    /// chain's proofs. One that declares none is used.
    ///
    /// Every "no usable source" outcome, an unknown readiness included, is
    /// [`ContextProviderError::QuorumSourceUnavailable`]: it is this side's
    /// state, so the SDK must not ban the node whose proof it could not check.
    pub(crate) fn ready_source(
        &self,
        network: Network,
        serves_stale_tip: bool,
    ) -> Result<ReadySource, ContextProviderError> {
        let source = self
            .claim
            .load_full()
            .and_then(|claim| claim.source.clone())
            .ok_or_else(|| {
                ContextProviderError::QuorumSourceUnavailable(
                    "SPV context source is not active".to_string(),
                )
            })?;
        if let Some(source_network) = source.provider.network() {
            if source_network != network {
                return Err(ContextProviderError::QuorumSourceUnavailable(format!(
                    "the published SPV context source serves {source_network:?}, not {network:?}"
                )));
            }
        }
        match (source.readiness)() {
            Ok(SpvReadiness::Ready) => Ok(ReadySource {
                provider: source.provider,
                tip_is_stale: false,
            }),
            Ok(SpvReadiness::TipStale) if serves_stale_tip => Ok(ReadySource {
                provider: source.provider,
                tip_is_stale: true,
            }),
            Ok(SpvReadiness::TipStale) => Err(ContextProviderError::QuorumSourceUnavailable(
                "SPV header tip time is out of range".to_string(),
            )),
            Ok(SpvReadiness::NotReady) => Err(ContextProviderError::QuorumSourceUnavailable(
                "SPV context source is not ready".to_string(),
            )),
            Err(error) => Err(ContextProviderError::QuorumSourceUnavailable(format!(
                "SPV context source readiness is unknown: {error}"
            ))),
        }
    }

    /// Whether [`Self::ready_source`] has a source for `network`.
    pub(crate) fn is_ready(&self, network: Network, serves_stale_tip: bool) -> bool {
        self.ready_source(network, serves_stale_tip).is_ok()
    }
}

/// A claim on an [`SpvSourceSlot`] slot. Dropping it empties the slot,
/// unless a later lease holds it by then.
pub struct SpvSourceLease {
    slot: Weak<SpvSourceSlot>,
    lease_id: u64,
}

impl SpvSourceLease {
    /// Serve `provider`'s quorum keys according to the sampled `readiness`.
    /// `provider` must serve only SPV-verified keys; no change to how it
    /// verifies them is tracked.
    pub fn publish(&self, provider: Arc<dyn ContextProvider>, readiness: Readiness) {
        if let Some(slot) = self.slot.upgrade() {
            slot.publish(
                self.lease_id,
                SpvContextSource {
                    provider,
                    readiness,
                },
            );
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
    use crate::test_support::{publish, quorums};

    #[test]
    fn should_let_one_lease_hold_the_slot_until_it_is_dropped() {
        let slot = Arc::new(SpvSourceSlot::default());
        let lease = publish(&slot, quorums("spv", 0x22), true);
        assert!(slot.claim().is_err());

        drop(lease);
        let _replacement = publish(&slot, quorums("other", 0x33), true);
        assert_eq!(
            slot.ready_source(Network::Testnet, STRICT_SERVES_STALE_TIP)
                .unwrap()
                .provider
                .get_quorum_public_key(1, [2; 32], 3)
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

        lease.publish(quorums("spv", 0x22), Arc::new(|| Ok(SpvReadiness::Ready)));
        drop(lease);
    }
}
