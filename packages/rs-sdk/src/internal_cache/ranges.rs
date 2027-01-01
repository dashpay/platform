//! Reservations survive expiry and LRU eviction. Reuse requires proof that
//! the batch cannot execute again and that each returned nonce is still usable.
//! The one exception is a batch no node admitted, whose first nonce is lent
//! ("Batches no node admitted" on [`NonceCache`]).
use super::persisted::{PersistedBatchNonces, RestoredSources, UnreadSource};
use super::{
    next_reservation_id, IdentityContractPair, NonceCache, NonceReservation,
    IDENTITY_NONCE_VALUE_FILTER, RESERVATION_SETTLE_TIME,
};
use crate::platform::transition::outcome::batch_nonce_taken;
use crate::platform::Fetch;
use crate::{Error, Sdk};
use dpp::identity::identity_nonce::validate_identity_contract_nonce_against_stored;
use dpp::prelude::Identifier;
use drive_proof_verifier::types::IdentityContractNonceFetcher;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex, MutexGuard};
use web_time::Instant;

#[derive(Clone, Copy, Default)]
struct ProvedWindow {
    stored: Option<u64>,
    height: u64,
    protocol: u32,
}

/// The nonces of one signed batch on one window, kept until a proof ends the batch: its
/// intent's own reconciliation, the settlement of the record a caller keeps of it, or, once
/// neither holds it, a proved window that shows its first nonce here taken.
struct Signed {
    range: RangeInclusive<u64>,
    /// How many live [`NonceRange`]s hold the range: one for the batch's intent, and one
    /// more for each intent that signed the same bytes again.
    leases: usize,
    /// A record the caller keeps holds the range ([`NonceCache::pin_persisted_batch`]).
    pinned: bool,
    /// No node admitted the batch, so its first nonce here is lent ("Batches no node
    /// admitted" on [`NonceCache`]).
    not_admitted: bool,
}

#[derive(Default)]
struct Window {
    active_leases: usize,
    /// The signed batches that hold nonces of this window, by intent id.
    signed: BTreeMap<[u8; 32], Signed>,
    /// First nonces of batches no node admitted that are out on loan: to a range not signed
    /// yet (`None`), or to a single transition, with when and under which reservation.
    lent: BTreeMap<u64, Option<(Instant, u64)>>,
    highest: u64,
    reusable: BTreeSet<u64>,
    proof: ProvedWindow,
}

impl Window {
    fn idle(&self) -> bool {
        self.active_leases == 0
            && self.signed.is_empty()
            && self.lent.is_empty()
            && self.reusable.is_empty()
            && self.highest <= self.proved_tip()
    }

    fn proved_tip(&self) -> u64 {
        self.proof.stored.unwrap_or_default() & IDENTITY_NONCE_VALUE_FILTER
    }

    /// Whether the proved window still takes `nonce`.
    fn usable(&self, key: IdentityContractPair, nonce: u64) -> bool {
        validate_identity_contract_nonce_against_stored(self.proof.stored, nonce, key.identity_id)
            .is_valid()
    }

    /// Whether the proved window shows `nonce` taken for good, under the rule of its block.
    /// A window that proves nothing yet shows nothing taken.
    fn taken(&self, key: IdentityContractPair, nonce: u64) -> bool {
        batch_nonce_taken(
            self.proof.stored,
            nonce,
            key.identity_id,
            self.proof.protocol,
        )
        .unwrap_or(false)
    }

    /// Whether a signed batch holds `nonce`.
    fn holds(&self, nonce: u64) -> bool {
        self.signed
            .values()
            .any(|signed| signed.range.contains(&nonce))
    }

    /// Whether the first nonce `first` of a batch no node admitted is out on loan: to a range
    /// not signed yet, or to a single transition that may still be on its way.
    fn on_loan(&self, first: u64) -> bool {
        self.lent
            .get(&first)
            .is_some_and(|loan| loan.is_none_or(|(at, _)| at.elapsed() < RESERVATION_SETTLE_TIME))
    }

    /// Whether `nonce`, which signed batches hold, goes to a range that starts at `start`: no
    /// node admitted any of its holders, and the range takes the first nonce of each, which is
    /// not out on loan. Sharing its first nonce is what rules a holder out: it and the range
    /// cannot both be included.
    fn lends(&self, nonce: u64, start: u64) -> bool {
        let mut holders = self
            .signed
            .values()
            .filter(|signed| signed.range.contains(&nonce))
            .peekable();
        holders.peek().is_some()
            && holders.all(|signed| {
                let first = *signed.range.start();
                signed.not_admitted && first >= start && !self.on_loan(first)
            })
    }

    /// The first nonces of the batches no node admitted, lowest first.
    fn offered(&self) -> BTreeSet<u64> {
        self.signed
            .values()
            .filter(|signed| signed.not_admitted)
            .map(|signed| *signed.range.start())
            .collect()
    }

    /// End the loans of first nonces in `range` to a range not signed yet: the range was
    /// signed, and holds them as a batch of its own, or was given up unsigned.
    fn end_unsigned_loans(&mut self, range: &RangeInclusive<u64>) {
        self.lent
            .retain(|nonce, loan| loan.is_some() || !range.contains(nonce));
    }

    /// End the batches neither an intent nor a kept record holds whose first nonce here the
    /// proved window shows taken: none of them can be included any more. What the window still
    /// takes of the rest returns, but for a nonce another batch holds. A batch that used its
    /// own first nonce used the rest of its range in the same block, so the window that shows
    /// one shows the other.
    fn settle_unheld(&mut self, key: IdentityContractPair) {
        let over: Vec<[u8; 32]> = self
            .signed
            .iter()
            .filter(|(_, signed)| {
                signed.leases == 0 && !signed.pinned && self.taken(key, *signed.range.start())
            })
            .map(|(intent_id, _)| *intent_id)
            .collect();
        for intent_id in over {
            let Some(signed) = self.signed.remove(&intent_id) else {
                continue;
            };
            let rest: Vec<u64> = signed
                .range
                .skip(1)
                .filter(|nonce| self.usable(key, *nonce) && !self.holds(*nonce))
                .collect();
            self.reusable.extend(rest);
        }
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
        self.settle_unheld(key);
        // A loan ends with the batch it is of, and once the window no longer takes the nonce.
        let firsts: BTreeSet<u64> = self
            .signed
            .values()
            .map(|signed| *signed.range.start())
            .collect();
        self.lent.retain(|n, _| {
            firsts.contains(n)
                && validate_identity_contract_nonce_against_stored(
                    proof.stored,
                    *n,
                    key.identity_id,
                )
                .is_valid()
        });
    }

    /// Give the tail back to both allocators. Only the range allocator can
    /// reuse interior holes, after checking their latest proved window. A nonce
    /// a signed batch holds stays with it.
    fn release(&mut self, nonces: impl IntoIterator<Item = u64>, singleton: Option<u64>) {
        let free: Vec<u64> = nonces
            .into_iter()
            .filter(|nonce| !self.holds(*nonce))
            .collect();
        self.reusable.extend(free);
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
    /// The id of the batch signed over the range, once signed bytes exist.
    intent_id: Option<[u8; 32]>,
    reconciled: bool,
    /// Whether a node may hold the batch: a send of it started, and not every send ended in
    /// a refusal on arrival.
    sent: bool,
}

impl Drop for NonceRange {
    fn drop(&mut self) {
        // Drop cannot await. If the LRU is busy, keep returned nonces as
        // interior holes until a subsequent range read.
        let entries = if self.intent_id.is_some() {
            None
        } else {
            self.cache.contract_nonces.try_lock().ok()
        };
        let mut reservations = self.cache.reservations.0.lock().unwrap();
        let Some(window) = reservations.get_mut(&self.key) else {
            return;
        };
        window.active_leases -= 1;
        match self.intent_id {
            None => {
                let singleton = entries
                    .as_ref()
                    .map(|cache| cache.peek(&self.key).map_or(0, |entry| entry.current_nonce));
                window.end_unsigned_loans(&self.nonces);
                window.release(self.nonces.clone(), singleton);
            }
            // The signed batch keeps its nonces, with no handle left to settle them through:
            // the window does it from the proofs it reads. Gone with no send that a node may
            // have admitted, it lends its first nonce, unless a record the caller keeps holds
            // the batch: that one may still be sent from its record, and what was last said
            // of its sends stands.
            Some(intent_id) => {
                if let Some(signed) = window.signed.get_mut(&intent_id) {
                    signed.leases = signed.leases.saturating_sub(1);
                    if signed.leases == 0 && !signed.pinned {
                        signed.not_admitted = !self.sent;
                    }
                }
                window.settle_unheld(self.key);
            }
        }
        if window.idle() {
            reservations.remove(&self.key);
        }
    }
}

impl NonceRange {
    /// Signed bytes of the batch `intent_id` exist from here on: the range is the batch's
    /// until a proof ends it, whatever becomes of this lease.
    pub(crate) fn expose(&mut self, intent_id: [u8; 32]) {
        self.intent_id = Some(intent_id);
        let mut reservations = self.cache.reservations.0.lock().unwrap();
        let window = reservations.entry(self.key).or_default();
        window.end_unsigned_loans(&self.nonces);
        let signed = window.signed.entry(intent_id).or_insert(Signed {
            range: self.nonces.clone(),
            leases: 0,
            pinned: false,
            not_admitted: false,
        });
        // The same bytes signed again, over the nonces a batch no node admitted lent, are that
        // batch, and about to be sent.
        signed.leases += 1;
        signed.not_admitted = false;
    }

    /// A send of the batch starts: a node may hold it from here on, and its first nonce is
    /// lent no more.
    pub(crate) fn sending(&mut self) {
        self.set_sent(true);
    }

    /// Every send of the batch so far ended in a refusal on arrival: no node admitted it, so
    /// its first nonce is lent ("Batches no node admitted" on [`NonceCache`]).
    pub(crate) fn refused_on_arrival(&mut self) {
        self.set_sent(false);
    }

    fn set_sent(&mut self, sent: bool) {
        self.sent = sent;
        let Some(intent_id) = self.intent_id else {
            return;
        };
        let mut reservations = self.cache.reservations.0.lock().unwrap();
        if let Some(signed) = reservations
            .get_mut(&self.key)
            .and_then(|window| window.signed.get_mut(&intent_id))
        {
            signed.not_admitted = !sent;
        }
    }

    /// The batch is over and this window no longer holds the range for it. Returns no nonce.
    fn end(&mut self, window: &mut Window) {
        self.reconciled = true;
        let Some(intent_id) = self.intent_id else {
            return;
        };
        // A record the caller still keeps of the batch is not held again from it.
        if window
            .signed
            .remove(&intent_id)
            .is_some_and(|signed| signed.pinned)
        {
            let mut settled = self.cache.reservations.1.lock().unwrap();
            settled.insert((intent_id, self.key));
        }
    }

    /// A block executed the batch, or refused it with a fee when this is its only nonce on
    /// the contract of its first item: every nonce of the range was used, and none returns.
    pub(crate) fn used(&mut self) {
        if self.reconciled {
            return;
        }
        let cache = Arc::clone(&self.cache);
        let mut reservations = cache.reservations.0.lock().unwrap();
        match reservations.get_mut(&self.key) {
            Some(window) => self.end(window),
            None => self.reconciled = true,
        }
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
        if self.reconciled {
            return Ok(());
        }
        if first_contract && self.nonces.start() == self.nonces.end() {
            self.used();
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
        let cache = Arc::clone(&self.cache);
        let entries = cache.contract_nonces.lock().await;
        let singleton = entries
            .peek(&self.key)
            .map_or(0, |entry| entry.current_nonce);
        let mut reservations = cache.reservations.0.lock().unwrap();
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
        self.end(window);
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

/// What a proof established about the nonces of a signed batch: of a live
/// [`BatchIntent`](crate::platform::transition::batch::BatchIntent), or of one restored from
/// storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchNonceResolution {
    /// The batch's first nonce is still usable: the batch may still execute, and its ranges
    /// stay held. Nothing returned.
    StillPending,
    /// A proved block holds the batch: every nonce was consumed (code 0), or the first one
    /// only and the proved usable rest returned to the allocators (a paid refusal).
    Included,
    /// The batch's first nonce is proved consumed, so no attempt can be included any more;
    /// the proved usable rest returned to the allocators.
    FirstNonceConsumed,
}

impl NonceCache {
    /// Hold the ranges of `batch` without a lease, so neither allocator hands out any of their
    /// nonces: a batch restored from storage may still execute. Pinning the same batch again
    /// changes nothing, whatever it now says of its sends, and a range this SDK already
    /// settled for the batch is not held again.
    pub(crate) fn pin_persisted_batch(&self, batch: &PersistedBatchNonces) {
        let mut reservations = self.reservations.0.lock().unwrap();
        let settled = self.reservations.1.lock().unwrap();
        for (contract_id, range) in &batch.ranges {
            let key = IdentityContractPair {
                identity_id: batch.identity_id,
                contract_id: *contract_id,
            };
            if settled.contains(&(batch.intent_id, key)) {
                continue;
            }
            let window = reservations.entry(key).or_default();
            window
                .signed
                .entry(batch.intent_id)
                .or_insert(Signed {
                    range: range.clone(),
                    leases: 0,
                    pinned: false,
                    not_admitted: batch.refused_on_arrival,
                })
                .pinned = true;
            window.highest = window.highest.max(*range.end());
            for nonce in range.clone() {
                window.reusable.remove(&nonce);
            }
        }
    }

    /// Note, for the held ranges of `batch`, whether no node admitted it: `false` when a send
    /// of it starts, `true` once every send ended in a refusal on arrival.
    pub(crate) fn set_persisted_batch_not_admitted(
        &self,
        batch: &PersistedBatchNonces,
        not_admitted: bool,
    ) {
        let mut reservations = self.reservations.0.lock().unwrap();
        for contract_id in batch.ranges.keys() {
            let key = IdentityContractPair {
                identity_id: batch.identity_id,
                contract_id: *contract_id,
            };
            if let Some(signed) = reservations
                .get_mut(&key)
                .and_then(|window| window.signed.get_mut(&batch.intent_id))
            {
                signed.not_admitted = not_admitted;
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
                // A live intent that has not settled its range yet keeps it.
                if let Some(signed) = window.signed.get_mut(&intent_id) {
                    signed.pinned = false;
                    if signed.leases == 0 {
                        window.signed.remove(&intent_id);
                    }
                }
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
    ) -> Result<BatchNonceResolution, Error> {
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
                return Ok(BatchNonceResolution::Included);
            }
            Some((height, _)) => (height, BatchNonceResolution::Included),
            None => {
                let key = pair(first_contract);
                let proof = read_window(sdk, key).await?;
                if !batch_nonce_taken(proof.stored, *first.start(), identity_id, proof.protocol)? {
                    let mut reservations = self.reservations.0.lock().unwrap();
                    reservations.entry(key).or_default().update(key, proof);
                    return Ok(BatchNonceResolution::StillPending);
                }
                (proof.height, BatchNonceResolution::FirstNonceConsumed)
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
            window.signed.remove(&intent_id);
            settled.insert((intent_id, key));
            // A nonce another signed batch holds stays held ([`Window::release`]): it may have
            // been signed with a nonce this one gave back before a restart.
            let usable: Vec<u64> = range
                .clone()
                .skip(usize::from(*contract_id == first_contract))
                .filter(|n| {
                    validate_identity_contract_nonce_against_stored(proof.stored, *n, identity_id)
                        .is_valid()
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
    /// Hold the nonce ranges of `batch`, a batch signed earlier and kept by the caller, so
    /// this SDK hands out none of them, to a batch or to a single transition, until the batch
    /// is resolved: after a restart a batch that may still execute keeps its nonces. The one
    /// nonce still lent is the first of a batch that says no node admitted it
    /// ([`PersistedBatchNonces::refused_on_arrival`]). Pinning the same `intent_id` again
    /// changes nothing.
    pub fn pin_persisted_batch_nonces(&self, batch: &PersistedBatchNonces) {
        self.nonce_cache.pin_persisted_batch(batch);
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
        batch: &PersistedBatchNonces,
        first_contract: Identifier,
        inclusion: Option<(u64, u32)>,
    ) -> Result<BatchNonceResolution, Error> {
        self.nonce_cache.pin_persisted_batch(batch);
        self.nonce_cache
            .reconcile_persisted_batch(
                self,
                batch.intent_id,
                batch.identity_id,
                first_contract,
                &batch.ranges,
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

    /// Lend one transition the lowest first nonce of a batch of `key` that no node admitted
    /// ("Batches no node admitted" on [`NonceCache`]). With none on offer, which is the usual
    /// case, nothing is read and `Ok(Ok(None))` returned. Otherwise the contract window is
    /// read with its proof, as for a range, and a nonce is lent only while that window still
    /// takes it. `Ok(Err(_))` while a registered source of persisted batches is unread.
    pub(super) async fn lend_first_nonce(
        &self,
        sdk: &Sdk,
        key: IdentityContractPair,
    ) -> Result<Result<Option<NonceReservation>, UnreadSource>, Error> {
        let on_offer = |window: &Window| {
            window
                .offered()
                .into_iter()
                .any(|first| window.lends(first, first))
        };
        if !sdk.prove()
            || !self
                .reservations
                .0
                .lock()
                .unwrap()
                .get(&key)
                .is_some_and(on_offer)
        {
            return Ok(Ok(None));
        }
        let proof = read_window(sdk, key).await?;
        let mut entries = self.contract_nonces.lock().await;
        let Ok(mut locks) = self.allocation_locks() else {
            return Ok(Err(UnreadSource));
        };
        let Some(window) = locks.windows.get_mut(&key) else {
            return Ok(Ok(None));
        };
        window.update(key, proof);
        let Some(nonce) = window
            .offered()
            .into_iter()
            .find(|first| window.usable(key, *first) && window.lends(*first, *first))
        else {
            if window.idle() {
                locks.windows.remove(&key);
            }
            return Ok(Ok(None));
        };
        let id = next_reservation_id();
        window.lent.insert(nonce, Some((Instant::now(), id)));
        // A batch that may still execute holds this nonce too, so a refusal of it as used
        // already is never read as another client's ([`NonceCache::is_from_memory`]).
        if let Some(entry) = entries.peek_mut(&key) {
            entry.from_memory_above = entry.from_memory_above.max(nonce);
        }
        tracing::debug!(identity_id = %key.identity_id, contract_id = %key.contract_id, nonce,
            "nonce cache: lent the first nonce of a batch no node admitted");
        Ok(Ok(Some(NonceReservation {
            nonce,
            id,
            previous_last_reservation: None,
            asked_back: true,
        })))
    }

    /// Take back `reservation`, a first nonce lent to a single transition that was never
    /// sent ([`Self::lend_first_nonce`]), so the next transition is lent it. Returns whether
    /// it was still out under this reservation.
    pub(super) fn return_lent_nonce(
        &self,
        key: IdentityContractPair,
        reservation: NonceReservation,
    ) -> bool {
        let mut reservations = self.reservations.0.lock().unwrap();
        let Some(window) = reservations.get_mut(&key) else {
            return false;
        };
        let lent_here = window
            .lent
            .get(&reservation.nonce)
            .is_some_and(|loan| loan.is_some_and(|(_, id)| id == reservation.id));
        if lent_here {
            window.lent.remove(&reservation.nonce);
        }
        lent_here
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
        let high = window
            .highest
            .max(entries.peek(&key).map_or(0, |entry| entry.current_nonce));
        let next = high + 1;
        // The lowest start first: a hole a settled batch returned, or the first nonce of a
        // batch no node admitted, before a new one.
        let mut starts = window.offered();
        starts.extend(window.reusable.iter().copied());
        let Some(range) = starts.into_iter().chain([next]).find_map(|start| {
            let end = start.checked_add(count as u64 - 1)?;
            (window.usable(key, end)
                && (start..=end).all(|n| {
                    n > high
                        || window.reusable.contains(&n)
                        || (window.usable(key, n) && window.lends(n, start))
                }))
            .then_some(start..=end)
        }) else {
            // What the caller can do about it: the batches that hold the window.
            let held = window.signed.len();
            if window.idle() {
                reservations.remove(&key);
            }
            return Err(Error::InvalidRequest(if held == 0 {
                "no contiguous contract nonces in the proved window".into()
            } else {
                format!(
                    "no contiguous contract nonces in the proved window: {held} signed \
                     batches that may still execute hold nonces of it, until a proof ends them"
                )
            }));
        };
        for nonce in range.clone() {
            window.reusable.remove(&nonce);
        }
        // The first nonces the range borrows are out on loan until it is signed or dropped.
        for first in window.offered() {
            if range.contains(&first) {
                window.lent.insert(first, None);
            }
        }
        window.highest = high.max(*range.end());
        window.active_leases += 1;
        Ok(NonceRange {
            cache: self.clone(),
            key,
            nonces: range,
            intent_id: None,
            reconciled: false,
            sent: false,
        })
    }
}

#[cfg(all(test, feature = "mocks"))]
mod tests {
    use super::*;
    use crate::SdkBuilder;
    use dpp::prelude::Identifier;

    /// A batch kept by a caller, with `ranges` on the contract of `key`, that a node may hold.
    fn kept(
        intent_id: [u8; 32],
        key: IdentityContractPair,
        ranges: &BTreeMap<Identifier, RangeInclusive<u64>>,
    ) -> PersistedBatchNonces {
        PersistedBatchNonces {
            intent_id,
            identity_id: key.identity_id,
            ranges: ranges.clone(),
            refused_on_arrival: false,
        }
    }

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
        sdk.pin_persisted_batch_nonces(&kept(intent_id, key, &ranges));
        sdk.pin_persisted_batch_nonces(&kept(intent_id, key, &ranges));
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
                &kept(intent_id, key, &ranges),
                key.contract_id,
                None
            )
            .await
            .unwrap(),
            BatchNonceResolution::StillPending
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
                &kept(intent_id, key, &ranges),
                key.contract_id,
                None
            )
            .await
            .unwrap(),
            BatchNonceResolution::FirstNonceConsumed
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
            sdk.pin_persisted_batch_nonces(&kept([8; 32], key, &ranges));
            // Included at height 50: a success consumed both nonces, a paid refusal the
            // first one only.
            assert_eq!(
                sdk.reconcile_persisted_batch_nonces(
                    &kept([8; 32], key, &ranges),
                    key.contract_id,
                    Some((50, code))
                )
                .await
                .unwrap(),
                BatchNonceResolution::Included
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
        let batch = kept([10; 32], key, &ranges);
        let settle =
            || sdk.reconcile_persisted_batch_nonces(&batch, key.contract_id, Some((50, 10431)));
        assert_eq!(settle().await.unwrap(), BatchNonceResolution::Included);
        let mut taken = sdk.nonce_cache.reserve_range(&sdk, key, 1).await.unwrap();
        taken.expose([41; 32]);
        assert_eq!(taken.nonces, 2..=2);
        // Settled again, as after a write of the resolved record failed: nonce 2 now
        // belongs to another batch and is not handed out a second time.
        assert_eq!(settle().await.unwrap(), BatchNonceResolution::Included);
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
        sdk.pin_persisted_batch_nonces(&kept([11; 32], key, &first));
        sdk.pin_persisted_batch_nonces(&kept(
            [12; 32],
            key,
            &BTreeMap::from([(key.contract_id, 2..=2)]),
        ));
        tip_at(&sdk, key, 1, 60).await;
        sdk.reconcile_persisted_batch_nonces(
            &kept([11; 32], key, &first),
            key.contract_id,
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
                &kept([9; 32], key, &ranges),
                key.contract_id,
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

    /// A batch kept by a caller that said no node admitted it.
    fn refused(
        intent_id: [u8; 32],
        key: IdentityContractPair,
        range: RangeInclusive<u64>,
    ) -> PersistedBatchNonces {
        PersistedBatchNonces {
            refused_on_arrival: true,
            ..kept(intent_id, key, &BTreeMap::from([(key.contract_id, range)]))
        }
    }

    async fn single(sdk: &Sdk, key: IdentityContractPair) -> NonceReservation {
        sdk.nonce_cache
            .reserve_identity_contract_nonce(
                sdk,
                key.identity_id,
                key.contract_id,
                &Default::default(),
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn should_lend_the_first_nonce_of_a_kept_batch_no_node_admitted() {
        let sdk = SdkBuilder::new_mock().build().unwrap();
        let key = IdentityContractPair {
            identity_id: Identifier::new([35; 32]),
            contract_id: Identifier::new([36; 32]),
        };
        tip_at(&sdk, key, 1, 42).await;
        // Restored after a restart: a node may hold batch 13, and none admitted batch 14.
        let held = BTreeMap::from([(key.contract_id, 2..=3)]);
        sdk.pin_persisted_batch_nonces(&kept([13; 32], key, &held));
        sdk.pin_persisted_batch_nonces(&refused([14; 32], key, 4..=6));
        // Pinned again from a record that says otherwise: nothing changes.
        sdk.pin_persisted_batch_nonces(&kept(
            [14; 32],
            key,
            &BTreeMap::from([(key.contract_id, 4..=6)]),
        ));

        let lent = single(&sdk, key).await;
        assert_eq!(
            lent.nonce, 4,
            "the first nonce of batch 14, and none of batch 13"
        );
        assert_eq!(
            single(&sdk, key).await.nonce,
            7,
            "the lent nonce is out, and the rest of batch 14 stays with it"
        );
        // Its transition was never sent: the next one is lent it.
        assert!(
            sdk.nonce_cache
                .release_identity_contract_nonce(key.identity_id, key.contract_id, lent)
                .await
        );
        assert!(
            !sdk.nonce_cache
                .release_identity_contract_nonce(key.identity_id, key.contract_id, lent)
                .await,
            "given back once"
        );
        let again = single(&sdk, key).await;
        assert_eq!(again.nonce, 4);
        // One that may be on its way keeps it for the settle time, and no longer.
        assert_eq!(single(&sdk, key).await.nonce, 8);
        {
            let mut windows = sdk.nonce_cache.reservations.0.lock().unwrap();
            let loan = windows.get_mut(&key).unwrap().lent.get_mut(&4).unwrap();
            let (at, _) = loan.as_mut().unwrap();
            *at = at.checked_sub(RESERVATION_SETTLE_TIME).unwrap();
        }
        assert_eq!(single(&sdk, key).await.nonce, 4);

        // A send of batch 14 starts: its first nonce is lent no more, whatever time passed.
        sdk.nonce_cache
            .set_persisted_batch_not_admitted(&refused([14; 32], key, 4..=6), false);
        sdk.nonce_cache
            .reservations
            .0
            .lock()
            .unwrap()
            .get_mut(&key)
            .unwrap()
            .lent
            .clear();
        assert_eq!(single(&sdk, key).await.nonce, 9);
    }

    #[tokio::test]
    async fn should_not_lend_a_first_nonce_the_proved_window_no_longer_takes() {
        let sdk = SdkBuilder::new_mock().build().unwrap();
        let key = IdentityContractPair {
            identity_id: Identifier::new([37; 32]),
            contract_id: Identifier::new([38; 32]),
        };
        tip_at(&sdk, key, 1, 42).await;
        sdk.pin_persisted_batch_nonces(&refused([15; 32], key, 2..=4));
        // Another client, or the batch itself, used nonce 2 meanwhile.
        tip_at(&sdk, key, 2, 43).await;
        assert_eq!(single(&sdk, key).await.nonce, 5);
    }

    #[tokio::test]
    async fn should_take_a_range_over_refused_batches_only_from_their_first_nonce() {
        let sdk = SdkBuilder::new_mock().build().unwrap();
        let key = IdentityContractPair {
            identity_id: Identifier::new([39; 32]),
            contract_id: Identifier::new([40; 32]),
        };
        tip_at(&sdk, key, 1, 42).await;
        sdk.pin_persisted_batch_nonces(&refused([16; 32], key, 2..=5));
        sdk.pin_persisted_batch_nonces(&refused([17; 32], key, 6..=9));
        let held = BTreeMap::from([(key.contract_id, 10..=11)]);
        sdk.pin_persisted_batch_nonces(&kept([18; 32], key, &held));
        let cache = &sdk.nonce_cache;

        // Six nonces: all of batch 16 and the start of batch 17, whose first nonce it takes
        // too. It shares a nonce with each, so neither can be included beside it.
        let mut wide = cache.reserve_range(&sdk, key, 6).await.unwrap();
        assert_eq!(wide.nonces, 2..=7);
        // While it is being signed the first nonces it borrowed are out.
        assert_eq!(single(&sdk, key).await.nonce, 12);
        assert_eq!(
            cache.reserve_range(&sdk, key, 1).await.unwrap().nonces,
            13..=13
        );
        // Signed, it holds them as its own: a node may come to hold it.
        wide.expose([44; 32]);
        assert_eq!(single(&sdk, key).await.nonce, 13);
        // Given up unsent, it lends its own first nonce, and with it what it borrowed.
        drop(wide);
        assert_eq!(
            cache.reserve_range(&sdk, key, 8).await.unwrap().nonces,
            2..=9
        );
        // Nine would run into batch 18, which a node may hold: nothing of it is shared.
        assert_eq!(
            cache.reserve_range(&sdk, key, 9).await.unwrap().nonces,
            14..=22
        );
    }

    #[tokio::test]
    async fn should_return_the_rest_of_a_dropped_batch_once_its_first_nonce_is_proved_taken() {
        let sdk = SdkBuilder::new_mock().build().unwrap();
        let key = IdentityContractPair {
            identity_id: Identifier::new([45; 32]),
            contract_id: Identifier::new([46; 32]),
        };
        tip_at(&sdk, key, 1, 42).await;
        let cache = &sdk.nonce_cache;
        // Signed, sent and dropped without a word of what became of it.
        let mut sent = cache.reserve_range(&sdk, key, 4).await.unwrap();
        sent.expose([47; 32]);
        sent.sending();
        drop(sent);
        assert_eq!(
            cache.reserve_range(&sdk, key, 1).await.unwrap().nonces,
            6..=6,
            "a node may hold it: nothing of it is lent"
        );
        // A block refused it with a fee: nonce 2 is used, and 3 to 5 are proved usable.
        tip_at(&sdk, key, 2, 43).await;
        assert_eq!(
            cache.reserve_range(&sdk, key, 3).await.unwrap().nonces,
            3..=5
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
        first.expose([42; 32]);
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
        live.expose([43; 32]);
        set_tip(3).await;
        drop(cache.reserve_range(&sdk, key, 1).await.unwrap());
        assert!(present(), "the proved tip caught up but the lease is live");
        drop(live);
        assert!(!present());
        assert!(cache.reserve_range(&sdk, key, usize::MAX).await.is_err());
        assert!(!present(), "a failed reservation left no lease");
    }
}
