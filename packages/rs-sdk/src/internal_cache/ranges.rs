//! Reservations survive expiry and LRU eviction. Reuse requires proof that
//! the batch cannot execute again and that each returned nonce is still usable.
use super::persisted::{RestoredSources, UnreadSource};
use super::{IdentityContractPair, NonceCache, IDENTITY_NONCE_VALUE_FILTER};
use crate::platform::transition::outcome::batch_nonce_taken;
use crate::platform::Fetch;
use crate::{Error, Sdk};
use dpp::identity::identity_nonce::validate_identity_contract_nonce_against_stored;
use dpp::prelude::Identifier;
use drive_proof_verifier::types::IdentityContractNonceFetcher;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Clone, Copy, Default)]
struct ProvedWindow {
    stored: Option<u64>,
    height: u64,
    protocol: u32,
}

#[derive(Default)]
struct Window {
    active_leases: usize,
    /// Batches signed earlier, by intent id, with the range of this window each holds
    /// without a lease: a batch restored from storage that may still execute.
    pinned: BTreeMap<[u8; 32], RangeInclusive<u64>>,
    highest: u64,
    reusable: BTreeSet<u64>,
    proof: ProvedWindow,
}

impl Window {
    fn idle(&self) -> bool {
        self.active_leases == 0
            && self.pinned.is_empty()
            && self.reusable.is_empty()
            && self.highest <= self.proved_tip()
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

/// The reservation windows, and the pinned batches already settled on each window: a
/// settlement returns a batch's nonces once, so settling it again, or pinning it again from a
/// record not yet removed, returns and holds nothing. Lock order: the persisted-batch reading
/// lock, then the singleton entries, then windows, then settled, the registered
/// persisted-batch sources or the identity nonces asked back. No lock is taken under the last
/// three, and no std lock is held across an await.
#[derive(Default)]
pub(super) struct Reservations(
    Mutex<BTreeMap<IdentityContractPair, Window>>,
    Mutex<BTreeSet<([u8; 32], IdentityContractPair)>>,
);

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

/// What a proof established about the nonces of a batch signed earlier and restored from
/// storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PersistedBatchNonceResolution {
    /// The batch's first nonce is still usable: the batch may still execute, and its ranges
    /// stay held.
    StillPending,
    /// A proved block holds the batch: every nonce was consumed (code 0), or the first one
    /// only and the proved usable rest returned to the allocators (a paid refusal).
    Included,
    /// The batch's first nonce is proved consumed, so no attempt can be included any more;
    /// the proved usable rest returned to the allocators.
    FirstNonceConsumed,
}

impl NonceCache {
    /// Hold `ranges` for the batch `intent_id` of `identity_id` without a lease, so neither
    /// allocator hands out any of their nonces: a batch restored from storage may still
    /// execute. Pinning the same batch again changes nothing, and a range this SDK already
    /// settled for the batch is not held again.
    pub(crate) fn pin_persisted_batch(
        &self,
        intent_id: [u8; 32],
        identity_id: Identifier,
        ranges: &BTreeMap<Identifier, RangeInclusive<u64>>,
    ) {
        let mut reservations = self.reservations.0.lock().unwrap();
        let settled = self.reservations.1.lock().unwrap();
        for (contract_id, range) in ranges {
            let key = IdentityContractPair {
                identity_id,
                contract_id: *contract_id,
            };
            if settled.contains(&(intent_id, key)) {
                continue;
            }
            let window = reservations.entry(key).or_default();
            window.pinned.insert(intent_id, range.clone());
            window.highest = window.highest.max(*range.end());
            for nonce in range.clone() {
                window.reusable.remove(&nonce);
            }
        }
    }

    /// Stop holding the ranges of `intent_id` on `contracts`, returning no nonce, and record
    /// them settled: the batch's own reconciliation decided what is usable again, so they are
    /// not held again.
    pub(crate) fn unpin_persisted_batch(
        &self,
        intent_id: [u8; 32],
        identity_id: Identifier,
        contracts: impl IntoIterator<Item = Identifier>,
    ) {
        let mut reservations = self.reservations.0.lock().unwrap();
        let mut settled = self.reservations.1.lock().unwrap();
        for contract_id in contracts {
            let key = IdentityContractPair {
                identity_id,
                contract_id,
            };
            settled.insert((intent_id, key));
            if let Some(window) = reservations.get_mut(&key) {
                window.pinned.remove(&intent_id);
                if window.idle() {
                    reservations.remove(&key);
                }
            }
        }
    }

    /// Settle the pinned ranges of a restored batch by proof. `inclusion` is the proved block
    /// height and result code of an attempt, when one is proved included. Without it, the
    /// first nonce of `first_contract` is read: while it is usable nothing changes. A paid
    /// refusal or a consumed first nonce returns the proved usable nonces after the first
    /// one, read at or above that height, and unpins the batch. Each range is settled once:
    /// one already settled is skipped, so a settlement that failed part way, or a record kept
    /// after its settlement, can be settled again without returning a nonce twice.
    pub(crate) async fn reconcile_persisted_batch(
        &self,
        sdk: &Sdk,
        intent_id: [u8; 32],
        identity_id: Identifier,
        first_contract: Identifier,
        ranges: &BTreeMap<Identifier, RangeInclusive<u64>>,
        inclusion: Option<(u64, u32)>,
    ) -> Result<PersistedBatchNonceResolution, Error> {
        let first = ranges.get(&first_contract).ok_or_else(|| {
            Error::InvalidRequest("the first contract holds no range of the batch".into())
        })?;
        let pair = |contract_id| IdentityContractPair {
            identity_id,
            contract_id,
        };
        let (height, resolution) = match inclusion {
            Some((_, 0)) => {
                self.unpin_persisted_batch(intent_id, identity_id, ranges.keys().copied());
                return Ok(PersistedBatchNonceResolution::Included);
            }
            Some((height, _)) => (height, PersistedBatchNonceResolution::Included),
            None => {
                let key = pair(first_contract);
                let proof = read_window(sdk, key).await?;
                if !batch_nonce_taken(proof.stored, *first.start(), identity_id, proof.protocol)? {
                    let mut reservations = self.reservations.0.lock().unwrap();
                    reservations.entry(key).or_default().update(key, proof);
                    return Ok(PersistedBatchNonceResolution::StillPending);
                }
                (
                    proof.height,
                    PersistedBatchNonceResolution::FirstNonceConsumed,
                )
            }
        };
        for (contract_id, range) in ranges {
            let key = pair(*contract_id);
            if self
                .reservations
                .1
                .lock()
                .unwrap()
                .contains(&(intent_id, key))
            {
                continue;
            }
            let proof = read_window(sdk, key).await?;
            let entries = self.contract_nonces.lock().await;
            let singleton = entries.peek(&key).map_or(0, |entry| entry.current_nonce);
            let mut reservations = self.reservations.0.lock().unwrap();
            let mut settled = self.reservations.1.lock().unwrap();
            // Settled by a concurrent call while the proof was read.
            if settled.contains(&(intent_id, key)) {
                continue;
            }
            let window = reservations.entry(key).or_default();
            window.update(key, proof);
            let proof = window.proof;
            if proof.height < height {
                return Err(Error::InvalidProvedResponse(
                    "contract nonce proof predates inclusion or nonce barrier".into(),
                ));
            }
            window.pinned.remove(&intent_id);
            settled.insert((intent_id, key));
            // A nonce another restored batch holds stays held: it may have been signed with a
            // nonce this one gave back before a restart.
            let usable: Vec<u64> = range
                .clone()
                .skip(usize::from(*contract_id == first_contract))
                .filter(|n| {
                    validate_identity_contract_nonce_against_stored(proof.stored, *n, identity_id)
                        .is_valid()
                        && !window.pinned.values().any(|held| held.contains(n))
                })
                .collect();
            window.release(usable, Some(singleton));
            if window.idle() {
                reservations.remove(&key);
            }
        }
        Ok(resolution)
    }
}

impl Sdk {
    /// Hold the nonce ranges of a batch signed earlier and kept by the caller, so this SDK
    /// hands out none of them, to a batch or to a single transition, until the batch is
    /// resolved: after a restart a batch that may still execute keeps its nonces. `ranges`
    /// are the batch's reserved nonces per contract. Pinning the same `intent_id` again
    /// changes nothing.
    pub fn pin_persisted_batch_nonces(
        &self,
        intent_id: [u8; 32],
        identity_id: Identifier,
        ranges: &BTreeMap<Identifier, RangeInclusive<u64>>,
    ) {
        self.nonce_cache
            .pin_persisted_batch(intent_id, identity_id, ranges);
    }

    /// Stop holding the pinned ranges of `intent_id`, returning no nonce. For a batch the
    /// caller resolved through its live [`BatchIntent`](crate::platform::transition::batch::BatchIntent),
    /// whose own reconciliation returned what is usable.
    pub fn unpin_persisted_batch_nonces(
        &self,
        intent_id: [u8; 32],
        identity_id: Identifier,
        contracts: impl IntoIterator<Item = Identifier>,
    ) {
        self.nonce_cache
            .unpin_persisted_batch(intent_id, identity_id, contracts);
    }

    /// Settle the pinned ranges of a batch signed earlier by proof, and pin them first if
    /// they are not. `inclusion` is the proved height and result code of an attempt, when one
    /// is proved included: code 0 consumed every nonce, any other code the first one. Without
    /// it the first nonce of `first_contract`, the contract of the batch's first item, is read:
    /// while it is usable the batch may still execute and stays pinned. Only nonces proved
    /// usable at or above the inclusion or barrier height return to the allocators.
    pub async fn reconcile_persisted_batch_nonces(
        &self,
        intent_id: [u8; 32],
        identity_id: Identifier,
        first_contract: Identifier,
        ranges: &BTreeMap<Identifier, RangeInclusive<u64>>,
        inclusion: Option<(u64, u32)>,
    ) -> Result<PersistedBatchNonceResolution, Error> {
        self.nonce_cache
            .pin_persisted_batch(intent_id, identity_id, ranges);
        self.nonce_cache
            .reconcile_persisted_batch(
                self,
                intent_id,
                identity_id,
                first_contract,
                ranges,
                inclusion,
            )
            .await
    }
}

/// What an identity-contract nonce is handed out under, after the singleton entries: the
/// reservation windows, which pins are written under, and the registered persisted-batch
/// sources, every one of them read. Held until the nonce is handed out, so a source registered
/// meanwhile waits until it is, and one registered before is read first.
pub(super) struct AllocationLocks<'a> {
    windows: MutexGuard<'a, BTreeMap<IdentityContractPair, Window>>,
    _sources: RestoredSources<'a>,
}

impl NonceCache {
    /// The locks to hand an identity-contract nonce out under, taken in order. Refused,
    /// holding nothing, while a registered source of persisted batches is unread
    /// ([`Self::lock_restored_persisted_sources`]): its batches may hold the nonce about to be
    /// handed out.
    fn allocation_locks(&self) -> Result<AllocationLocks<'_>, UnreadSource> {
        let windows = self.reservations.0.lock().unwrap();
        let sources = self.lock_restored_persisted_sources().ok_or(UnreadSource)?;
        Ok(AllocationLocks {
            windows,
            _sources: sources,
        })
    }

    /// The highest nonce the reservations of `key` hold, which a single nonce handed out must
    /// exceed, with the locks to hold until that nonce is handed out
    /// ([`Self::allocation_locks`]).
    pub(super) fn reservation_floor(
        &self,
        key: IdentityContractPair,
    ) -> Result<(u64, AllocationLocks<'_>), UnreadSource> {
        let locks = self.allocation_locks()?;
        let floor = locks.windows.get(&key).map_or(0, |window| window.highest);
        Ok((floor, locks))
    }

    pub(crate) async fn reserve_range(
        self: &Arc<Self>,
        sdk: &Sdk,
        key: IdentityContractPair,
        count: usize,
    ) -> Result<NonceRange, Error> {
        if count == 0 {
            return Err(Error::InvalidRequest("empty nonce range".into()));
        }
        let (proof, entries, mut locks) = loop {
            self.restore_persisted_batches().await?;
            let proof = read_window(sdk, key).await?;
            // No network or signer calls under either lock. Singleton allocations
            // take the LRU lock first as well, including after a cache miss.
            let entries = self.contract_nonces.lock().await;
            // A source registered since the restore may hold some of the nonces about to be
            // reserved: read it, and start again. One registered from here on waits until the
            // range is reserved.
            if let Ok(locks) = self.allocation_locks() {
                break (proof, entries, locks);
            }
        };
        let reservations = &mut locks.windows;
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

    async fn tip_at(sdk: &Sdk, key: IdentityContractPair, tip: u64, height: u64) {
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
        sdk.mock().set_response_height(height);
    }

    #[tokio::test]
    async fn should_hold_a_restored_batch_until_its_first_nonce_is_proved_consumed() {
        let sdk = SdkBuilder::new_mock().build().unwrap();
        let key = IdentityContractPair {
            identity_id: Identifier::new([25; 32]),
            contract_id: Identifier::new([26; 32]),
        };
        let intent_id = [7; 32];
        let ranges = BTreeMap::from([(key.contract_id, 2..=3)]);
        tip_at(&sdk, key, 1, 42).await;
        // A fresh SDK learns of a batch signed before it existed, twice.
        sdk.pin_persisted_batch_nonces(intent_id, key.identity_id, &ranges);
        sdk.pin_persisted_batch_nonces(intent_id, key.identity_id, &ranges);
        let range = sdk.nonce_cache.reserve_range(&sdk, key, 1).await.unwrap();
        assert_eq!(range.nonces, 4..=4);
        drop(range);
        let single = sdk
            .get_identity_contract_nonce(key.identity_id, key.contract_id, true, None)
            .await
            .unwrap();
        assert_eq!(
            single, 4,
            "a single transition stays above the pinned range too"
        );

        // The proved window shows the first nonce usable: the batch may still execute.
        assert_eq!(
            sdk.reconcile_persisted_batch_nonces(
                intent_id,
                key.identity_id,
                key.contract_id,
                &ranges,
                None
            )
            .await
            .unwrap(),
            PersistedBatchNonceResolution::StillPending
        );
        assert!(
            *sdk.nonce_cache
                .reserve_range(&sdk, key, 1)
                .await
                .unwrap()
                .nonces
                .start()
                > 4
        );

        // The first nonce is proved consumed: the batch can no longer land, and the proved
        // usable rest returns.
        tip_at(&sdk, key, 2, 43).await;
        assert_eq!(
            sdk.reconcile_persisted_batch_nonces(
                intent_id,
                key.identity_id,
                key.contract_id,
                &ranges,
                None
            )
            .await
            .unwrap(),
            PersistedBatchNonceResolution::FirstNonceConsumed
        );
        let hole = sdk.nonce_cache.reserve_range(&sdk, key, 1).await.unwrap();
        assert_eq!(hole.nonces, 3..=3);
    }

    #[tokio::test]
    async fn should_settle_a_restored_batch_by_its_proved_inclusion() {
        for (code, hole) in [(0, false), (10431, true)] {
            let sdk = SdkBuilder::new_mock().build().unwrap();
            let key = IdentityContractPair {
                identity_id: Identifier::new([27; 32]),
                contract_id: Identifier::new([28; 32]),
            };
            let ranges = BTreeMap::from([(key.contract_id, 1..=2)]);
            tip_at(&sdk, key, 1, 50).await;
            sdk.pin_persisted_batch_nonces([8; 32], key.identity_id, &ranges);
            // Included at height 50: a success consumed both nonces, a paid refusal the
            // first one only.
            assert_eq!(
                sdk.reconcile_persisted_batch_nonces(
                    [8; 32],
                    key.identity_id,
                    key.contract_id,
                    &ranges,
                    Some((50, code))
                )
                .await
                .unwrap(),
                PersistedBatchNonceResolution::Included
            );
            let next = sdk.nonce_cache.reserve_range(&sdk, key, 1).await.unwrap();
            assert_eq!(next.nonces == (2..=2), hole, "code {code}");
        }
    }

    #[tokio::test]
    async fn should_return_the_nonces_of_a_restored_batch_once() {
        let sdk = SdkBuilder::new_mock().build().unwrap();
        let key = IdentityContractPair {
            identity_id: Identifier::new([31; 32]),
            contract_id: Identifier::new([32; 32]),
        };
        let ranges = BTreeMap::from([(key.contract_id, 1..=3)]);
        // A paid refusal at height 50 consumed nonce 1 only.
        tip_at(&sdk, key, 1, 50).await;
        let settle = || {
            sdk.reconcile_persisted_batch_nonces(
                [10; 32],
                key.identity_id,
                key.contract_id,
                &ranges,
                Some((50, 10431)),
            )
        };
        assert_eq!(
            settle().await.unwrap(),
            PersistedBatchNonceResolution::Included
        );
        let mut taken = sdk.nonce_cache.reserve_range(&sdk, key, 1).await.unwrap();
        taken.expose();
        assert_eq!(taken.nonces, 2..=2);
        // Settled again, as after a write of the resolved record failed: nonce 2 now
        // belongs to another batch and is not handed out a second time.
        assert_eq!(
            settle().await.unwrap(),
            PersistedBatchNonceResolution::Included
        );
        assert_eq!(
            sdk.nonce_cache
                .reserve_range(&sdk, key, 1)
                .await
                .unwrap()
                .nonces,
            3..=3
        );
    }

    #[tokio::test]
    async fn should_keep_a_nonce_another_restored_batch_holds() {
        let sdk = SdkBuilder::new_mock().build().unwrap();
        let key = IdentityContractPair {
            identity_id: Identifier::new([33; 32]),
            contract_id: Identifier::new([34; 32]),
        };
        // Restored after a restart: batch 11 holds 1..=3, and batch 12 was signed with
        // nonce 2, which batch 11 had given back before the restart.
        let first = BTreeMap::from([(key.contract_id, 1..=3)]);
        sdk.pin_persisted_batch_nonces([11; 32], key.identity_id, &first);
        sdk.pin_persisted_batch_nonces(
            [12; 32],
            key.identity_id,
            &BTreeMap::from([(key.contract_id, 2..=2)]),
        );
        tip_at(&sdk, key, 1, 60).await;
        sdk.reconcile_persisted_batch_nonces(
            [11; 32],
            key.identity_id,
            key.contract_id,
            &first,
            Some((60, 10431)),
        )
        .await
        .unwrap();
        assert_eq!(
            sdk.nonce_cache
                .reserve_range(&sdk, key, 1)
                .await
                .unwrap()
                .nonces,
            3..=3,
            "nonce 2 stays with batch 12"
        );
    }

    #[tokio::test]
    async fn should_not_settle_on_a_proof_older_than_the_inclusion() {
        let sdk = SdkBuilder::new_mock().build().unwrap();
        let key = IdentityContractPair {
            identity_id: Identifier::new([29; 32]),
            contract_id: Identifier::new([30; 32]),
        };
        let ranges = BTreeMap::from([(key.contract_id, 1..=2)]);
        tip_at(&sdk, key, 1, 40).await;
        assert!(sdk
            .reconcile_persisted_batch_nonces(
                [9; 32],
                key.identity_id,
                key.contract_id,
                &ranges,
                Some((41, 10431))
            )
            .await
            .is_err());
        // Still pinned: nothing was returned.
        assert_eq!(
            sdk.nonce_cache
                .reserve_range(&sdk, key, 1)
                .await
                .unwrap()
                .nonces,
            3..=3
        );
    }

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
