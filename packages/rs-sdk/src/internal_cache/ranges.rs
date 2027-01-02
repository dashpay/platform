//! Reservations survive expiry and LRU eviction. Reuse requires proof that
//! the batch cannot execute again and that each returned nonce is still usable.
//! The one exception is a batch no node admitted, whose first nonce is lent
//! ("Batches no node admitted" on [`NonceCache`]).
use super::persisted::{PersistedBatchNonces, RestoredSources, UnreadSource};
use super::{
    next_reservation_id, IdentityContractPair, NonceCache, NonceCacheEntry, NonceReservation,
    ReservationKind, IDENTITY_NONCE_VALUE_FILTER, RESERVATION_SETTLE_TIME,
};
use crate::platform::transition::outcome::batch_nonce_taken;
use crate::platform::Fetch;
use crate::{Error, Sdk};
use dpp::identity::identity_nonce::validate_identity_contract_nonce_against_stored;
use dpp::prelude::Identifier;
use drive_proof_verifier::types::IdentityContractNonceFetcher;
use std::borrow::Borrow;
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
    /// The batch's intent is held, so its holder may send it at any time. Nothing of it is
    /// lent meanwhile, so no second intent of the same bytes can exist.
    leased: bool,
    /// A record the caller keeps holds the range ([`NonceCache::pin_persisted_batch`]).
    pinned: bool,
    /// The sends of the batch, through any handle or record of it, that started and did not
    /// end in a definite refusal on arrival: one under way, cancelled, without a clear answer
    /// or taken by a node. Only the refusal of that very send takes one off, so nothing later
    /// undoes an earlier send a node may have admitted. A batch restored from a record that
    /// does not say that every send was refused counts one.
    open_sends: usize,
    /// A send of the batch ended in a definite refusal on arrival.
    refused: bool,
}

impl Signed {
    /// Whether the batch's first nonce here is lent ("Batches no node admitted" on
    /// [`NonceCache`]): nobody holds its intent, no node may hold the batch, and it was
    /// refused or no record is left that could send it.
    fn lends(&self) -> bool {
        !self.leased && self.open_sends == 0 && (self.refused || !self.pinned)
    }
}

/// How a nonce is out: to a range not signed yet, or to a single transition that borrowed it,
/// since when and under which reservation.
#[derive(Debug, Clone, Copy)]
enum Loan {
    Unsigned,
    Single(Instant, u64),
}

impl Loan {
    /// Whether the single transition that borrowed the nonce had [`RESERVATION_SETTLE_TIME`]
    /// to reach Platform. A range not signed yet keeps its nonces whatever time passes.
    fn settled(&self) -> bool {
        matches!(self, Self::Single(at, _) if at.elapsed() >= RESERVATION_SETTLE_TIME)
    }
}

#[derive(Default)]
struct Window {
    active_leases: usize,
    /// The signed batches that hold nonces of this window, by intent id.
    signed: BTreeMap<[u8; 32], Signed>,
    /// The nonces out without a signed batch of their own: those of ranges not signed yet,
    /// and the first nonces lent to single transitions. A loan outlives the batch it is of:
    /// that one's settlement returns nothing that is out.
    lent: BTreeMap<u64, Loan>,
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

    /// Whether `nonce` is out. With `reuse`, one borrowed by a single transition that had its
    /// time to reach Platform is not.
    fn is_out(&self, nonce: u64, reuse: bool) -> bool {
        self.lent
            .get(&nonce)
            .is_some_and(|loan| !(reuse && loan.settled()))
    }

    /// Whether `nonce`, at or below the highest one handed out, goes to a range that starts at
    /// `start`: the window takes it, it is not out, and no signed batch holds it, or no node
    /// admitted any that does and the range takes the first nonce of each. Sharing its first
    /// nonce is what rules a holder out: once the range used that nonce, no block takes it.
    fn available(&self, key: IdentityContractPair, nonce: u64, start: u64, reuse: bool) -> bool {
        if !self.usable(key, nonce) || self.is_out(nonce, reuse) {
            return false;
        }
        if !self.holds(nonce) {
            // One still in `lent` here was lent by a batch that is over.
            return self.reusable.contains(&nonce) || self.lent.contains_key(&nonce);
        }
        self.signed
            .values()
            .filter(|signed| signed.range.contains(&nonce))
            .all(|signed| {
                let first = *signed.range.start();
                signed.lends() && first >= start && !self.is_out(first, reuse)
            })
    }

    /// The first nonces of the batches no node admitted, but for those proved taken.
    fn offered(&self, key: IdentityContractPair) -> BTreeSet<u64> {
        self.signed
            .values()
            .filter(|signed| signed.lends())
            .map(|signed| *signed.range.start())
            .filter(|first| !self.taken(key, *first))
            .collect()
    }

    /// Whether a proved read could find a nonce to lend to a single transition, `next` being
    /// the new one it would take otherwise. The proof held may be old: a nonce not handed out
    /// that it takes, Platform still takes.
    fn may_lend(&self, key: IdentityContractPair, next: u64) -> bool {
        self.offered(key)
            .iter()
            .any(|first| !self.is_out(*first, false))
            || (self.lent.values().any(Loan::settled) && !self.usable(key, next))
    }

    /// The nonce to lend to a single transition, `next` being the new one it would take
    /// otherwise: the lowest first nonce of a batch no node admitted that is not out. One that
    /// is out is lent again only when Platform would refuse `next` as too far ahead and its
    /// borrower had its time, the rule of every other single nonce ("Accepted window" on
    /// [`NonceCache`]).
    fn to_lend(&self, key: IdentityContractPair, next: u64) -> Option<u64> {
        let offered = self.offered(key);
        let lowest = |candidates: BTreeSet<u64>, reuse| {
            candidates
                .into_iter()
                .find(|nonce| self.available(key, *nonce, *nonce, reuse))
        };
        lowest(offered.clone(), false).or_else(|| {
            if self.usable(key, next) {
                return None;
            }
            lowest(
                offered
                    .into_iter()
                    .chain(self.lent.keys().copied())
                    .collect(),
                true,
            )
        })
    }

    /// The nonces of `range`, not signed yet, are no longer out for it: it was signed, and
    /// holds them as a batch, or was given up.
    /// The loans it took over are as before it.
    fn end_unsigned_loans(
        &mut self,
        key: IdentityContractPair,
        range: &RangeInclusive<u64>,
        taken_over: Vec<(u64, Loan)>,
    ) {
        self.lent
            .retain(|nonce, loan| !matches!(loan, Loan::Unsigned) || !range.contains(nonce));
        for (nonce, loan) in taken_over {
            if self.usable(key, nonce) {
                self.lent.insert(nonce, loan);
            }
        }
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
                !signed.leased && !signed.pinned && self.taken(key, *signed.range.start())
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
                .filter(|nonce| self.usable(key, *nonce))
                .collect();
            self.release(rest, None);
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
        // A loan is over once the window no longer takes the nonce.
        self.lent.retain(|n, _| {
            validate_identity_contract_nonce_against_stored(proof.stored, *n, key.identity_id)
                .is_valid()
        });
        self.settle_unheld(key);
    }

    /// Give the tail back to both allocators. Only the range allocator can
    /// reuse interior holes, after checking their latest proved window. A nonce
    /// a signed batch holds stays with it, and one that is out with who has it.
    fn release(&mut self, nonces: impl IntoIterator<Item = u64>, singleton: Option<u64>) {
        let free: Vec<u64> = nonces
            .into_iter()
            .filter(|nonce| !self.holds(*nonce) && !self.lent.contains_key(nonce))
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
    /// The loans to single transitions that the range took over because nothing else fit: put
    /// back once it is signed or dropped, since their borrowers may still be on their way.
    taken_over: Vec<(u64, Loan)>,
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
                let taken_over = std::mem::take(&mut self.taken_over);
                window.end_unsigned_loans(self.key, &self.nonces, taken_over);
                window.release(self.nonces.clone(), singleton);
            }
            // The signed batch keeps its nonces, with no handle left to settle them through:
            // the window does it from the proofs it reads.
            Some(intent_id) => {
                if let Some(signed) = window.signed.get_mut(&intent_id) {
                    signed.leased = false;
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
        let taken_over = std::mem::take(&mut self.taken_over);
        window.end_unsigned_loans(self.key, &self.nonces, taken_over);
        let signed = window.signed.entry(intent_id).or_insert(Signed {
            range: self.nonces.clone(),
            leased: true,
            pinned: false,
            open_sends: 0,
            refused: false,
        });
        // The same bytes signed again, over the nonces a batch no node admitted lent, are that
        // batch: what is known of its sends stands.
        signed.leased = true;
    }

    /// A send of the batch starts: a node may hold it from here on, and its first nonce is
    /// lent no more, unless [`Self::send_refused`] ends this send.
    pub(crate) fn send_started(&self) {
        if let Some(intent_id) = self.intent_id {
            self.cache.send_started(intent_id, self.key);
        }
    }

    /// The send started last ended in a definite refusal on arrival, or before anything left
    /// the client.
    pub(crate) fn send_refused(&self) {
        if let Some(intent_id) = self.intent_id {
            self.cache.send_refused(intent_id, self.key);
        }
    }

    /// Whether the batch was sent and every send of it, through this handle or any other,
    /// ended in a definite refusal on arrival. `false` once the batch is settled here.
    pub(crate) fn refused_on_arrival(&self) -> bool {
        self.intent_id
            .is_some_and(|intent_id| self.cache.refused_on_arrival(intent_id, self.key))
    }

    /// The batch is over and this window no longer holds the range for it. Returns no nonce,
    /// and whether this call ended it: the settlement of its record may have done so and
    /// returned its nonces, which may be handed out since.
    fn end(&mut self, window: &mut Window) -> bool {
        self.reconciled = true;
        let Some(intent_id) = self.intent_id else {
            return false;
        };
        let Some(signed) = window.signed.remove(&intent_id) else {
            return false;
        };
        if signed.pinned {
            self.mark_settled();
        }
        true
    }

    /// Have a record the caller keeps of the batch neither hold nor return its nonces again.
    /// Marked only for a batch that is pinned or whose settlement returned nonces: for any
    /// other there is nothing left to return twice, and a mark is kept for the SDK's life.
    fn mark_settled(&self) {
        if let Some(intent_id) = self.intent_id {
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
        self.reconciled = true;
        if let Some(window) = reservations.get_mut(&self.key) {
            self.end(window);
        }
    }

    /// Once the first nonce here is permanently unavailable, neither form can land
    /// again, on whichever of the batch's contracts that is: a node checks the nonce
    /// of every item. The same proof also tells us which later nonces remain usable.
    pub(crate) async fn reconcile_barrier(&mut self, sdk: &Sdk) -> Result<Option<u64>, Error> {
        self.reconcile(sdk, None, false).await
    }

    /// Settle the range of a batch proved over at `height`. `first_used` when a block
    /// refused the batch with a fee and this is the contract of its first item, whose
    /// nonce that used.
    pub(crate) async fn reconcile_after(
        &mut self,
        sdk: &Sdk,
        height: u64,
        first_used: bool,
    ) -> Result<(), Error> {
        if self.reconciled {
            return Ok(());
        }
        if first_used && self.nonces.start() == self.nonces.end() {
            self.used();
            return Ok(());
        }
        self.reconcile(sdk, Some(height), first_used).await?;
        Ok(())
    }

    /// With no known inclusion or barrier height, establish the barrier here
    /// before returning any nonce to either allocator.
    async fn reconcile(
        &mut self,
        sdk: &Sdk,
        minimum_height: Option<u64>,
        first_used: bool,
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
        if !self.end(window) {
            return Ok(Some(proof.height));
        }
        let usable: Vec<u64> = self
            .nonces
            .clone()
            .skip(usize::from(first_used))
            .filter(|n| window.usable(self.key, *n))
            .collect();
        if !usable.is_empty() {
            self.mark_settled();
        }
        window.release(usable, Some(singleton));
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
    /// The batch's first nonce on every contract is still usable: the batch may still
    /// execute, and its ranges stay held. Nothing returned.
    StillPending,
    /// A proved block holds the batch: every nonce was consumed (code 0), or the first one
    /// only and the proved usable rest returned to the allocators (a paid refusal).
    Included,
    /// The batch's first nonce on one of its contracts is proved consumed, so no attempt can
    /// be included any more; the proved usable rest returned to the allocators. By whom it
    /// was consumed is not proved: the batch may itself have executed, or have been refused
    /// with a fee. A lookup that finds no receipt does not rule that out, so sign its items
    /// again only once it is known that it did not execute.
    FirstNonceConsumed,
}

/// `ranges`, one per contract, that of `first_contract` first: the one a block that holds the
/// batch uses a nonce of in every case.
pub(crate) fn first_contract_first<R>(
    ranges: impl IntoIterator<Item = (impl Borrow<Identifier>, R)>,
    first_contract: Identifier,
) -> Vec<(Identifier, R)> {
    let mut ordered: Vec<_> = ranges
        .into_iter()
        .map(|(contract_id, range)| (*contract_id.borrow(), range))
        .collect();
    ordered.sort_by_key(|(contract_id, _)| *contract_id != first_contract);
    ordered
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
                    leased: false,
                    pinned: false,
                    open_sends: usize::from(!batch.refused_on_arrival),
                    refused: batch.refused_on_arrival,
                })
                .pinned = true;
            window.highest = window.highest.max(*range.end());
            for nonce in range.clone() {
                window.reusable.remove(&nonce);
            }
        }
    }

    /// Change what the window of `key` keeps of the batch `intent_id`, if it holds it.
    fn note_send(
        &self,
        intent_id: [u8; 32],
        key: IdentityContractPair,
        note: impl FnOnce(&mut Signed),
    ) {
        let mut reservations = self.reservations.0.lock().unwrap();
        if let Some(signed) = reservations
            .get_mut(&key)
            .and_then(|window| window.signed.get_mut(&intent_id))
        {
            note(signed);
        }
    }

    /// A send of the batch `intent_id` starts ([`Signed::open_sends`]).
    pub(super) fn send_started(&self, intent_id: [u8; 32], key: IdentityContractPair) {
        self.note_send(intent_id, key, |signed| signed.open_sends += 1);
    }

    /// A send of the batch `intent_id` that started ended in a definite refusal on arrival.
    pub(super) fn send_refused(&self, intent_id: [u8; 32], key: IdentityContractPair) {
        self.note_send(intent_id, key, |signed| {
            signed.open_sends = signed.open_sends.saturating_sub(1);
            signed.refused = true;
        });
    }

    /// Whether every send of the batch `intent_id`, and at least one, ended in a definite
    /// refusal on arrival. `false` when the window of `key` does not hold the batch.
    pub(super) fn refused_on_arrival(
        &self,
        intent_id: [u8; 32],
        key: IdentityContractPair,
    ) -> bool {
        self.reservations
            .0
            .lock()
            .unwrap()
            .get(&key)
            .and_then(|window| window.signed.get(&intent_id))
            .is_some_and(|signed| signed.refused && signed.open_sends == 0)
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
                    if !signed.leased {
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
    /// first nonce on each contract is read, `first_contract` first: while all are usable
    /// nothing changes. A paid refusal or a consumed first nonce returns the proved usable
    /// nonces, read at or above that height, and unpins the batch. Each range is settled once:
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
        if !ranges.contains_key(&first_contract) {
            return Err(Error::InvalidRequest(
                "the first contract holds no range of the batch".into(),
            ));
        }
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
                let mut barrier = None;
                for (contract_id, range) in first_contract_first(ranges, first_contract) {
                    let key = pair(contract_id);
                    let proof = read_window(sdk, key).await?;
                    if batch_nonce_taken(proof.stored, *range.start(), identity_id, proof.protocol)?
                    {
                        barrier = Some(proof.height);
                        break;
                    }
                    let mut reservations = self.reservations.0.lock().unwrap();
                    reservations.entry(key).or_default().update(key, proof);
                }
                let Some(height) = barrier else {
                    return Ok(BatchNonceResolution::StillPending);
                };
                (height, BatchNonceResolution::FirstNonceConsumed)
            }
        };
        // A block that refused the batch with a fee used the first item's nonce.
        let first_used = |contract_id| inclusion.is_some() && contract_id == first_contract;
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
                .skip(usize::from(first_used(*contract_id)))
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
    /// it the first nonce on each contract is read, beginning with `first_contract`, the
    /// contract of the batch's first item: while all are usable the batch may still execute
    /// and stays pinned, and one proved consumed rules it out. Only nonces proved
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
        if !sdk.prove() {
            return Ok(Ok(None));
        }
        // The new nonce the transition would take, were none lent to it.
        let next = |window: &Window, entry: Option<&NonceCacheEntry>| {
            window
                .highest
                .max(entry.map_or(0, |entry| entry.current_nonce))
                + 1
        };
        {
            let entries = self.contract_nonces.lock().await;
            let reservations = self.reservations.0.lock().unwrap();
            if !reservations
                .get(&key)
                .is_some_and(|window| window.may_lend(key, next(window, entries.peek(&key))))
            {
                return Ok(Ok(None));
            }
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
        let Some(nonce) = window.to_lend(key, next(window, entries.peek(&key))) else {
            if window.idle() {
                locks.windows.remove(&key);
            }
            return Ok(Ok(None));
        };
        let id = next_reservation_id();
        window.lent.insert(nonce, Loan::Single(Instant::now(), id));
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
            kind: ReservationKind::Lent,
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
            .is_some_and(|loan| matches!(loan, Loan::Single(_, id) if *id == reservation.id));
        if lent_here {
            window.lent.remove(&reservation.nonce);
            // The batch it was of may be over meanwhile: then it is a hole like any other.
            window.release([reservation.nonce], None);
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
        // A nonce a single transition borrowed is taken only when that one had its time and
        // Platform would refuse a new range of this length as too far ahead: what
        // [`Window::to_lend`] asks for one nonce.
        let find = |reuse: bool| {
            let mut starts = window.offered(key);
            starts.extend(window.reusable.iter().copied());
            if reuse {
                starts.extend(window.lent.keys().copied());
            }
            starts.into_iter().chain([next]).find_map(|start| {
                let end = start.checked_add(count as u64 - 1)?;
                (window.usable(key, end)
                    && (start..=end).all(|n| n > high || window.available(key, n, start, reuse)))
                .then_some(start..=end)
            })
        };
        let Some(range) = find(false).or_else(|| find(true)) else {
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
                     batches that may still execute hold nonces of it, until a proof ends \
                     them, or until their intents are dropped if nodes refused them"
                )
            }));
        };
        // Out until the range is signed or dropped, so a batch it borrows from that is settled
        // meanwhile returns none of them.
        let mut taken_over = Vec::new();
        for nonce in range.clone() {
            window.reusable.remove(&nonce);
            if let Some(loan) = window.lent.insert(nonce, Loan::Unsigned) {
                taken_over.push((nonce, loan));
            }
        }
        // A range from below `high` raises nothing: the counter of the single nonces stays in
        // their own entry, which starts again from Platform's nonce ("Accepted window" on
        // [`NonceCache`]), where a floor taken from it here never would.
        window.highest = window.highest.max(*range.end());
        window.active_leases += 1;
        Ok(NonceRange {
            cache: self.clone(),
            key,
            nonces: range,
            intent_id: None,
            reconciled: false,
            taken_over,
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
        // One that may be on its way keeps it, also once the settle time is over: there are
        // new nonces left.
        assert_eq!(single(&sdk, key).await.nonce, 8);
        let_loans_settle(&sdk, key);
        assert_eq!(single(&sdk, key).await.nonce, 9);
        for expected in 10..=25 {
            assert_eq!(single(&sdk, key).await.nonce, expected);
        }
        // Platform would refuse 26: the borrower had its time, so its nonce is lent again.
        assert_eq!(single(&sdk, key).await.nonce, 4);
        assert_eq!(single(&sdk, key).await.nonce, 26, "and is out again");

        // A send of batch 14 starts: its first nonce is lent no more.
        let_loans_settle(&sdk, key);
        sdk.nonce_cache.send_started([14; 32], key);
        assert_eq!(single(&sdk, key).await.nonce, 27);
    }

    /// Have every single transition that borrowed a nonce of `key` had its time.
    fn let_loans_settle(sdk: &Sdk, key: IdentityContractPair) {
        let mut windows = sdk.nonce_cache.reservations.0.lock().unwrap();
        for loan in windows.get_mut(&key).unwrap().lent.values_mut() {
            if let Loan::Single(at, _) = loan {
                *at = at.checked_sub(RESERVATION_SETTLE_TIME).unwrap();
            }
        }
    }

    #[tokio::test]
    async fn should_lend_nothing_of_a_batch_an_earlier_send_of_which_may_have_been_admitted() {
        let sdk = SdkBuilder::new_mock().build().unwrap();
        let key = IdentityContractPair {
            identity_id: Identifier::new([48; 32]),
            contract_id: Identifier::new([49; 32]),
        };
        tip_at(&sdk, key, 1, 42).await;
        let cache = &sdk.nonce_cache;
        // Restored with a history nobody knows: a later refusal says nothing of it.
        let unknown = BTreeMap::from([(key.contract_id, 2..=3)]);
        sdk.pin_persisted_batch_nonces(&kept([50; 32], key, &unknown));
        cache.send_started([50; 32], key);
        cache.send_refused([50; 32], key);
        assert!(!cache.refused_on_arrival([50; 32], key));
        assert_eq!(single(&sdk, key).await.nonce, 4);

        // Restored as refused, and refused again: still lent.
        sdk.pin_persisted_batch_nonces(&refused([51; 32], key, 5..=6));
        cache.send_started([51; 32], key);
        assert!(!cache.refused_on_arrival([51; 32], key));
        cache.send_refused([51; 32], key);
        assert!(cache.refused_on_arrival([51; 32], key));
        assert_eq!(single(&sdk, key).await.nonce, 5);
    }

    /// Nothing of a batch is lent while its intent is held, so no second handle of the same
    /// bytes comes to be. Signed again after the first was dropped, they are the same batch,
    /// and what is known of its sends stands.
    #[tokio::test]
    async fn should_lend_nothing_of_a_batch_whose_handle_is_held() {
        let sdk = SdkBuilder::new_mock().build().unwrap();
        let key = IdentityContractPair {
            identity_id: Identifier::new([52; 32]),
            contract_id: Identifier::new([53; 32]),
        };
        tip_at(&sdk, key, 1, 42).await;
        let cache = &sdk.nonce_cache;
        let mut first = cache.reserve_range(&sdk, key, 2).await.unwrap();
        first.expose([54; 32]);
        first.send_started();
        first.send_refused();
        assert!(first.refused_on_arrival());
        assert_eq!(
            cache.reserve_range(&sdk, key, 2).await.unwrap().nonces,
            4..=5
        );
        drop(first);

        let mut again = cache.reserve_range(&sdk, key, 2).await.unwrap();
        assert_eq!(again.nonces, 2..=3);
        again.expose([54; 32]);
        assert!(again.refused_on_arrival(), "the earlier send was refused");
        assert_eq!(single(&sdk, key).await.nonce, 4);
        // Sent again, and a node takes it: nothing of it is lent any more.
        again.send_started();
        drop(again);
        assert_eq!(single(&sdk, key).await.nonce, 5);
    }

    /// A batch is settled through its intent or its kept record, once: the first returns its
    /// nonces, and the other finds them gone, whoever has them by then.
    #[tokio::test]
    async fn should_return_the_nonces_of_a_batch_and_its_record_once() {
        let sdk = SdkBuilder::new_mock().build().unwrap();
        let key = IdentityContractPair {
            identity_id: Identifier::new([60; 32]),
            contract_id: Identifier::new([61; 32]),
        };
        tip_at(&sdk, key, 1, 42).await;
        let cache = &sdk.nonce_cache;
        let mut first = cache.reserve_range(&sdk, key, 1).await.unwrap();
        first.expose([62; 32]);
        assert_eq!(first.nonces, 2..=2);

        let settled = || cache.reservations.1.lock().unwrap().len();
        // The batch is over by its nonce on another contract; nonce 2 was never used here.
        first.reconcile_after(&sdk, 42, false).await.unwrap();
        let single = single(&sdk, key).await;
        assert_eq!(single.nonce, 2);
        assert_eq!(single.kind, ReservationKind::Counted);
        // A record of the batch does not return it again.
        sdk.reconcile_persisted_batch_nonces(
            &refused([62; 32], key, 2..=2),
            key.contract_id,
            Some((42, 10431)),
        )
        .await
        .unwrap();
        assert_eq!(settled(), 1);
        let mut next = cache.reserve_range(&sdk, key, 1).await.unwrap();
        assert_eq!(next.nonces, 3..=3);

        // A batch no record is kept of, settled with nothing to return, leaves no mark.
        next.expose([66; 32]);
        next.used();
        drop(next);
        assert_eq!(settled(), 1);
    }

    /// Single nonces counted past the window do not become a floor for good when a range is
    /// taken from below them: their counter starts again from Platform's nonce, as it does
    /// without a batch.
    #[tokio::test]
    async fn should_not_keep_the_single_counter_as_a_floor_after_a_borrowed_range() {
        let sdk = SdkBuilder::new_mock().build().unwrap();
        let key = IdentityContractPair {
            identity_id: Identifier::new([67; 32]),
            contract_id: Identifier::new([68; 32]),
        };
        tip_at(&sdk, key, 1, 42).await;
        sdk.pin_persisted_batch_nonces(&refused([69; 32], key, 2..=3));
        assert_eq!(single(&sdk, key).await.nonce, 2);
        for expected in 4..=30 {
            assert_eq!(single(&sdk, key).await.nonce, expected);
        }
        let_loans_settle(&sdk, key);
        let cache = &sdk.nonce_cache;
        let range = cache.reserve_range(&sdk, key, 2).await.unwrap();
        assert_eq!(range.nonces, 2..=3);
        drop(range);

        assert_eq!(
            single(&sdk, key).await.nonce,
            2,
            "its borrower had its time"
        );
        {
            let mut entries = cache.contract_nonces.lock().await;
            let entry = entries.get_mut(&key).unwrap();
            entry.last_reservation = Instant::now().checked_sub(RESERVATION_SETTLE_TIME);
        }
        assert_eq!(single(&sdk, key).await.nonce, 4);
    }

    /// A range that fits nowhere else takes a nonce whose borrower had its time. Dropped
    /// unsigned, it leaves the loan as it was.
    #[tokio::test]
    async fn should_put_a_loan_back_when_the_range_that_took_it_over_is_dropped() {
        let sdk = SdkBuilder::new_mock().build().unwrap();
        let key = IdentityContractPair {
            identity_id: Identifier::new([63; 32]),
            contract_id: Identifier::new([64; 32]),
        };
        tip_at(&sdk, key, 1, 42).await;
        sdk.pin_persisted_batch_nonces(&refused([65; 32], key, 2..=6));
        assert_eq!(single(&sdk, key).await.nonce, 2);
        for expected in 7..=22 {
            assert_eq!(single(&sdk, key).await.nonce, expected);
        }
        let cache = &sdk.nonce_cache;
        // 23 to 25 are left, too few, and the borrower of 2 may still be on its way.
        assert!(cache.reserve_range(&sdk, key, 5).await.is_err());
        let_loans_settle(&sdk, key);
        let range = cache.reserve_range(&sdk, key, 5).await.unwrap();
        assert_eq!(range.nonces, 2..=6);
        drop(range);
        assert_eq!(
            cache.reserve_range(&sdk, key, 1).await.unwrap().nonces,
            23..=23
        );
        assert_eq!(single(&sdk, key).await.nonce, 23);
    }

    /// A batch of two contracts is over once its first nonce on either is used. What it lent
    /// on the other is still out: the settlement returns the rest and not that.
    #[tokio::test]
    async fn should_keep_a_lent_nonce_out_when_its_batch_is_settled_through_another_contract() {
        let sdk = SdkBuilder::new_mock().build().unwrap();
        let identity_id = Identifier::new([55; 32]);
        let pair = |contract: u8| IdentityContractPair {
            identity_id,
            contract_id: Identifier::new([contract; 32]),
        };
        let (a, b, c) = (pair(56), pair(57), pair(58));
        for key in [a, b, c] {
            tip_at(&sdk, key, 1, 42).await;
        }
        let cache = &sdk.nonce_cache;
        let batch = PersistedBatchNonces {
            intent_id: [59; 32],
            identity_id,
            ranges: [a, b, c].map(|key| (key.contract_id, 2..=4)).into(),
            refused_on_arrival: true,
        };
        sdk.pin_persisted_batch_nonces(&batch);
        let on_a = single(&sdk, a).await;
        let on_b = single(&sdk, b).await;
        assert_eq!((on_a.nonce, on_b.nonce), (2, 2));
        // A range not signed yet borrows all of the batch's range on the third contract.
        let unsigned = cache.reserve_range(&sdk, c, 3).await.unwrap();
        assert_eq!(unsigned.nonces, 2..=4);
        assert_eq!(
            sdk.reconcile_persisted_batch_nonces(&batch, a.contract_id, None)
                .await
                .unwrap(),
            BatchNonceResolution::StillPending
        );

        // Only the write on the second contract lands: the batch is over on all three.
        for key in [a, c] {
            tip_at(&sdk, key, 1, 43).await;
        }
        tip_at(&sdk, b, 2, 43).await;
        assert_eq!(
            sdk.reconcile_persisted_batch_nonces(&batch, a.contract_id, None)
                .await
                .unwrap(),
            BatchNonceResolution::FirstNonceConsumed
        );
        // On the first contract nonce 2 is still with the write that borrowed it.
        assert_eq!(cache.reserve_range(&sdk, a, 2).await.unwrap().nonces, 3..=4);
        assert!(single(&sdk, a).await.nonce > 2);
        // On the third nothing of the unsigned range was returned under it.
        assert_eq!(cache.reserve_range(&sdk, c, 1).await.unwrap().nonces, 5..=5);
        drop(unsigned);
        assert_eq!(cache.reserve_range(&sdk, c, 3).await.unwrap().nonces, 2..=4);
        // The write on the first contract was never sent: its nonce is a hole like any other.
        assert!(cache.return_lent_nonce(a, on_a));
        assert_eq!(cache.reserve_range(&sdk, a, 1).await.unwrap().nonces, 2..=2);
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
        sent.send_started();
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
