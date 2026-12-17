//! Reservations survive expiry and LRU eviction. Reuse requires proof that
//! the batch cannot execute again and that each returned nonce is still usable.
use super::{IdentityContractPair, NonceCache, IDENTITY_NONCE_VALUE_FILTER};
use crate::platform::transition::outcome::batch_nonce_taken;
use crate::platform::Fetch;
use crate::{Error, Sdk};
use dpp::identity::identity_nonce::validate_identity_contract_nonce_against_stored;
use drive_proof_verifier::types::IdentityContractNonceFetcher;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Default)]
struct ProvedWindow {
    stored: Option<u64>,
    height: u64,
    protocol: u32,
}

#[derive(Default)]
struct Window {
    active_leases: usize,
    highest: u64,
    reusable: BTreeSet<u64>,
    proof: ProvedWindow,
}

impl Window {
    fn idle(&self) -> bool {
        self.active_leases == 0 && self.reusable.is_empty() && self.highest <= self.proved_tip()
    }

    fn proved_tip(&self) -> u64 {
        self.proof.stored.unwrap_or_default() & IDENTITY_NONCE_VALUE_FILTER
    }

    fn update(&mut self, key: IdentityContractPair, proof: ProvedWindow) {
        // Concurrent reads may complete in either order. Keep the bitmap as
        // well as the tip so a late response cannot reopen a consumed hole.
        if proof.height < self.proof.height {
            return;
        }
        self.proof = proof;
        self.highest = self.highest.max(self.proved_tip());
        self.reusable.retain(|n| {
            validate_identity_contract_nonce_against_stored(proof.stored, *n, key.identity_id)
                .is_valid()
        });
    }

    /// Give the tail back to both allocators. Only the range allocator can
    /// reuse interior holes, after checking their latest proved window.
    fn release(&mut self, nonces: impl IntoIterator<Item = u64>, singleton: Option<u64>) {
        self.reusable.extend(nonces);
        if singleton.is_none_or(|current| current > self.highest) {
            return;
        }
        while self.highest > self.proved_tip() && self.reusable.remove(&self.highest) {
            self.highest -= 1;
        }
    }
}

#[derive(Default)]
pub(super) struct Reservations(Mutex<BTreeMap<IdentityContractPair, Window>>);

impl Reservations {
    pub(super) fn highest(&self, key: IdentityContractPair) -> u64 {
        self.0.lock().unwrap().get(&key).map_or(0, |w| w.highest)
    }
}

/// A non-cloneable lease. Only a build that never exposed signed bytes may
/// return its nonces without proving the disposition of the transaction.
#[derive(Debug)]
pub(crate) struct NonceRange {
    cache: Arc<NonceCache>,
    key: IdentityContractPair,
    pub(crate) nonces: RangeInclusive<u64>,
    exposed: bool,
    reconciled: bool,
}

impl Drop for NonceRange {
    fn drop(&mut self) {
        // Drop cannot await. If the LRU is busy, keep returned nonces as
        // interior holes until a subsequent range read.
        let entries = if self.exposed {
            None
        } else {
            self.cache.contract_nonces.try_lock().ok()
        };
        let mut reservations = self.cache.reservations.0.lock().unwrap();
        let Some(window) = reservations.get_mut(&self.key) else {
            return;
        };
        window.active_leases -= 1;
        if !self.exposed {
            let singleton = entries
                .as_ref()
                .map(|cache| cache.peek(&self.key).map_or(0, |entry| entry.current_nonce));
            window.release(self.nonces.clone(), singleton);
        }
        if window.idle() {
            reservations.remove(&self.key);
        }
    }
}

impl NonceRange {
    pub(crate) fn expose(&mut self) {
        self.exposed = true;
    }

    /// Once the first nonce is permanently unavailable, neither form can land
    /// again. The same proof also tells us which later nonces remain usable.
    pub(crate) async fn reconcile_barrier(&mut self, sdk: &Sdk) -> Result<Option<u64>, Error> {
        self.reconcile(sdk, None, true).await
    }

    pub(crate) async fn reconcile_paid_refusal(
        &mut self,
        sdk: &Sdk,
        height: u64,
        first_contract: bool,
    ) -> Result<(), Error> {
        if self.reconciled || (first_contract && self.nonces.start() == self.nonces.end()) {
            return Ok(());
        }
        self.reconcile(sdk, Some(height), first_contract).await?;
        Ok(())
    }

    /// With no known inclusion or barrier height, establish the barrier on
    /// the first contract before returning any nonce to either allocator.
    async fn reconcile(
        &mut self,
        sdk: &Sdk,
        minimum_height: Option<u64>,
        first_contract: bool,
    ) -> Result<Option<u64>, Error> {
        let proof = read_window(sdk, self.key).await?;
        let entries = self.cache.contract_nonces.lock().await;
        let singleton = entries
            .peek(&self.key)
            .map_or(0, |entry| entry.current_nonce);
        let mut reservations = self.cache.reservations.0.lock().unwrap();
        let window = reservations.entry(self.key).or_default();
        window.update(self.key, proof);
        let proof = window.proof;
        if let Some(height) = minimum_height {
            if proof.height < height {
                return Err(Error::InvalidProvedResponse(
                    "contract nonce proof predates inclusion or nonce barrier".into(),
                ));
            }
        } else if !batch_nonce_taken(
            proof.stored,
            *self.nonces.start(),
            self.key.identity_id,
            proof.protocol,
        )? {
            return Ok(None);
        }
        window.release(
            self.nonces
                .clone()
                .skip(usize::from(first_contract))
                .filter(|n| {
                    validate_identity_contract_nonce_against_stored(
                        proof.stored,
                        *n,
                        self.key.identity_id,
                    )
                    .is_valid()
                }),
            Some(singleton),
        );
        self.reconciled = true;
        Ok(Some(proof.height))
    }
}

async fn read_window(sdk: &Sdk, key: IdentityContractPair) -> Result<ProvedWindow, Error> {
    if !sdk.prove() {
        return Err(Error::Config(
            "batch reservations require verified nonce reads".into(),
        ));
    }
    let (value, metadata) = IdentityContractNonceFetcher::fetch_with_metadata(
        sdk,
        (key.identity_id, key.contract_id),
        None,
    )
    .await?;
    Ok(ProvedWindow {
        stored: value.map(|n| n.0),
        height: metadata.height,
        protocol: metadata.protocol_version,
    })
}

impl NonceCache {
    pub(crate) async fn reserve_range(
        self: &Arc<Self>,
        sdk: &Sdk,
        key: IdentityContractPair,
        count: usize,
    ) -> Result<NonceRange, Error> {
        if count == 0 {
            return Err(Error::InvalidRequest("empty nonce range".into()));
        }
        let proof = read_window(sdk, key).await?;
        // No network or signer calls under either lock. Singleton allocations
        // take the LRU lock first as well, including after a cache miss.
        let entries = self.contract_nonces.lock().await;
        let mut reservations = self.reservations.0.lock().unwrap();
        let window = reservations.entry(key).or_default();
        window.update(key, proof);
        let stored = window.proof.stored;
        let high = window
            .highest
            .max(entries.peek(&key).map_or(0, |entry| entry.current_nonce));
        let usable = |n| {
            validate_identity_contract_nonce_against_stored(stored, n, key.identity_id).is_valid()
        };
        let next = high + 1;
        let Some(range) = window
            .reusable
            .iter()
            .copied()
            .chain([next])
            .find_map(|start| {
                let end = start.checked_add(count as u64 - 1)?;
                (usable(end) && (start..=end).all(|n| n > high || window.reusable.contains(&n)))
                    .then_some(start..=end)
            })
        else {
            if window.idle() {
                reservations.remove(&key);
            }
            return Err(Error::InvalidRequest(
                "no contiguous contract nonces in the proved window".into(),
            ));
        };
        for nonce in range.clone() {
            window.reusable.remove(&nonce);
        }
        window.highest = high.max(*range.end());
        window.active_leases += 1;
        Ok(NonceRange {
            cache: self.clone(),
            key,
            nonces: range,
            exposed: false,
            reconciled: false,
        })
    }
}

#[cfg(all(test, feature = "mocks"))]
mod tests {
    use super::*;
    use crate::SdkBuilder;
    use dpp::prelude::Identifier;

    #[tokio::test]
    async fn should_prune_only_idle_reservation_windows() {
        let sdk = SdkBuilder::new_mock().build().unwrap();
        let key = IdentityContractPair {
            identity_id: Identifier::new([15; 32]),
            contract_id: Identifier::new([16; 32]),
        };
        let cache = &sdk.nonce_cache;
        let present = || cache.reservations.0.lock().unwrap().contains_key(&key);
        let set_tip = async |tip| {
            let mut sdk = sdk.clone();
            sdk.mock()
                .remove_fetch_expectation::<IdentityContractNonceFetcher, _>((
                    key.identity_id,
                    key.contract_id,
                ))
                .await;
            sdk.mock()
                .expect_fetch(
                    (key.identity_id, key.contract_id),
                    Some(IdentityContractNonceFetcher(tip)),
                )
                .await
                .unwrap();
            sdk.mock().set_response_height(42 + tip);
        };
        set_tip(1).await;
        let mut first = cache.reserve_range(&sdk, key, 1).await.unwrap();
        first.expose();
        drop(cache.reserve_range(&sdk, key, 1).await.unwrap());
        assert!(present());
        drop(first);
        assert!(present(), "the exposed nonce is ahead of the tip");
        set_tip(2).await;
        let second = cache.reserve_range(&sdk, key, 1).await.unwrap();
        let third = cache.reserve_range(&sdk, key, 1).await.unwrap();
        drop(second);
        assert!(present(), "an interior hole is still reusable");
        drop(third);
        assert!(!present(), "the whole unsigned tail returned to the tip");

        let mut live = cache.reserve_range(&sdk, key, 1).await.unwrap();
        live.expose();
        set_tip(3).await;
        drop(cache.reserve_range(&sdk, key, 1).await.unwrap());
        assert!(present(), "the proved tip caught up but the lease is live");
        drop(live);
        assert!(!present());
        assert!(cache.reserve_range(&sdk, key, usize::MAX).await.is_err());
        assert!(!present(), "a failed reservation left no lease");
    }
}
