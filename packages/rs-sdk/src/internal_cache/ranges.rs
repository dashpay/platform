//! Reservations survive expiry and LRU eviction. Only a verified inclusion can
//! turn submitted nonces into candidates for reuse.
use super::{IdentityContractPair, NonceCache, IDENTITY_NONCE_VALUE_FILTER};
use crate::platform::Fetch;
use crate::{Error, Sdk};
use dpp::identity::identity_nonce::validate_identity_contract_nonce_against_stored;
use drive_proof_verifier::types::IdentityContractNonceFetcher;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Window {
    highest: u64,
    reusable: BTreeSet<u64>,
    proof_height: u64,
    proved_tip: u64,
}

impl Window {
    fn update(
        &mut self,
        key: IdentityContractPair,
        stored: Option<u64>,
        height: u64,
    ) -> Result<(), Error> {
        if height < self.proof_height {
            return Err(Error::InvalidProvedResponse(
                "stale contract nonce proof".into(),
            ));
        }
        self.proof_height = height;
        self.proved_tip = stored.unwrap_or_default() & IDENTITY_NONCE_VALUE_FILTER;
        self.highest = self.highest.max(self.proved_tip);
        self.reusable.retain(|n| {
            validate_identity_contract_nonce_against_stored(stored, *n, key.identity_id).is_valid()
        });
        Ok(())
    }

    /// Give the tail back to both allocators. Only the range allocator can
    /// reuse interior holes, after checking their latest proved window.
    fn release(&mut self, nonces: impl IntoIterator<Item = u64>, singleton: Option<u64>) {
        self.reusable.extend(nonces);
        if singleton.is_none_or(|current| current > self.highest) {
            return;
        }
        while self.highest > self.proved_tip && self.reusable.remove(&self.highest) {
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
        if !self.exposed {
            // Drop cannot await. If the LRU is busy, keep all returned nonces
            // as interior holes until a subsequent range read.
            let entries = self.cache.contract_nonces.try_lock().ok();
            let singleton = entries
                .as_ref()
                .map(|cache| cache.peek(&self.key).map_or(0, |entry| entry.current_nonce));
            let mut reservations = self.cache.reservations.0.lock().unwrap();
            let window = reservations.entry(self.key).or_default();
            window.release(self.nonces.clone(), singleton);
        }
    }
}

impl NonceRange {
    pub(crate) fn expose(&mut self) {
        self.exposed = true;
    }

    /// The receipt accounts for the first nonce in wire order. For the rest,
    /// only a proof at or after inclusion can show which holes remain usable.
    pub(crate) async fn reconcile_paid_refusal(
        &mut self,
        sdk: &Sdk,
        height: u64,
        first_contract: bool,
    ) -> Result<(), Error> {
        if self.reconciled || (first_contract && self.nonces.start() == self.nonces.end()) {
            return Ok(());
        }
        let (stored, at) = read_window(sdk, self.key).await?;
        let entries = self.cache.contract_nonces.lock().await;
        let singleton = entries
            .peek(&self.key)
            .map_or(0, |entry| entry.current_nonce);
        let mut reservations = self.cache.reservations.0.lock().unwrap();
        let window = reservations.entry(self.key).or_default();
        if at < height {
            return Err(Error::InvalidProvedResponse(
                "contract nonce proof predates inclusion".into(),
            ));
        }
        window.update(self.key, stored, at)?;
        let usable = |n| {
            validate_identity_contract_nonce_against_stored(stored, n, self.key.identity_id)
                .is_valid()
        };
        window.release(
            self.nonces
                .clone()
                .skip(usize::from(first_contract))
                .filter(|n| usable(*n)),
            Some(singleton),
        );
        self.reconciled = true;
        Ok(())
    }
}

async fn read_window(sdk: &Sdk, key: IdentityContractPair) -> Result<(Option<u64>, u64), Error> {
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
    Ok((value.map(|n| n.0), metadata.height))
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
        let (stored, height) = read_window(sdk, key).await?;
        // No network or signer calls under either lock. Singleton allocations
        // take the LRU lock first as well, including after a cache miss.
        let entries = self.contract_nonces.lock().await;
        let mut reservations = self.reservations.0.lock().unwrap();
        let window = reservations.entry(key).or_default();
        window.update(key, stored, height)?;
        let high = window
            .highest
            .max(entries.peek(&key).map_or(0, |entry| entry.current_nonce));
        let usable = |n| {
            validate_identity_contract_nonce_against_stored(stored, n, key.identity_id).is_valid()
        };
        let next = high + 1;
        let range = window
            .reusable
            .iter()
            .copied()
            .chain([next])
            .find_map(|start| {
                let end = start.checked_add(count as u64 - 1)?;
                (usable(end) && (start..=end).all(|n| n > high || window.reusable.contains(&n)))
                    .then_some(start..=end)
            })
            .ok_or_else(|| {
                Error::InvalidRequest("no contiguous contract nonces in the proved window".into())
            })?;
        for nonce in range.clone() {
            window.reusable.remove(&nonce);
        }
        window.highest = high.max(*range.end());
        Ok(NonceRange {
            cache: self.clone(),
            key,
            nonces: range,
            exposed: false,
            reconciled: false,
        })
    }
}
