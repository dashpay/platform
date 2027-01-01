mod persisted;
mod ranges;
use crate::error::Error;
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::{Fetch, Identifier};
use crate::Sdk;
use dpp::identity::identity_nonce::{
    validate_identity_nonce_update, validate_new_identity_nonce, IDENTITY_NONCE_VALUE_FILTER,
    MAX_MISSING_IDENTITY_REVISIONS,
};
use dpp::prelude::IdentityNonce;
use drive_proof_verifier::types::{IdentityContractNonceFetcher, IdentityNonceFetcher};
use lru::LruCache;
use persisted::PersistedBatchSources;
pub use persisted::{PersistedBatchNonceSource, PersistedBatchNonces};
pub use ranges::BatchNonceResolution;
use ranges::Reservations;
pub(crate) use ranges::{first_contract_first, NonceRange};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fmt::Debug;
use std::future::Future;
use std::hash::Hash;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Mutex as StdMutex, MutexGuard as StdMutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::Mutex;
use web_time::Instant;

#[cfg(not(target_arch = "wasm32"))]
use std::time::{SystemTime, UNIX_EPOCH};

/// The default identity nonce stale time in seconds (20 minutes).
const DEFAULT_IDENTITY_NONCE_STALE_TIME_S: u64 = 1200;

/// Maximum number of entries in each nonce LRU cache.
const DEFAULT_NONCE_CACHE_SIZE: NonZeroUsize =
    NonZeroUsize::new(1000).expect("DEFAULT_NONCE_CACHE_SIZE must be > 0");

/// Sentinel timestamp used by [`NonceCache::refresh`] to mark cache entries
/// as stale without removing them.  Any real `SystemTime` timestamp will be
/// greater than this value, so the staleness check in [`NonceCache::get_or_fetch_nonce`]
/// will always trigger a re-fetch for entries with this timestamp.
const STALE_TIMESTAMP: u64 = 0;

/// How long the cache waits after its last reservation inside the accepted
/// window before it presumes that the reservations Platform has not seen were
/// abandoned, and reuses them (see "Accepted window" on [`NonceCache`]).
///
/// Long enough for a transition to be signed, broadcast, included in a block
/// and seen by the node the cache asks, with margin for a signer that waits
/// for the user.
///
/// Measured on a monotonic clock, so a change of the wall clock cannot make a
/// recent nonce look settled. [`Instant`] is `web_time`'s: the standard one
/// natively, and `performance.now()` on wasm32, where the standard one panics.
const RESERVATION_SETTLE_TIME: Duration = Duration::from_secs(60);

/// The id [`next_reservation_id`] gives out next.
static NEXT_RESERVATION_ID: AtomicU64 = AtomicU64::new(1);

/// A [`NonceReservation`] id no other reservation of this process has, so an
/// entry evicted and created again never names a reservation of the entry it
/// replaced. Never `0`, which names none.
fn next_reservation_id() -> u64 {
    NEXT_RESERVATION_ID.fetch_add(1, AtomicOrdering::Relaxed)
}

/// Cached nonce state for a single identity or identity-contract pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NonceCacheEntry {
    /// The highest nonce handed out, or the Platform nonce if none was.
    pub(crate) current_nonce: IdentityNonce,
    pub(crate) last_fetch_timestamp: u64,
    pub(crate) last_fetched_platform_nonce: IdentityNonce,
    /// When the cache last handed out a nonce Platform could accept; `None`
    /// if it never did.
    pub(crate) last_reservation: Option<Instant>,
    /// The id of the reservation of this key that may still be given back
    /// ([`NonceReservation`]), `0` when none may. Each hand-out replaces it with
    /// its own, and every reconciliation with Platform replaces it too: a
    /// reconciliation may have moved the nonce Platform is known to hold, or
    /// when the cache last handed out a usable nonce, which a release must not
    /// undo.
    pub(crate) releasable: u64,
    /// Every nonce handed out above this one came from memory and was handed out for the
    /// first time ([`NonceCache::is_from_memory`]). At or below it are the nonces Platform's
    /// was read for, one that was asked back, and those a full window that started again may
    /// hand out a second time. After a read that handed out none it is one above what was
    /// read: a transition signed before a restart may hold that next nonce.
    pub(crate) from_memory_above: IdentityNonce,
}

/// One nonce the cache handed out for one transition, which a builder that
/// failed to sign before anything was sent gives back
/// ([`NonceCache::release_identity_nonce`],
/// [`NonceCache::release_identity_contract_nonce`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NonceReservation {
    /// The nonce handed out.
    pub(crate) nonce: IdentityNonce,
    /// Its id ([`next_reservation_id`]), which the entry names while this is
    /// the newest reservation and nothing was reconciled since.
    id: u64,
    /// When the cache last handed out a nonce Platform could accept before
    /// this one, which a release restores.
    previous_last_reservation: Option<Instant>,
    /// How it was handed out, which decides what giving it back does.
    kind: ReservationKind,
}

/// How the cache handed out a nonce ([`NonceReservation`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReservationKind {
    /// The next one of its key, counted in the key's entry.
    Counted,
    /// An identity nonce a caller asked back ([`NonceCache::reuse_identity_nonce`]). Given
    /// back, it is ready for the next transition again.
    AskedBack,
    /// The first nonce of a batch no node admitted, on a contract ("Batches no node admitted"
    /// on [`NonceCache`]). Given back, it is lent to the next transition.
    Lent,
}

/// The identity nonces callers asked back ([`NonceCache::reuse_identity_nonce`]):
/// each with when the cache handed it out since and the id of the reservation
/// that took it, or `None` while it is ready for the next transition.
type AskedBackNonces = BTreeMap<(Identifier, IdentityNonce), Option<(Instant, u64)>>;

/// What became of the nonces asked back for an identity when a transition
/// asked for its nonce ([`NonceCache::asked_back_identity_nonce`]).
enum AskedBack {
    /// One was handed to the transition.
    HandedOut(NonceReservation),
    /// None was, and Platform's nonce was read to find that out: the usual
    /// path reconciles with this read in place of one of its own.
    NotHandedOut {
        /// The nonce Platform stores, as it was read.
        stored: Option<IdentityNonce>,
    },
    /// None waits for a transition: the usual path runs as if nothing had
    /// been asked back.
    NotAsked,
}

/// Compound key for identity-contract nonce lookups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct IdentityContractPair {
    pub(crate) identity_id: Identifier,
    pub(crate) contract_id: Identifier,
}

/// Nonce cache for identity and identity-contract nonces.
///
/// Encapsulates all nonce caching logic previously spread across
/// `Sdk`. Uses per-map locking so identity
/// and contract nonce queries don't block each other.
///
/// Singleton entries use an [`LruCache`]. Batch reservations keep a separate
/// watermark per identity and contract across expiry, refresh and eviction.
///
/// # LRU eviction
///
/// Each map is capped at [`DEFAULT_NONCE_CACHE_SIZE`] (1000) entries.
/// Evicting an entry with unconfirmed local bumps may cause a nonce
/// collision on re-fetch.  Unlikely in practice (requires >1000
/// concurrent identities); the rejection is transient and resolves
/// on retry once the pending transaction confirms.
///
/// # Accepted window
///
/// Platform accepts a nonce up to [`MAX_MISSING_IDENTITY_REVISIONS`] (24)
/// above the one it has stored (see [`highest_accepted_nonce`]). Each nonce
/// handed out is one above the last, and the cache is not told whether it was
/// sent. One exception: when the SDK's own build-and-sign step fails, before
/// anything is broadcast, the SDK gives its nonce back
/// ([`NonceCache::release_identity_nonce`],
/// [`NonceCache::release_identity_contract_nonce`]) and the next builder is
/// handed the same number, but only while it is the newest reservation of its
/// key and the cache has not reconciled with Platform since. Every other
/// nonce that does not reach Platform stays unused, unless its holder asks it
/// back ("Nonces asked back" below): one whose give-back came too late, one
/// held by a cancelled builder, one whose send may have reached the network,
/// and one handed out through the public readers.
/// Nonces are served from the cache until the next one would
/// leave the window; then the cache asks Platform. If Platform has not caught
/// up, the cache starts again just above Platform's nonce, reusing the nonces
/// Platform has not seen, but only once it has handed out no nonce inside the
/// window for [`RESERVATION_SETTLE_TIME`]. Until then a recent nonce may
/// belong to a transition still on its way, so the cache keeps counting up,
/// and Platform refuses those nonces unless it catches up first. When it does
/// catch up, those nonces become usable, so the minute starts again. Starting
/// again from Platform's nonce forgets them: a nonce handed out past the window
/// is protected only until then, since Platform refused it when it was handed
/// out. A transition that holds a reused nonce and lands after that time is
/// refused, or the one that reused its nonce is: whichever Platform sees
/// second. The 20-minute stale timer provides an additional backstop.
///
/// # Nonces asked back
///
/// The one other way a nonce is handed out twice is on request
/// ([`NonceCache::reuse_identity_nonce`]): the caller holds a signed
/// transition on an identity nonce that Platform has not used, and wants the
/// identity's next transition to take that nonce. Platform executes one
/// transition per nonce, so at most one of the two executes, and once the
/// next one has, proved reads show that the first no longer can. Such a nonce
/// goes to the next reservation of the identity while Platform still accepts
/// it, which is read from Platform when it is handed out, and is handed out
/// once a minute at most ([`RESERVATION_SETTLE_TIME`]), however often it is
/// asked back: the transition that took it may still be on its way.
///
/// The cache takes the caller's word for who holds the nonce. It cannot tell
/// the caller's transition from another one it handed the same number to in
/// the usual way: the two leave the same entry. That happens only once the
/// cache has forgotten the nonce (after a restart or an eviction, or when a
/// full window started again) and counts up to it anew. A transition that
/// took the nonce that way just before it was asked back, or at the same
/// moment on another thread, then shares it with the one that takes it as
/// asked back, and Platform refuses whichever comes second, unpaid.
///
/// # Batches no node admitted
///
/// A signed batch keeps every nonce it reserved until a proof ends it: a node
/// may hold its bytes and include them later. The proof that ends a batch
/// nothing included is that its first nonce was used, and no transition of this
/// client would ever use it: each new nonce is above every reserved one. So a
/// client whose batches were refused on arrival would run out of the 24 nonces
/// Platform takes, with nothing it could send to bring the proof about.
///
/// For a batch no node admitted, the cache makes that proof possible: once the
/// batch's intent is dropped, it lends the batch's first nonce on each
/// contract. No node admitted a batch when every send of it ended in a node's
/// definite refusal on arrival, or when it was never sent and no record a
/// caller keeps holds it (one that does may still be sent from that record, and
/// says itself how its sends ended). A send from a kept record ends the loan,
/// and one that is refused on arrival starts it again. While its intent is held
/// nothing of a batch is lent: its holder may send it again at any time, and no
/// second intent of the same bytes comes to be.
///
/// While no proof ends it the batch still counts as one that may execute: a
/// node saw its bytes.
///
/// The nonce goes to the next transition of the identity on that contract: to a
/// single one, or to a batch, as the start of its range. Platform takes one
/// transition per nonce and refuses a batch with any nonce it does not take,
/// unpaid. So at most one of the two ever executes: whichever uses the shared
/// nonce first, the other can no longer be included. (A block may still have
/// refused the batch with a fee before that, which uses its first item's nonce
/// only: a write that borrowed on a later contract then executes after it.) A
/// proved read shows the nonce taken and the batch over on every contract, and
/// what is still usable of its ranges returns. A range may run on into the rest of such a
/// batch, and into others no node admitted whose first nonce it also takes:
/// every batch it shares a nonce with is ruled out by it, and it by them.
/// Nothing else is ever handed a nonce a signed batch holds.
///
/// What a node may have admitted is counted per send, whichever handle or kept
/// record sent the batch: a later refusal takes off its own send and no other,
/// so a batch a node may once have taken is never lent again.
///
/// A nonce lent to a range is out until the range is signed, and then held by
/// that batch like any other of its nonces. One lent to a single transition is
/// out until a proved read shows it taken, also when the batch it was of is over
/// before that. The cache is not told whether that transition was sent, so the
/// rule of "Accepted window" applies to it: once Platform would refuse the new
/// nonces a transition needs as too far ahead, and the borrower had
/// [`RESERVATION_SETTLE_TIME`], it is lent again. A nonce is lent only while a proved read of the contract
/// window, made when it is lent, shows that Platform still takes it. The cache
/// does not call it handed out from memory ([`NonceCache::is_from_memory`]): a
/// refusal of it as used already may mean that the batch was included after all.
///
/// # First-time interactions
///
/// `None` from Platform → nonce `0` (matches Drive's `unwrap_or_default()`).
pub(crate) struct NonceCache {
    reservations: Reservations,
    asked_back_identity_nonces: StdMutex<AskedBackNonces>,
    /// The highest block a read made for a nonce asked back was proved at. An
    /// SDK built without a height tolerance keeps no mark of its own
    /// ([`Sdk::last_seen_height`]), and these reads are still held to one.
    asked_back_read_height: AtomicU64,
    /// Where callers keep batches signed earlier, read before an identity-contract nonce is
    /// handed out.
    persisted_sources: PersistedBatchSources,
    identity_nonces: Mutex<LruCache<Identifier, NonceCacheEntry>>,
    contract_nonces: Mutex<LruCache<IdentityContractPair, NonceCacheEntry>>,
    default_stale_time_s: u64,
}

impl Debug for NonceCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NonceCache")
            .field("default_stale_time_s", &self.default_stale_time_s)
            .finish_non_exhaustive()
    }
}

impl Default for NonceCache {
    fn default() -> Self {
        Self {
            reservations: Default::default(),
            asked_back_identity_nonces: Default::default(),
            asked_back_read_height: AtomicU64::new(0),
            persisted_sources: Default::default(),
            identity_nonces: Mutex::new(LruCache::new(DEFAULT_NONCE_CACHE_SIZE)),
            contract_nonces: Mutex::new(LruCache::new(DEFAULT_NONCE_CACHE_SIZE)),
            default_stale_time_s: DEFAULT_IDENTITY_NONCE_STALE_TIME_S,
        }
    }
}

/// Helper function to get current timestamp in seconds.
/// Works in both native and WASM environments.
fn get_current_time_seconds() -> Result<u64, Error> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .map_err(|e| Error::Generic(format!("SystemTime before UNIX EPOCH: {e}")))
    }
    #[cfg(target_arch = "wasm32")]
    {
        // In WASM, we use JavaScript's Date.now() which returns milliseconds
        // We need to convert to seconds
        Ok((js_sys::Date::now() / 1000.0) as u64)
    }
}

/// Increment `nonce` by one, returning an error if it is already at the
/// 40-bit maximum ([`IDENTITY_NONCE_VALUE_FILTER`]).
fn bump_nonce(nonce: u64) -> Result<u64, Error> {
    if nonce >= IDENTITY_NONCE_VALUE_FILTER {
        return Err(Error::NonceOverflow(nonce));
    }
    Ok(nonce + 1)
}

/// The highest nonce Platform accepts next, given the nonce it has stored.
///
/// A stored nonce accepts one up to [`MAX_MISSING_IDENTITY_REVISIONS`] above
/// it (`validate_identity_nonce_update`). With nothing stored, which the cache
/// reads as 0, the first nonce must be below that (`validate_new_identity_nonce`).
/// An identity-contract pair stores nothing until its first transition. An
/// identity stores 0 when it is created and so would take one more, but the
/// cache keeps only the number, not whether it was stored, and stops one
/// short. That costs one earlier fetch from Platform, never a nonce Platform
/// refuses.
fn highest_accepted_nonce(platform_nonce: IdentityNonce) -> IdentityNonce {
    if platform_nonce == 0 {
        MAX_MISSING_IDENTITY_REVISIONS - 1
    } else {
        platform_nonce.saturating_add(MAX_MISSING_IDENTITY_REVISIONS)
    }
}

/// What [`NonceCacheEntry::from_memory_above`] of `key`'s entry is, or of the one about to be
/// made for it. A cache that is full may have evicted an earlier entry of `key`, and with it
/// what that one handed out, so no nonce of a new entry is ever known to be handed out for the
/// first time.
fn from_memory_above<K: Hash + Eq>(
    entries: &LruCache<K, NonceCacheEntry>,
    key: &K,
) -> IdentityNonce {
    match entries.peek(key) {
        Some(entry) => entry.from_memory_above,
        None if entries.len() >= entries.cap().get() => IdentityNonce::MAX,
        None => 0,
    }
}

impl NonceCache {
    /// Get or fetch identity nonce from cache, querying Platform via the SDK
    /// when the cached value is stale or absent.
    pub(crate) async fn get_identity_nonce(
        &self,
        sdk: &Sdk,
        identity_id: Identifier,
        bump_first: bool,
        settings: &PutSettings,
    ) -> Result<IdentityNonce, Error> {
        self.identity_nonce(sdk, identity_id, bump_first, settings)
            .await
            .map(|(nonce, _)| nonce)
    }

    /// Reserve the next identity nonce of `identity_id` for one transition, as
    /// [`Self::get_identity_nonce`] with a bump does, and return what
    /// [`Self::release_identity_nonce`] needs to give it back.
    pub(crate) async fn reserve_identity_nonce(
        &self,
        sdk: &Sdk,
        identity_id: Identifier,
        settings: &PutSettings,
    ) -> Result<NonceReservation, Error> {
        let (_, reservation) = self
            .identity_nonce(sdk, identity_id, true, settings)
            .await?;
        reservation.ok_or_else(|| {
            Error::Generic("a bumped identity nonce carries its reservation".to_string())
        })
    }

    /// Give back `reservation`, an identity nonce of `identity_id` whose
    /// transition was never sent ([`Self::release`]). One that was asked back
    /// ([`Self::reuse_identity_nonce`]) is ready for the next transition again.
    pub(crate) async fn release_identity_nonce(
        &self,
        identity_id: Identifier,
        reservation: NonceReservation,
    ) -> bool {
        if reservation.kind == ReservationKind::AskedBack {
            // A compare-and-set, as `release` is: once the nonce was asked
            // back anew and handed to a later transition, this reservation no
            // longer holds it, and that transition's hold stands.
            let mut asked_back = self.asked_back();
            let Some(handed_out) = asked_back.get_mut(&(identity_id, reservation.nonce)) else {
                return false;
            };
            if handed_out.is_none_or(|(_, id)| id != reservation.id) {
                return false;
            }
            *handed_out = None;
            return true;
        }
        Self::release(&self.identity_nonces, identity_id, reservation).await
    }

    /// Ask `nonce` back: have the next transition of `identity_id` that takes
    /// an identity nonce take this one ("Nonces asked back" on [`NonceCache`]).
    ///
    /// For a nonce a signed transition of the caller holds and Platform has
    /// not used, when the caller wants that transition ruled out. Asking again
    /// changes nothing while the nonce waits for a transition, or was handed
    /// out within [`RESERVATION_SETTLE_TIME`]. A nonce no transition can carry
    /// is not kept, and neither is one asked back while as many wait as the
    /// cache holds entries ([`DEFAULT_NONCE_CACHE_SIZE`]): its holder asks
    /// again.
    pub(crate) fn reuse_identity_nonce(&self, identity_id: Identifier, nonce: IdentityNonce) {
        if nonce == 0 || nonce > IDENTITY_NONCE_VALUE_FILTER {
            return;
        }
        let mut asked_back = self.asked_back();
        // One handed out long enough ago is asked back anew, or forgotten.
        asked_back.retain(|_, handed_out| {
            handed_out.is_none_or(|(at, _)| at.elapsed() < RESERVATION_SETTLE_TIME)
        });
        let key = (identity_id, nonce);
        if asked_back.len() < DEFAULT_NONCE_CACHE_SIZE.get() || asked_back.contains_key(&key) {
            asked_back.entry(key).or_insert(None);
        }
    }

    fn asked_back(&self) -> StdMutexGuard<'_, AskedBackNonces> {
        self.asked_back_identity_nonces
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Hand the lowest nonce of `identity_id` that was asked back, is ready
    /// for a transition and Platform still accepts to one transition. With
    /// none ready, which is the usual case, nothing is read.
    ///
    /// Platform's nonce is read here, with the nonces below it that Platform
    /// has not seen, and what it no longer accepts is forgotten: a nonce that
    /// was used meanwhile, by the transition that held it or by another
    /// client, is never signed again. A response from a node that is behind
    /// decides nothing: one proved at a block below the highest this SDK has
    /// taken an answer from ([`Sdk::last_seen_height`]) or an earlier read
    /// made here was proved at, or showing a lower nonce than the cache has
    /// seen Platform hold. It could show a nonce unused that the later state
    /// has used, so nothing is handed out on it and nothing is forgotten.
    ///
    /// The entry of the identity is reconciled with that read as with any
    /// other. When a nonce is handed out, it keeps the higher of its own and
    /// Platform's nonce and is raised to the nonce handed out when it is
    /// below it (after a restart, with Platform still behind), so the
    /// reservation after this one does not hand out the same number. When none
    /// is, the entry is marked stale and the read is passed on, so the usual
    /// path reconciles with it and reads nothing a second time.
    async fn asked_back_identity_nonce(
        &self,
        sdk: &Sdk,
        identity_id: Identifier,
        settings: &PutSettings,
    ) -> Result<AskedBack, Error> {
        let of_identity = (identity_id, 0)..=(identity_id, IdentityNonce::MAX);
        if !self
            .asked_back()
            .range(of_identity.clone())
            .any(|(_, handed_out)| handed_out.is_none())
        {
            return Ok(AskedBack::NotAsked);
        }
        // With the nonces below it that Platform has not seen, in its upper
        // bits. A read that fails fails the transition, as a failed read of a
        // new nonce does, and leaves the request for the next one: nothing is
        // read a second time.
        let (stored, metadata) = IdentityNonceFetcher::fetch_with_metadata(
            sdk,
            identity_id,
            Some(settings.request_settings),
        )
        .await?;
        let stored = stored.map(|fetcher| fetcher.0);
        let accepted = |nonce| match stored {
            Some(stored) => validate_identity_nonce_update(stored, nonce, identity_id).is_valid(),
            None => validate_new_identity_nonce(nonce, identity_id).is_valid(),
        };
        let platform_nonce = stored.unwrap_or(0) & IDENTITY_NONCE_VALUE_FILTER;
        let current_time_s = get_current_time_seconds()?;
        // Held until the entry holds the nonce, as a reservation holds it.
        let mut entries = self.identity_nonces.lock().await;
        let cached = entries.peek(&identity_id).copied();
        // Proved at a block below one this SDK already took an answer from, or
        // below an earlier read made here, or showing a lower nonce than
        // Platform was seen to hold.
        let read_before = self
            .asked_back_read_height
            .fetch_max(metadata.height, AtomicOrdering::AcqRel);
        let lagging = metadata.height < sdk.last_seen_height().max(read_before)
            || cached.is_some_and(|entry| entry.last_fetched_platform_nonce > platform_nonce);
        let reservation_id = next_reservation_id();
        let nonce = if lagging {
            None
        } else {
            let mut asked_back = self.asked_back();
            asked_back.retain(|&(identity, nonce), _| identity != identity_id || accepted(nonce));
            asked_back
                .range_mut(of_identity)
                .find(|(_, handed_out)| handed_out.is_none())
                .map(|(&(_, nonce), handed_out)| {
                    *handed_out = Some((Instant::now(), reservation_id));
                    nonce
                })
        };
        let Some(nonce) = nonce else {
            // The read passed the SDK's own freshness check, as every read the
            // usual path makes does; only the stricter one above failed. So
            // the usual path counts on from it, as it would from a read of its
            // own, which the same node could answer the same way.
            if let Some(entry) = entries.peek_mut(&identity_id) {
                entry.last_fetch_timestamp = STALE_TIMESTAMP;
            }
            return Ok(AskedBack::NotHandedOut { stored });
        };
        let current_nonce = cached
            .map_or(platform_nonce, |entry| entry.current_nonce)
            .max(platform_nonce)
            .max(nonce);
        let known_from_memory_above = from_memory_above(&entries, &identity_id);
        entries.put(
            identity_id,
            NonceCacheEntry {
                current_nonce,
                last_fetch_timestamp: current_time_s,
                // Not below the one seen before: the response does not lag.
                last_fetched_platform_nonce: platform_nonce,
                // A nonce Platform accepts was handed out now.
                last_reservation: Some(Instant::now()),
                // This reconciliation ends what earlier reservations may give
                // back.
                releasable: 0,
                from_memory_above: known_from_memory_above.max(current_nonce),
            },
        );
        tracing::debug!(identity_id = %identity_id, nonce, "nonce cache: handed out a nonce that was asked back");
        Ok(AskedBack::HandedOut(NonceReservation {
            nonce,
            id: reservation_id,
            previous_last_reservation: None,
            kind: ReservationKind::AskedBack,
        }))
    }

    async fn identity_nonce(
        &self,
        sdk: &Sdk,
        identity_id: Identifier,
        bump_first: bool,
        settings: &PutSettings,
    ) -> Result<(IdentityNonce, Option<NonceReservation>), Error> {
        let asked_back = if bump_first {
            self.asked_back_identity_nonce(sdk, identity_id, settings)
                .await?
        } else {
            AskedBack::NotAsked
        };
        // Platform's nonce, when it was just read for a nonce asked back that
        // was not handed out.
        let read_already = match asked_back {
            AskedBack::HandedOut(reservation) => return Ok((reservation.nonce, Some(reservation))),
            AskedBack::NotHandedOut { stored } => Some(stored),
            AskedBack::NotAsked => None,
        };
        let request_settings = settings.request_settings;
        let handed_out = Self::get_or_fetch_nonce(
            &self.identity_nonces,
            identity_id,
            bump_first,
            settings,
            self.default_stale_time_s,
            || async move {
                if let Some(stored) = read_already {
                    return Ok(stored.unwrap_or(0));
                }
                // None = first interaction (or missing identity — GroveDB
                // can't distinguish). Matches Drive's unwrap_or_default().
                let nonce =
                    IdentityNonceFetcher::fetch_with_settings(sdk, identity_id, request_settings)
                        .await?
                        .map(|fetcher| fetcher.0)
                        .unwrap_or_else(|| {
                            tracing::debug!(
                                identity_id = %identity_id,
                                "Platform returned no nonce for identity; \
                                 defaulting to 0 (unknown identity, node missing data, or first interaction)"
                            );
                            0
                        });
                Ok(nonce)
            },
        )
        .await?;
        // The usual path can hand out a nonce that waits to be asked back: on
        // a read from a node that is behind, or with a cache that holds
        // nothing of the identity. It is the same hand-out, so the nonce does
        // not go to a second transition as one asked back.
        if let (nonce, Some(reservation)) = &handed_out {
            let was_asked_back = match self.asked_back().get_mut(&(identity_id, *nonce)) {
                Some(waiting @ None) => {
                    *waiting = Some((Instant::now(), reservation.id));
                    true
                }
                _ => false,
            };
            // Its holder relies on at most one of the two executing.
            if was_asked_back {
                if let Some(entry) = self.identity_nonces.lock().await.peek_mut(&identity_id) {
                    entry.from_memory_above = entry.from_memory_above.max(*nonce);
                }
            }
        }
        Ok(handed_out)
    }

    /// Get or fetch identity-contract nonce from cache, querying Platform via
    /// the SDK when the cached value is stale or absent.
    pub(crate) async fn get_identity_contract_nonce(
        &self,
        sdk: &Sdk,
        identity_id: Identifier,
        contract_id: Identifier,
        bump_first: bool,
        settings: &PutSettings,
    ) -> Result<IdentityNonce, Error> {
        self.identity_contract_nonce(sdk, identity_id, contract_id, bump_first, settings)
            .await
            .map(|(nonce, _)| nonce)
    }

    /// Reserve the next identity-contract nonce of `identity_id` on
    /// `contract_id` for one transition, as
    /// [`Self::get_identity_contract_nonce`] with a bump does, and return what
    /// [`Self::release_identity_contract_nonce`] needs to give it back.
    pub(crate) async fn reserve_identity_contract_nonce(
        &self,
        sdk: &Sdk,
        identity_id: Identifier,
        contract_id: Identifier,
        settings: &PutSettings,
    ) -> Result<NonceReservation, Error> {
        let (_, reservation) = self
            .identity_contract_nonce(sdk, identity_id, contract_id, true, settings)
            .await?;
        reservation.ok_or_else(|| {
            Error::Generic("a bumped identity-contract nonce carries its reservation".to_string())
        })
    }

    /// Give back `reservation`, an identity-contract nonce of `identity_id` on
    /// `contract_id` whose transition was never sent ([`Self::release`]). The
    /// first nonce of a batch no node admitted, which was lent, is lent to the
    /// next transition.
    pub(crate) async fn release_identity_contract_nonce(
        &self,
        identity_id: Identifier,
        contract_id: Identifier,
        reservation: NonceReservation,
    ) -> bool {
        let key = IdentityContractPair {
            identity_id,
            contract_id,
        };
        if reservation.kind == ReservationKind::Lent {
            return self.return_lent_nonce(key, reservation);
        }
        Self::release(&self.contract_nonces, key, reservation).await
    }

    async fn identity_contract_nonce(
        &self,
        sdk: &Sdk,
        identity_id: Identifier,
        contract_id: Identifier,
        bump_first: bool,
        settings: &PutSettings,
    ) -> Result<(IdentityNonce, Option<NonceReservation>), Error> {
        let request_settings = settings.request_settings;
        let key = IdentityContractPair {
            identity_id,
            contract_id,
        };
        loop {
            self.restore_persisted_batches().await?;
            // The first nonce of a batch no node admitted goes out before a new one.
            if bump_first {
                match self.lend_first_nonce(sdk, key).await? {
                    Ok(Some(lent)) => return Ok((lent.nonce, Some(lent))),
                    Ok(None) => {}
                    // A source registered since the restore is unread: read it, and start
                    // again.
                    Err(_) => continue,
                }
            }
            let handed_out = Self::get_or_fetch_above(
                &self.contract_nonces,
                key,
                bump_first,
                settings,
                self.default_stale_time_s,
                || self.reservation_floor(key),
                || async move {
                    // Same as get_identity_nonce: None → 0.
                    let nonce = IdentityContractNonceFetcher::fetch_with_settings(
                        sdk,
                        (identity_id, contract_id),
                        request_settings,
                    )
                    .await?
                    .map(|fetcher| fetcher.0)
                    .unwrap_or_else(|| {
                        tracing::debug!(
                            identity_id = %identity_id,
                            contract_id = %contract_id,
                            "Platform returned no nonce for identity-contract pair; \
                             defaulting to 0 (first interaction)"
                        );
                        0
                    });
                    Ok(nonce)
                },
            )
            .await?;
            // Refused when a source registered since the restore is unread: read it, and
            // start again.
            if let Ok(handed_out) = handed_out {
                return Ok(handed_out);
            }
        }
    }

    /// Marks all nonce cache entries for the given identity as stale,
    /// forcing a fresh Platform fetch on the next access while
    /// **preserving** the cached nonce value.
    ///
    /// This is critical for correctness: after a broadcast failure the
    /// cached nonce (already bumped) must be preserved so that the
    /// Phase 3 `max(cached, platform)` merge in [`get_or_fetch_nonce`]
    /// can advance past the nonce that was already used, preventing
    /// "tx already exists in cache" errors on retry. Nonces are reused only as
    /// "Accepted window" on [`NonceCache`] describes.
    ///
    /// # LRU promotion
    ///
    /// We intentionally use `get_mut()` (which promotes entries to
    /// most-recently-used) rather than `peek_mut()`.  A refreshed entry
    /// is one whose nonce is actively in use — it was just bumped for a
    /// broadcast attempt — so it should be preserved over idle entries
    /// under LRU eviction pressure.
    pub(crate) async fn refresh(&self, identity_id: &Identifier) {
        {
            let mut guard = self.identity_nonces.lock().await;
            if let Some(entry) = guard.get_mut(identity_id) {
                entry.last_fetch_timestamp = STALE_TIMESTAMP;
            }
        }
        {
            let mut guard = self.contract_nonces.lock().await;
            // LruCache doesn't support iter_mut, so collect keys first
            // then mark each entry stale via get_mut.
            let keys: Vec<IdentityContractPair> = guard
                .iter()
                .filter(|(pair, _)| pair.identity_id == *identity_id)
                .map(|(pair, _)| *pair)
                .collect();
            for key in keys {
                if let Some(entry) = guard.get_mut(&key) {
                    entry.last_fetch_timestamp = STALE_TIMESTAMP;
                }
            }
        }
    }

    /// Whether the cache handed out `nonce`, an identity nonce of `identity_id` or, with a
    /// `contract_id`, its nonce on that contract, from memory and for the first time.
    ///
    /// Only then does another client explain a refusal of it as already used: the cache
    /// counted on from a nonce it remembered, and gave this one to no other single transition. `false` for a nonce Platform's was read for, for one that was asked back,
    /// whose holder relies on the refusal ("Nonces asked back" on [`NonceCache`]), and for one
    /// a full window that started again may have handed out twice ("Accepted window" there). A
    /// batch that may still execute keeps its nonces, so none of them is handed out here, but
    /// for the first nonce of one no node admitted, which is lent and is not one from memory
    /// either ("Batches no node admitted" there). One a settled batch used can be: the refusal
    /// is then explained by that batch, whose outcome is known, and says as little about this
    /// transition as another client's would.
    /// Also `false` when the cache no longer knows: the entry was evicted, it was made while the
    /// cache was full and may replace an evicted one, or Platform's nonce was read for a later
    /// nonce since.
    pub(crate) async fn is_from_memory(
        &self,
        identity_id: Identifier,
        contract_id: Option<Identifier>,
        nonce: IdentityNonce,
    ) -> bool {
        let entry = match contract_id {
            None if self.asked_back().contains_key(&(identity_id, nonce)) => return false,
            None => self
                .identity_nonces
                .lock()
                .await
                .peek(&identity_id)
                .copied(),
            Some(contract_id) => self
                .contract_nonces
                .lock()
                .await
                .peek(&IdentityContractPair {
                    identity_id,
                    contract_id,
                })
                .copied(),
        };
        entry.is_some_and(|entry| nonce > entry.from_memory_above && nonce <= entry.current_nonce)
    }

    /// Give back `reservation`, a nonce the cache handed out for `key` whose
    /// transition was never sent, when it is still the newest the cache
    /// handed out for `key`: the cache's nonce steps back by one, so the next
    /// reservation hands out the same number, and when the cache last handed
    /// out a usable nonce is what it was before `reservation`, so the release
    /// neither counts as a hand-out nor holds off the reuse of nonces Platform
    /// has not seen ("Accepted window" on [`NonceCache`]).
    ///
    /// A compare-and-set on the reservation's id, which is unique for the
    /// process: when the cache handed out another nonce for `key` since (a
    /// concurrent builder), reconciled `key` with Platform since (which may
    /// have learned that Platform holds the nonce, or moved when the cache
    /// last handed out a usable one), evicted the entry (even if it created it
    /// again), or no longer holds `reservation`'s nonce, nothing changes and
    /// the nonce stays unused, a gap Platform accepts and the window's recovery
    /// covers. A release never takes the cache's nonce below the one Platform
    /// is known to hold. Returns whether the nonce was given back.
    ///
    /// Only for a nonce that never reached the network: one given back is
    /// handed out again, and a transition still holding it would collide.
    async fn release<K: Hash + Eq + Copy + Debug>(
        cache: &Mutex<LruCache<K, NonceCacheEntry>>,
        key: K,
        reservation: NonceReservation,
    ) -> bool {
        let mut cache_guard = cache.lock().await;
        let Some(entry) = cache_guard.peek_mut(&key) else {
            return false;
        };
        if entry.releasable != reservation.id
            || entry.current_nonce != reservation.nonce
            || reservation.nonce <= entry.last_fetched_platform_nonce
        {
            tracing::trace!(key = ?key, nonce = reservation.nonce, "nonce cache: a later reservation keeps the released nonce unused");
            return false;
        }
        // A bumped nonce is one above the base it was bumped from.
        entry.current_nonce = reservation.nonce.saturating_sub(1);
        entry.last_reservation = reservation.previous_last_reservation;
        // Given back once.
        entry.releasable = 0;
        tracing::trace!(key = ?key, nonce = reservation.nonce, "nonce cache: gave back an unused nonce");
        true
    }

    /// Shared nonce cache logic. Checks staleness and drift, fetches from
    /// Platform when needed, and maintains the cache entry.
    ///
    /// Uses a three-phase approach:
    ///   1. Check cache under lock — return immediately if fresh.
    ///   2. Fetch from Platform **without** holding the lock.
    ///   3. Re-acquire lock and merge using `max(cached, platform)`, except
    ///      that a full window starts again from Platform's nonce once no
    ///      nonce was handed out inside it for [`RESERVATION_SETTLE_TIME`].
    ///
    /// This accepts a narrow TOCTOU race where two concurrent callers for the
    /// same key may both fetch from Platform. The merge runs under the lock
    /// on the entry as the earlier caller left it, so their nonces differ.
    ///
    /// # Errors
    ///
    /// - Returns whatever error `fetch_from_platform` produces.
    /// - Returns [`Error::NonceOverflow`] if bumping would wrap past the
    ///   40-bit nonce value filter.
    async fn get_or_fetch_nonce<K: Hash + Eq + Copy + Debug, F, Fut>(
        cache: &Mutex<LruCache<K, NonceCacheEntry>>,
        key: K,
        bump_first: bool,
        settings: &PutSettings,
        default_stale_time_s: u64,
        fetch_from_platform: F,
    ) -> Result<(IdentityNonce, Option<NonceReservation>), Error>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<u64, Error>>,
    {
        Self::get_or_fetch_above(
            cache,
            key,
            bump_first,
            settings,
            default_stale_time_s,
            || Ok::<_, Infallible>((0, ())),
            fetch_from_platform,
        )
        .await
        .map(|handed_out| handed_out.unwrap_or_else(|never| match never {}))
    }

    // Read the reservation floor while holding the same lock as a range allocation.
    // A stale refresh or LRU eviction must never reopen a pending batch. The floor comes
    // with what it holds, kept until the nonce above it is in the entry. A floor that
    // cannot be read yet changes nothing, and its refusal is returned in `Ok`.
    async fn get_or_fetch_above<K: Hash + Eq + Copy + Debug, F, Fut, E, G>(
        cache: &Mutex<LruCache<K, NonceCacheEntry>>,
        key: K,
        bump_first: bool,
        settings: &PutSettings,
        default_stale_time_s: u64,
        floor: impl Fn() -> Result<(u64, G), E>,
        fetch_from_platform: F,
    ) -> Result<Result<(IdentityNonce, Option<NonceReservation>), E>, Error>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<u64, Error>>,
    {
        let current_time_s = get_current_time_seconds()?;

        // Phase 1: Check cache under lock
        {
            let mut cache_guard = cache.lock().await;

            if let Some(entry) = cache_guard.get_mut(&key) {
                // An entry marked stale is, whatever the settings say.
                let stale_by_time = entry.last_fetch_timestamp == STALE_TIMESTAMP
                    || entry.last_fetch_timestamp
                        < current_time_s.saturating_sub(
                            settings
                                .identity_nonce_stale_time_s
                                .unwrap_or(default_stale_time_s),
                        );
                // Platform would refuse the next nonce: ask whether it caught up.
                let drifted = entry.current_nonce
                    >= highest_accepted_nonce(entry.last_fetched_platform_nonce);

                if !stale_by_time && !drifted {
                    // Fresh hit — serve from cache, mutate in place.
                    if bump_first {
                        let (floor, held) = match floor() {
                            Ok(floor) => floor,
                            Err(refused) => return Ok(Err(refused)),
                        };
                        let insert_nonce = bump_nonce(entry.current_nonce.max(floor))?;
                        let reservation = NonceReservation {
                            nonce: insert_nonce,
                            id: next_reservation_id(),
                            previous_last_reservation: entry.last_reservation,
                            kind: ReservationKind::Counted,
                        };
                        entry.current_nonce = insert_nonce;
                        entry.releasable = reservation.id;
                        // Inside the window, as `drifted` is false.
                        entry.last_reservation = Some(Instant::now());
                        // Do NOT update last_fetch_timestamp on cache-only bumps
                        drop(held);
                        return Ok(Ok((insert_nonce, Some(reservation))));
                    } else {
                        return Ok(Ok((entry.current_nonce, None)));
                    }
                }

                if stale_by_time {
                    tracing::trace!(key = ?key, "nonce cache stale, re-fetching from platform");
                } else {
                    tracing::trace!(key = ?key, "nonce cache drifted, re-fetching from platform");
                }
            } else {
                tracing::trace!(key = ?key, "nonce cache miss, fetching from platform");
            }
        } // lock released

        // Phase 2: Fetch from Platform without holding the lock
        //
        // Strip the upper "missing revisions" bits immediately so the
        // cache only ever holds plain nonce values.
        let platform_nonce = fetch_from_platform().await? & IDENTITY_NONCE_VALUE_FILTER;

        // Phase 3: Re-acquire lock and reconcile local bumps with Platform.
        //
        // Capture a fresh timestamp so last_fetch_timestamp reflects when
        // the data was actually received, not when the function was entered.
        let current_time_s = get_current_time_seconds()?;
        let mut cache_guard = cache.lock().await;

        // What the entry says of nonces handed out before, which a window that starts again
        // may hand out a second time.
        let mut from_memory_above = from_memory_above(&cache_guard, &key);
        let (base_nonce, effective_platform_nonce, last_reservation) = match cache_guard.peek(&key)
        {
            Some(entry) if entry.current_nonce > platform_nonce => {
                let previous_platform_nonce = entry.last_fetched_platform_nonce;
                // A lagging response must not lower the highest Platform
                // nonce seen.
                let confirmed_nonce = previous_platform_nonce.max(platform_nonce);
                // Nonces handed out past the window did not count when handed
                // out. Platform has moved since, so they may now be usable
                // and on their way: count them as handed out now.
                let last_reservation = if confirmed_nonce > previous_platform_nonce
                    && entry.current_nonce > highest_accepted_nonce(previous_platform_nonce)
                {
                    Some(Instant::now())
                } else {
                    entry.last_reservation
                };
                // Platform refuses every nonce above the cached one.
                let window_full = entry.current_nonce >= highest_accepted_nonce(confirmed_nonce);
                // A nonce handed out recently may still be on its way.
                let settled =
                    last_reservation.is_none_or(|at| at.elapsed() >= RESERVATION_SETTLE_TIME);
                let base_nonce = if window_full && settled {
                    tracing::debug!(key = ?key, "nonce cache: reusing nonces platform has not seen");
                    from_memory_above = from_memory_above.max(entry.current_nonce);
                    confirmed_nonce
                } else {
                    tracing::trace!(key = ?key, "nonce cache: preserved higher cached nonce over platform");
                    entry.current_nonce
                };
                (base_nonce, confirmed_nonce, last_reservation)
            }
            Some(entry) => (platform_nonce, platform_nonce, entry.last_reservation),
            // Nothing handed out yet.
            None => (platform_nonce, platform_nonce, None),
        };
        let (insert_nonce, held) = if bump_first {
            let (floor, held) = match floor() {
                Ok(floor) => floor,
                Err(refused) => return Ok(Err(refused)),
            };
            (bump_nonce(base_nonce.max(floor))?, Some(held))
        } else {
            (base_nonce, None)
        };
        let reservation = bump_first.then(|| NonceReservation {
            nonce: insert_nonce,
            id: next_reservation_id(),
            previous_last_reservation: last_reservation,
            kind: ReservationKind::Counted,
        });
        // A nonce past the window does not hold off reuse: Platform refuses
        // it unless it catches up first, and then the window moves with it.
        let last_reservation =
            if bump_first && insert_nonce <= highest_accepted_nonce(effective_platform_nonce) {
                Some(Instant::now())
            } else {
                last_reservation
            };
        cache_guard.put(
            key,
            NonceCacheEntry {
                current_nonce: insert_nonce,
                last_fetch_timestamp: current_time_s,
                last_fetched_platform_nonce: effective_platform_nonce,
                last_reservation,
                // This reconciliation ends what earlier reservations may give
                // back.
                releasable: reservation.map_or(0, |reservation| reservation.id),
                // Platform's nonce was read for this one, or for the one after it.
                from_memory_above: from_memory_above.max(insert_nonce + u64::from(!bump_first)),
            },
        );
        drop(held);
        Ok(Ok((insert_nonce, reservation)))
    }
}

#[cfg(test)]
mod nonce_cache_tests {
    use super::*;
    use crate::platform::transition::put_settings::PutSettings;
    use dpp::identity::identity_nonce::{
        validate_identity_nonce_update, validate_new_identity_nonce,
        IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES,
    };
    use test_case::test_case;

    /// Helper: shorthand for get_or_fetch_nonce that expects success.
    async fn fetch(
        cache: &Mutex<LruCache<u32, NonceCacheEntry>>,
        bump: bool,
        settings: &PutSettings,
        platform_nonce: u64,
    ) -> u64 {
        NonceCache::get_or_fetch_nonce(
            cache,
            1u32,
            bump,
            settings,
            DEFAULT_IDENTITY_NONCE_STALE_TIME_S,
            || async move { Ok(platform_nonce) },
        )
        .await
        .unwrap()
        .0
    }

    /// Helper: shorthand for get_or_fetch_nonce that returns the Result.
    async fn try_fetch(
        cache: &Mutex<LruCache<u32, NonceCacheEntry>>,
        bump: bool,
        settings: &PutSettings,
        platform_nonce: u64,
    ) -> Result<u64, Error> {
        NonceCache::get_or_fetch_nonce(
            cache,
            1u32,
            bump,
            settings,
            DEFAULT_IDENTITY_NONCE_STALE_TIME_S,
            || async move { Ok(platform_nonce) },
        )
        .await
        .map(|(nonce, _)| nonce)
    }

    fn now_s() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    fn lru_cap() -> NonZeroUsize {
        NonZeroUsize::new(16).unwrap()
    }

    fn empty_cache() -> Mutex<LruCache<u32, NonceCacheEntry>> {
        Mutex::new(LruCache::new(lru_cap()))
    }

    fn seeded_cache(
        key: u32,
        current_nonce: u64,
        timestamp: u64,
        last_platform_nonce: u64,
    ) -> Mutex<LruCache<u32, NonceCacheEntry>> {
        let mut map = LruCache::new(lru_cap());
        map.put(
            key,
            NonceCacheEntry {
                current_nonce,
                last_fetch_timestamp: timestamp,
                last_fetched_platform_nonce: last_platform_nonce,
                // Settled unless a test says otherwise.
                last_reservation: None,
                releasable: 0,
                from_memory_above: last_platform_nonce,
            },
        );
        Mutex::new(map)
    }

    /// Whether Platform accepts `nonce` next, given the nonce it has stored.
    fn accepted_by_platform(stored: Option<u64>, nonce: u64) -> bool {
        let identity_id = Identifier::default();
        match stored {
            Some(stored) => validate_identity_nonce_update(stored, nonce, identity_id).is_valid(),
            // Drive refuses nonce 0 outright.
            None => nonce != 0 && validate_new_identity_nonce(nonce, identity_id).is_valid(),
        }
    }

    /// `at`, moved back by the settle time.
    fn moved_back_by_settle_time(at: Instant) -> Instant {
        at.checked_sub(RESERVATION_SETTLE_TIME)
            .expect("the monotonic clock started more than a minute ago")
    }

    /// Dates every nonce `cache` handed out back by the settle time, as if it
    /// had handed out none since.
    async fn let_reservations_settle(cache: &NonceCache) {
        for (_, entry) in cache.identity_nonces.lock().await.iter_mut() {
            entry.last_reservation = entry.last_reservation.map(moved_back_by_settle_time);
        }
        for (_, entry) in cache.contract_nonces.lock().await.iter_mut() {
            entry.last_reservation = entry.last_reservation.map(moved_back_by_settle_time);
        }
    }

    /// Sets when the entry under key 1 last handed out a usable nonce.
    async fn set_last_reservation(
        cache: &Mutex<LruCache<u32, NonceCacheEntry>>,
        last_reservation: Option<Instant>,
    ) {
        cache.lock().await.peek_mut(&1).unwrap().last_reservation = last_reservation;
    }

    async fn last_reservation(cache: &Mutex<LruCache<u32, NonceCacheEntry>>) -> Option<Instant> {
        cache.lock().await.peek(&1).unwrap().last_reservation
    }

    fn never_stale() -> PutSettings {
        PutSettings {
            identity_nonce_stale_time_s: Some(u64::MAX),
            ..Default::default()
        }
    }

    // --- Empty cache: platform fetched, result = platform +/- bump ---
    //                   (platform_nonce, bump,  expected_result, expected_stored_platform)
    #[test_case(42,  false, 42, 42  ; "basic no bump")]
    #[test_case(42,  true,  43, 42  ; "basic with bump")]
    #[test_case(0,   false, 0,  0   ; "zero no bump")]
    #[test_case(0,   true,  1,  0   ; "zero with bump")]
    #[test_case(IDENTITY_NONCE_VALUE_FILTER, false, IDENTITY_NONCE_VALUE_FILTER, IDENTITY_NONCE_VALUE_FILTER ; "filter max no bump")]
    #[test_case(42 | (3 << 40), false, 42, 42 ; "upper bits stripped no bump")]
    #[test_case(42 | (3 << 40), true,  43, 42 ; "upper bits stripped with bump")]
    #[tokio::test]
    async fn empty_cache_fetch(
        platform_nonce: u64,
        bump: bool,
        expected: u64,
        expected_stored_platform: u64,
    ) {
        let cache = empty_cache();
        let result = fetch(&cache, bump, &Default::default(), platform_nonce).await;
        assert_eq!(result, expected);
        let mut guard = cache.lock().await;
        let entry = guard.get(&1u32).unwrap();
        assert_eq!(entry.current_nonce, expected);
        assert_eq!(entry.last_fetched_platform_nonce, expected_stored_platform);
    }

    // --- SEC-001: Bumping at filter max returns overflow error ---
    #[tokio::test]
    async fn filter_max_with_bump_returns_overflow_error() {
        let cache = empty_cache();
        let result = try_fetch(
            &cache,
            true,
            &Default::default(),
            IDENTITY_NONCE_VALUE_FILTER,
        )
        .await;
        assert!(
            matches!(result, Err(Error::NonceOverflow(_))),
            "expected NonceOverflow error, got: {result:?}"
        );
    }

    // --- Fresh cache hit (no platform fetch) ---
    //                   (cached, last_platform, bump, expected)
    #[test_case(10, 10, false, 10 ; "no bump returns cached")]
    #[test_case(10, 10, true,  11 ; "bump increments cached")]
    #[test_case(10 + MAX_MISSING_IDENTITY_REVISIONS - 1, 10, false, 10 + MAX_MISSING_IDENTITY_REVISIONS - 1 ; "drift just below max serves from cache")]
    #[tokio::test]
    async fn fresh_cache_hit(cached_nonce: u64, last_platform: u64, bump: bool, expected: u64) {
        let cache = seeded_cache(1, cached_nonce, now_s(), last_platform);
        let settings = never_stale();
        let result = NonceCache::get_or_fetch_nonce(
            &cache,
            1u32,
            bump,
            &settings,
            DEFAULT_IDENTITY_NONCE_STALE_TIME_S,
            || async { panic!("should not fetch from platform") },
        )
        .await
        .unwrap()
        .0;
        assert_eq!(result, expected);
    }

    // --- Stale or drifted cache triggers re-fetch ---
    //                   (cached, cached_plat, platform_returns, bump, stale_by_drift, expected, expected_stored_plat)
    #[test_case(10, 10, 15, false, false, 15, 15 ; "stale uses higher platform")]
    #[test_case(10, 10, 15, true,  false, 16, 15 ; "stale uses higher platform with bump")]
    #[test_case(20, 10, 15, false, false, 20, 15 ; "preserves higher cached nonce")]
    #[test_case(20, 10, 15, true,  false, 21, 15 ; "preserves higher cached nonce with bump")]
    #[test_case(10,  5, 50, false, false, 50, 50 ; "platform much higher replaces cache")]
    #[test_case(10,  5, 50, true,  false, 51, 50 ; "platform much higher replaces cache with bump")]
    #[test_case(100, 90, 50 | (5 << 40), false, false, 100, 90 ; "upper bits stripped cache preserved")]
    #[test_case(10 + MAX_MISSING_IDENTITY_REVISIONS, 10, 10 + MAX_MISSING_IDENTITY_REVISIONS, false, true, 10 + MAX_MISSING_IDENTITY_REVISIONS, 10 + MAX_MISSING_IDENTITY_REVISIONS ; "drift at max triggers refetch")]
    #[tokio::test]
    async fn cache_refetch(
        cached_nonce: u64,
        cached_platform: u64,
        platform_returns: u64,
        bump: bool,
        stale_by_drift: bool,
        expected: u64,
        expected_stored_platform: u64,
    ) {
        let (timestamp, settings) = if stale_by_drift {
            (now_s(), never_stale())
        } else {
            (0, PutSettings::default())
        };
        let cache = seeded_cache(1, cached_nonce, timestamp, cached_platform);
        let result = fetch(&cache, bump, &settings, platform_returns).await;
        assert_eq!(result, expected);
        let mut guard = cache.lock().await;
        let entry = guard.get(&1u32).unwrap();
        assert_eq!(entry.last_fetched_platform_nonce, expected_stored_platform);
    }

    // --- Accepted window: a full window starts again from Platform's nonce
    //     once no nonce was handed out inside it for the settle time ---
    #[test_case(23, true, 34 ; "last accepted bump is preserved")]
    #[test_case(24, true, 11 ; "full window starts again before bump")]
    #[test_case(25, true, 11 ; "past window starts again before bump")]
    #[test_case(24, false, 10 ; "full window starts again on read")]
    #[test_case(25, false, 10 ; "past window starts again on read")]
    #[tokio::test]
    async fn should_recover_exhausted_window_on_fetch(drift: u64, bump: bool, expected: u64) {
        let platform_nonce = 10;
        let cache = seeded_cache(1, platform_nonce + drift, 0, platform_nonce);
        let result = fetch(&cache, bump, &PutSettings::default(), platform_nonce).await;
        assert_eq!(result, expected);
        let next_nonce = if bump {
            result
        } else {
            fetch(&cache, true, &PutSettings::default(), platform_nonce).await
        };
        assert!(accepted_by_platform(Some(platform_nonce), next_nonce));
        assert_eq!(
            cache
                .lock()
                .await
                .peek(&1)
                .unwrap()
                .last_fetched_platform_nonce,
            platform_nonce
        );
    }

    /// Answers the review on #5707: a nonce handed out within the settle time
    /// may belong to a transition Platform has not seen yet, so a full window
    /// does not reuse it.
    #[tokio::test]
    async fn should_not_reuse_a_recent_nonce_when_the_window_is_full() {
        let platform_nonce = 10;
        let full = platform_nonce + MAX_MISSING_IDENTITY_REVISIONS;
        let cache = seeded_cache(1, full, 0, platform_nonce);
        let handed_out_at = Instant::now();
        set_last_reservation(&cache, Some(handed_out_at)).await;

        // Counts up as before; Platform refuses this one.
        let past_window = fetch(&cache, true, &PutSettings::default(), platform_nonce).await;
        assert_eq!(past_window, full + 1);
        assert!(!accepted_by_platform(Some(platform_nonce), past_window));
        // A nonce Platform refuses does not hold off reuse.
        assert_eq!(last_reservation(&cache).await, Some(handed_out_at));

        // Once settled, the first nonce Platform has not seen comes back.
        set_last_reservation(&cache, Some(moved_back_by_settle_time(handed_out_at))).await;
        let reused = fetch(&cache, true, &PutSettings::default(), platform_nonce).await;
        assert_eq!(reused, platform_nonce + 1);
        assert!(accepted_by_platform(Some(platform_nonce), reused));
    }

    /// Answers the review on #5707: a nonce handed out past the window
    /// becomes usable when Platform moves, so the minute starts again then.
    #[tokio::test]
    async fn should_not_reuse_a_nonce_that_became_usable_when_platform_moved() {
        let platform_nonce = 10;
        let past_window = platform_nonce + MAX_MISSING_IDENTITY_REVISIONS + 1;
        // The last usable nonce was handed out long ago; `past_window` was
        // handed out since and did not count.
        let cache = seeded_cache(1, past_window, 0, platform_nonce);

        // Platform moved by one: `past_window` is usable now, and the window
        // is full again. It must not be handed out a second time.
        let moved = platform_nonce + 1;
        assert!(accepted_by_platform(Some(moved), past_window));
        let next = fetch(&cache, true, &PutSettings::default(), moved).await;
        assert_eq!(next, past_window + 1);
        let counted_at = last_reservation(&cache)
            .await
            .expect("the move counts as a nonce handed out");
        assert!(counted_at.elapsed() < RESERVATION_SETTLE_TIME);

        // A minute later with Platform still there, the unseen nonces come back.
        set_last_reservation(&cache, Some(moved_back_by_settle_time(counted_at))).await;
        let reused = fetch(&cache, true, &PutSettings::default(), moved).await;
        assert_eq!(reused, moved + 1);
        assert!(accepted_by_platform(Some(moved), reused));
    }

    /// #6590: an operation whose eligible keys all refuse to sign tries each
    /// of them, and each try reserves a nonce that is never sent. Repeating it
    /// passes the window Platform accepts. Once no nonce has been handed out
    /// for the settle time, a send gets a nonce Platform accepts again.
    #[test_case(false, Some(10) ; "identity")]
    #[test_case(true, Some(10) ; "identity contract")]
    #[test_case(true, None ; "identity contract never used")]
    #[tokio::test]
    async fn should_send_again_after_failed_operations_pass_the_window(
        contract: bool,
        stored: Option<u64>,
    ) {
        const KEYS_TRIED_PER_OPERATION: usize = 3;
        let mut sdk = crate::Sdk::new_mock();
        let identity_id = Identifier::default();
        let contract_id = Identifier::from([1; 32]);
        sdk.mock()
            .expect_fetch::<IdentityNonceFetcher, _>(identity_id, stored.map(IdentityNonceFetcher))
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch::<IdentityContractNonceFetcher, _>(
                (identity_id, contract_id),
                stored.map(IdentityContractNonceFetcher),
            )
            .await
            .unwrap();
        let cache = NonceCache::default();
        let settings = PutSettings::default();
        let reserve = || async {
            if contract {
                cache
                    .get_identity_contract_nonce(&sdk, identity_id, contract_id, true, &settings)
                    .await
                    .unwrap()
            } else {
                cache
                    .get_identity_nonce(&sdk, identity_id, true, &settings)
                    .await
                    .unwrap()
            }
        };

        // Fail operations until one leaves a nonce Platform refuses.
        let mut handed_out = Vec::new();
        while handed_out
            .last()
            .is_none_or(|&nonce| accepted_by_platform(stored, nonce))
        {
            for _ in 0..KEYS_TRIED_PER_OPERATION {
                handed_out.push(reserve().await);
            }
        }
        let mut distinct = handed_out.clone();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(
            distinct.len(),
            handed_out.len(),
            "a nonce was handed out twice"
        );
        let highest = distinct.last().copied().unwrap();

        // Right after, the newest nonces could still be on their way.
        let next = reserve().await;
        assert!(next > highest);
        assert!(!accepted_by_platform(stored, next));

        // Settled: the next send reuses the first nonce Platform has not seen.
        let_reservations_settle(&cache).await;
        let nonce = reserve().await;
        assert_eq!(nonce, stored.unwrap_or(0) + 1);
        assert!(accepted_by_platform(stored, nonce));
    }

    #[tokio::test]
    async fn should_preserve_broadcast_nonce_when_platform_lags() {
        let cache = seeded_cache(1, 11, 0, 10);
        // Nonce 11 was broadcast; a lagging response must not reissue it.
        assert_eq!(fetch(&cache, true, &PutSettings::default(), 10).await, 12);
        cache.lock().await.get_mut(&1).unwrap().last_fetch_timestamp = 0;
        // Even a response older than the last confirmed tip cannot erase it.
        assert_eq!(fetch(&cache, true, &PutSettings::default(), 0).await, 13);
        assert_eq!(
            cache
                .lock()
                .await
                .peek(&1)
                .unwrap()
                .last_fetched_platform_nonce,
            10
        );
    }

    #[tokio::test]
    async fn should_heal_exhausted_window_after_lagging_response() {
        let cache = seeded_cache(1, 124, 0, 100);
        assert_eq!(fetch(&cache, true, &PutSettings::default(), 50).await, 101);
        assert_eq!(
            cache
                .lock()
                .await
                .peek(&1)
                .unwrap()
                .last_fetched_platform_nonce,
            100
        );
    }

    /// With nothing stored, Platform's window ends at 23, one lower.
    #[test_case(MAX_MISSING_IDENTITY_REVISIONS - 1 ; "window full")]
    #[test_case(MAX_MISSING_IDENTITY_REVISIONS ; "past window")]
    #[tokio::test]
    async fn should_recover_to_valid_first_nonce(cached: u64) {
        let cache = seeded_cache(1, cached, 0, 0);
        let nonce = fetch(&cache, true, &PutSettings::default(), 0).await;
        assert_eq!(nonce, 1);
        assert!(accepted_by_platform(None, nonce));
    }

    #[test_case(None ; "nothing stored")]
    #[test_case(Some(10) ; "stored nonce")]
    fn should_match_platform_nonce_window_boundary(stored: Option<u64>) {
        let highest = highest_accepted_nonce(stored.unwrap_or(0));
        assert!(accepted_by_platform(stored, highest));
        assert!(!accepted_by_platform(stored, highest + 1));
    }

    // --- Multiple sequential bumps from cache ---
    #[tokio::test]
    async fn multiple_bumps_from_fresh_cache() {
        let cache = seeded_cache(1, 5, now_s(), 5);
        let settings = never_stale();
        for expected in 6..=10 {
            let result = NonceCache::get_or_fetch_nonce(
                &cache,
                1u32,
                true,
                &settings,
                DEFAULT_IDENTITY_NONCE_STALE_TIME_S,
                || async { panic!("should not fetch from platform") },
            )
            .await
            .unwrap()
            .0;
            assert_eq!(result, expected);
        }
        let mut guard = cache.lock().await;
        let entry = guard.get(&1u32).unwrap();
        assert_eq!(entry.current_nonce, 10);
        assert_eq!(
            entry.last_fetched_platform_nonce, 5,
            "last platform nonce unchanged through bumps"
        );
    }

    // --- Fetch error propagates, cache untouched ---
    #[tokio::test]
    async fn fetch_error_propagates_and_cache_unchanged() {
        let cache = seeded_cache(1, 10, 0, 10);
        let result = NonceCache::get_or_fetch_nonce(
            &cache,
            1u32,
            false,
            &Default::default(),
            DEFAULT_IDENTITY_NONCE_STALE_TIME_S,
            || async { Err(crate::Error::Generic("platform unavailable".to_string())) },
        )
        .await;
        assert!(result.is_err());
        let guard = cache.lock().await;
        let entry = guard.peek(&1u32).unwrap();
        assert_eq!(entry.current_nonce, 10);
        assert_eq!(
            entry.last_fetch_timestamp, 0,
            "timestamp should not have changed"
        );
        assert_eq!(entry.last_fetched_platform_nonce, 10);
    }

    // --- refresh marks entries stale, preserving cached nonce value ---
    #[tokio::test]
    async fn refresh_marks_stale_but_preserves_cached_nonce() {
        use drive_proof_verifier::types::IdentityNonceFetcher;

        let mut sdk = crate::Sdk::new_mock();
        let identity_id = Identifier::default();
        // Use default stale time so that STALE_TIMESTAMP (0) is detected
        // as stale, exercising the full Phase 2 + Phase 3 re-fetch path.
        let settings = PutSettings::default();

        // Mock: platform always returns nonce 10.
        sdk.mock()
            .expect_fetch::<IdentityNonceFetcher, _>(identity_id, Some(IdentityNonceFetcher(10u64)))
            .await
            .expect("set mock expectation");

        // Seed via initial fetch (platform returns 10, bump to 11).
        let nonce = sdk
            .get_identity_nonce(identity_id, true, Some(settings))
            .await
            .unwrap();
        assert_eq!(nonce, 11);

        // Bump again from cache (11 → 12).
        let nonce = sdk
            .get_identity_nonce(identity_id, true, Some(settings))
            .await
            .unwrap();
        assert_eq!(nonce, 12);

        // Simulate broadcast failure: refresh marks the entry stale
        // but preserves the cached nonce value (12).
        sdk.refresh_identity_nonce(&identity_id).await;

        // Next call re-fetches from Platform (returns 10, the old value
        // because the tx hasn't confirmed yet).  Phase 3 should see
        // max(cached=12, platform=10) = 12, then bump to 13.
        // This is the fix for dashpay/dash-evo-tool#588: without
        // preserving the cached nonce, we'd get 11 (same as the first
        // broadcast), causing "tx already exists in cache".
        let nonce = sdk
            .get_identity_nonce(identity_id, true, Some(settings))
            .await
            .unwrap();
        assert_eq!(nonce, 13);
    }

    /// Refresh followed by a Platform fetch returning a HIGHER nonce
    /// (the pending tx was confirmed) should use the Platform value.
    #[tokio::test]
    async fn refresh_uses_platform_nonce_when_higher() {
        use drive_proof_verifier::types::IdentityNonceFetcher;

        let mut sdk = crate::Sdk::new_mock();
        let identity_id = Identifier::default();
        // Use default stale time so that timestamp=0 is detected as stale.
        let settings = PutSettings::default();

        // First expectation: platform returns 10.
        sdk.mock()
            .expect_fetch::<IdentityNonceFetcher, _>(identity_id, Some(IdentityNonceFetcher(10u64)))
            .await
            .expect("set mock expectation");

        // Seed: platform=10, bump to 11.
        let nonce = sdk
            .get_identity_nonce(identity_id, true, Some(settings))
            .await
            .unwrap();
        assert_eq!(nonce, 11);

        sdk.refresh_identity_nonce(&identity_id).await;

        // Update expectation: platform now returns 20.
        sdk.mock()
            .remove_fetch_expectation::<IdentityNonceFetcher, _>(identity_id)
            .await;
        sdk.mock()
            .expect_fetch::<IdentityNonceFetcher, _>(identity_id, Some(IdentityNonceFetcher(20u64)))
            .await
            .expect("set mock expectation");

        // Phase 3: max(cached=11, platform=20) = 20, bump to 21.
        let nonce = sdk
            .get_identity_nonce(identity_id, true, Some(settings))
            .await
            .unwrap();
        assert_eq!(nonce, 21);
    }

    // --- First-time interaction: None → nonce 0 (issue #3169) ---
    #[tokio::test]
    async fn first_identity_nonce_defaults_to_zero_then_bumps_to_one() {
        use drive_proof_verifier::types::IdentityNonceFetcher;

        let mut sdk = crate::Sdk::new_mock();
        let identity_id = Identifier::default();
        let settings = PutSettings::default();

        // Platform returns None (identity has never interacted).
        sdk.mock()
            .expect_fetch::<IdentityNonceFetcher, _>(identity_id, None)
            .await
            .expect("set mock expectation");

        // Should default to 0 and bump to 1.
        let nonce = sdk
            .get_identity_nonce(identity_id, true, Some(settings))
            .await
            .unwrap();
        assert_eq!(nonce, 1, "first identity nonce should be 1 (0 bumped)");
    }

    #[tokio::test]
    async fn first_identity_contract_nonce_defaults_to_zero_then_bumps_to_one() {
        use drive_proof_verifier::types::IdentityContractNonceFetcher;

        let mut sdk = crate::Sdk::new_mock();
        let identity_id = Identifier::default();
        let contract_id = Identifier::from([1u8; 32]);
        let settings = PutSettings::default();

        // Platform returns None (identity has never interacted with contract).
        sdk.mock()
            .expect_fetch::<IdentityContractNonceFetcher, _>((identity_id, contract_id), None)
            .await
            .expect("set mock expectation");

        // Should default to 0 and bump to 1.
        let nonce = sdk
            .get_identity_contract_nonce(identity_id, contract_id, true, Some(settings))
            .await
            .unwrap();
        assert_eq!(
            nonce, 1,
            "first identity-contract nonce should be 1 (0 bumped)"
        );
    }

    #[tokio::test]
    async fn first_identity_nonce_defaults_to_zero_without_bump() {
        use drive_proof_verifier::types::IdentityNonceFetcher;

        let mut sdk = crate::Sdk::new_mock();
        let identity_id = Identifier::default();
        let settings = PutSettings::default();

        // Platform returns None (identity has never interacted).
        sdk.mock()
            .expect_fetch::<IdentityNonceFetcher, _>(identity_id, None)
            .await
            .expect("set mock expectation");

        // bump_first=false: should return the raw default of 0.
        let nonce = sdk
            .get_identity_nonce(identity_id, false, Some(settings))
            .await
            .unwrap();
        assert_eq!(nonce, 0, "first identity nonce without bump should be 0");
    }

    // --- Different keys are isolated ---
    #[tokio::test]
    async fn different_keys_are_isolated() {
        let cache = empty_cache();
        let settings = never_stale();

        // Seed two keys via fetches.
        for (key, val) in [(1u32, 100u64), (2u32, 200u64)] {
            NonceCache::get_or_fetch_nonce(
                &cache,
                key,
                true,
                &Default::default(),
                DEFAULT_IDENTITY_NONCE_STALE_TIME_S,
                || async move { Ok(val) },
            )
            .await
            .unwrap();
        }

        // Read back: each key has its own value, served from cache.
        for (key, expected) in [(1u32, 101u64), (2u32, 201u64)] {
            let result = NonceCache::get_or_fetch_nonce(
                &cache,
                key,
                false,
                &settings,
                DEFAULT_IDENTITY_NONCE_STALE_TIME_S,
                || async { panic!("should serve from cache") },
            )
            .await
            .unwrap()
            .0;
            assert_eq!(result, expected);
        }
    }

    // --- LRU eviction: oldest entry evicted when capacity exceeded ---
    #[tokio::test]
    async fn lru_eviction_when_capacity_exceeded() {
        let cap = NonZeroUsize::new(2).unwrap();
        let cache: Mutex<LruCache<u32, NonceCacheEntry>> = Mutex::new(LruCache::new(cap));

        // Insert 3 entries into a size-2 cache.
        for key in 1u32..=3 {
            NonceCache::get_or_fetch_nonce(
                &cache,
                key,
                false,
                &Default::default(),
                DEFAULT_IDENTITY_NONCE_STALE_TIME_S,
                || async move { Ok(key as u64 * 10) },
            )
            .await
            .unwrap();
        }

        let guard = cache.lock().await;
        // Key 1 should have been evicted (LRU).
        assert!(guard.peek(&1u32).is_none(), "key 1 should be evicted");
        assert!(guard.peek(&2u32).is_some(), "key 2 should still exist");
        assert!(guard.peek(&3u32).is_some(), "key 3 should still exist");
    }

    // --- SEC-001: Nonce overflow returns error on cache-hit bump ---
    #[tokio::test]
    async fn nonce_overflow_returns_error_on_cache_hit() {
        // Seed cache with nonce at the filter boundary.
        // last_fetched_platform_nonce must be close enough to avoid drift-triggered refetch.
        let cache = seeded_cache(
            1,
            IDENTITY_NONCE_VALUE_FILTER,
            now_s(),
            IDENTITY_NONCE_VALUE_FILTER,
        );
        let settings = never_stale();

        let result = NonceCache::get_or_fetch_nonce(
            &cache,
            1u32,
            true,
            &settings,
            DEFAULT_IDENTITY_NONCE_STALE_TIME_S,
            || async { panic!("should not fetch from platform") },
        )
        .await;

        assert!(
            matches!(result, Err(Error::NonceOverflow(n)) if n == IDENTITY_NONCE_VALUE_FILTER),
            "expected NonceOverflow error at filter max, got: {result:?}"
        );
    }

    // --- Cache-only bumps do NOT update last_fetch_timestamp ---
    #[tokio::test]
    async fn cache_bump_does_not_update_timestamp() {
        let original_ts = now_s() - 100; // 100 seconds ago
        let cache = seeded_cache(1, 10, original_ts, 10);
        let settings = never_stale();

        // Bump from cache (no platform fetch).
        NonceCache::get_or_fetch_nonce(
            &cache,
            1u32,
            true,
            &settings,
            DEFAULT_IDENTITY_NONCE_STALE_TIME_S,
            || async { panic!("should not fetch from platform") },
        )
        .await
        .unwrap();

        let mut guard = cache.lock().await;
        let entry = guard.get(&1u32).unwrap();
        assert_eq!(
            entry.last_fetch_timestamp, original_ts,
            "timestamp should not be updated on cache-only bump"
        );
    }

    // --- Concurrent bumps from fresh cache all produce unique nonces ---
    #[tokio::test]
    async fn concurrent_bumps_produce_unique_nonces() {
        use std::sync::Arc;

        // Keep under MAX_MISSING_IDENTITY_REVISIONS (24) so the drift
        // threshold is not hit and all tasks stay on the cache-hit path.
        let num_tasks: u64 = 20;
        let cache = Arc::new(seeded_cache(1, 0, now_s(), 0));
        let barrier = Arc::new(tokio::sync::Barrier::new(num_tasks as usize));

        let mut handles = Vec::with_capacity(num_tasks as usize);
        for _ in 0..num_tasks {
            let cache = Arc::clone(&cache);
            let barrier = Arc::clone(&barrier);
            handles.push(tokio::spawn(async move {
                barrier.wait().await;
                NonceCache::get_or_fetch_nonce(
                    &cache,
                    1u32,
                    true,
                    &PutSettings {
                        identity_nonce_stale_time_s: Some(u64::MAX),
                        ..Default::default()
                    },
                    DEFAULT_IDENTITY_NONCE_STALE_TIME_S,
                    || async { panic!("should not fetch from platform") },
                )
                .await
                .unwrap()
                .0
            }));
        }

        let mut nonces = Vec::with_capacity(num_tasks as usize);
        for handle in handles {
            nonces.push(handle.await.unwrap());
        }

        nonces.sort();
        let before = nonces.len();
        nonces.dedup();
        assert_eq!(
            nonces.len(),
            before,
            "duplicate nonces detected under concurrent access"
        );
        // Should be a contiguous range 1..=num_tasks (bumped from 0).
        assert_eq!(nonces, (1..=num_tasks).collect::<Vec<_>>());
    }

    // --- Concurrent stale fetches all produce unique nonces ---
    #[tokio::test]
    async fn concurrent_stale_fetches_produce_unique_nonces() {
        use std::sync::Arc;

        // More than the 24 Platform accepts above its nonce, all fetched
        // before any merges: none of them may be handed out twice.
        let num_tasks: u64 = 50;
        // Stale timestamp forces all tasks into Phase 2 (platform fetch).
        let cache = Arc::new(seeded_cache(1, 0, 0, 0));
        let barrier = Arc::new(tokio::sync::Barrier::new(num_tasks as usize));

        let mut handles = Vec::with_capacity(num_tasks as usize);
        for _ in 0..num_tasks {
            let cache = Arc::clone(&cache);
            let barrier = Arc::clone(&barrier);
            handles.push(tokio::spawn(async move {
                NonceCache::get_or_fetch_nonce(
                    &cache,
                    1u32,
                    true,
                    &PutSettings::default(),
                    DEFAULT_IDENTITY_NONCE_STALE_TIME_S,
                    || async {
                        // All callers must enter Phase 2 before any can merge.
                        barrier.wait().await;
                        Ok(100u64)
                    },
                )
                .await
                .unwrap()
                .0
            }));
        }

        let mut nonces = Vec::with_capacity(num_tasks as usize);
        for handle in handles {
            nonces.push(handle.await.unwrap());
        }

        nonces.sort();
        let before = nonces.len();
        nonces.dedup();
        assert_eq!(
            nonces.len(),
            before,
            "duplicate nonces detected under concurrent stale fetches"
        );
        // Counted up from the platform nonce, past the window, nothing reused.
        assert_eq!(nonces, (101..=100 + num_tasks).collect::<Vec<_>>());
    }

    // --- Reading after bump returns the bumped nonce without incrementing ---
    #[tokio::test]
    async fn read_after_bump_returns_bumped_nonce() {
        let cache = seeded_cache(1, 5, now_s(), 5);
        let settings = never_stale();

        // bump_first=true → 6
        let nonce = NonceCache::get_or_fetch_nonce(
            &cache,
            1u32,
            true,
            &settings,
            DEFAULT_IDENTITY_NONCE_STALE_TIME_S,
            || async { panic!("should not fetch from platform") },
        )
        .await
        .unwrap()
        .0;
        assert_eq!(nonce, 6);

        // bump_first=false → still 6
        let nonce = NonceCache::get_or_fetch_nonce(
            &cache,
            1u32,
            false,
            &settings,
            DEFAULT_IDENTITY_NONCE_STALE_TIME_S,
            || async { panic!("should not fetch from platform") },
        )
        .await
        .unwrap()
        .0;
        assert_eq!(nonce, 6);
    }

    /// The upper bit by which Platform, whose nonce is `tip`, marks the lower
    /// `nonce` as one it has not seen.
    fn not_seen(tip: u64, nonce: u64) -> u64 {
        1 << (tip - nonce - 1 + IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES)
    }

    /// A mock SDK on which Platform stores `stored` as the nonce of the
    /// identity it returns.
    async fn sdk_storing_identity_nonce(stored: u64) -> (crate::Sdk, Identifier) {
        let mut sdk = crate::Sdk::new_mock();
        let identity_id = Identifier::from([7; 32]);
        store_identity_nonce(&mut sdk, identity_id, stored).await;
        (sdk, identity_id)
    }

    async fn store_identity_nonce(sdk: &mut crate::Sdk, identity_id: Identifier, stored: u64) {
        sdk.mock()
            .remove_fetch_expectation::<IdentityNonceFetcher, _>(identity_id)
            .await;
        sdk.mock()
            .expect_fetch::<IdentityNonceFetcher, _>(
                identity_id,
                Some(IdentityNonceFetcher(stored)),
            )
            .await
            .unwrap();
    }

    /// Dates every hand-out of a nonce asked back to the settle time ago.
    fn let_asked_back_nonces_settle(sdk: &crate::Sdk) {
        for handed_out in sdk.nonce_cache.asked_back().values_mut() {
            *handed_out = handed_out.map(|(at, id)| (moved_back_by_settle_time(at), id));
        }
    }

    async fn next_identity_nonce(sdk: &crate::Sdk, identity_id: Identifier) -> u64 {
        sdk.get_identity_nonce(identity_id, true, None)
            .await
            .unwrap()
    }

    /// #7700: a transition signed on nonce 1 was refused when it arrived, and
    /// the identity went on to nonce 4. Asked back, nonce 1 goes to the
    /// identity's next transition, once, and the transitions after it count on
    /// from where the cache was.
    #[tokio::test]
    async fn should_hand_a_nonce_asked_back_to_the_next_transition_once() {
        let (sdk, identity_id) = sdk_storing_identity_nonce(4 | not_seen(4, 1)).await;
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 5);

        sdk.reuse_identity_nonce(identity_id, 1);
        // A read without a bump is no transition, and takes nothing.
        assert_eq!(
            sdk.get_identity_nonce(identity_id, false, None)
                .await
                .unwrap(),
            5
        );
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 1);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 6);

        // Asked back again while the transition that took it may be on its
        // way: not handed out a second time.
        sdk.reuse_identity_nonce(identity_id, 1);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 7);
    }

    /// A nonce asked back that Platform has used since, or that fell out of
    /// the window it accepts, is not signed again, and the request is dropped.
    #[test_case(4, 1 ; "used since")]
    #[test_case(4, 4 ; "used at the tip")]
    #[test_case(30, 1 ; "too far in the past")]
    #[test_case(4, 40 ; "too far ahead")]
    #[tokio::test]
    async fn should_not_hand_out_a_nonce_asked_back_that_platform_refuses(
        stored: u64,
        asked_back: u64,
    ) {
        let (sdk, identity_id) = sdk_storing_identity_nonce(stored).await;
        let tip = stored & IDENTITY_NONCE_VALUE_FILTER;

        sdk.reuse_identity_nonce(identity_id, asked_back);

        assert_eq!(next_identity_nonce(&sdk, identity_id).await, tip + 1);
        assert!(sdk.nonce_cache.asked_back().is_empty());
    }

    /// Nonces no transition can carry are not kept.
    #[tokio::test]
    async fn should_not_keep_a_nonce_no_transition_can_carry() {
        let (sdk, identity_id) = sdk_storing_identity_nonce(4).await;

        sdk.reuse_identity_nonce(identity_id, 0);
        sdk.reuse_identity_nonce(identity_id, IDENTITY_NONCE_VALUE_FILTER + 1);

        assert!(sdk.nonce_cache.asked_back().is_empty());
    }

    /// After a restart the cache holds nothing of the identity, and Platform
    /// is still at the nonce below the one asked back. The reservation after
    /// the one that takes it must not be handed the same number.
    #[tokio::test]
    async fn should_count_on_above_a_nonce_asked_back_that_is_platforms_next() {
        let (sdk, identity_id) = sdk_storing_identity_nonce(3).await;

        sdk.reuse_identity_nonce(identity_id, 4);

        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 4);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 5);
    }

    /// A nonce asked back for another identity is not handed to this one.
    #[tokio::test]
    async fn should_hand_a_nonce_asked_back_to_its_own_identity_only() {
        let (mut sdk, identity_id) = sdk_storing_identity_nonce(4 | not_seen(4, 1)).await;
        let other = Identifier::from([8; 32]);
        store_identity_nonce(&mut sdk, other, 4 | not_seen(4, 1)).await;

        sdk.reuse_identity_nonce(other, 1);

        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 5);
        assert_eq!(next_identity_nonce(&sdk, other).await, 1);
    }

    /// The transition that took a nonce asked back was never signed (the user
    /// declined): the nonce goes to the next transition instead.
    #[tokio::test]
    async fn should_hand_out_a_nonce_asked_back_again_when_its_transition_is_not_signed() {
        let (sdk, identity_id) = sdk_storing_identity_nonce(4 | not_seen(4, 1)).await;
        sdk.reuse_identity_nonce(identity_id, 1);

        let declined = sdk
            .sign_with_identity_nonce(identity_id, None, |nonce| async move {
                assert_eq!(nonce, 1);
                Err::<dpp::state_transition::StateTransition, _>(Error::Generic(
                    "the user declined".to_string(),
                ))
            })
            .await;

        assert!(declined.is_err());
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 1);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 5);
    }

    /// The transition that took a nonce asked back did not use it (a node
    /// refused that one too). Asked back once the settle time has passed, the
    /// nonce is handed out again.
    #[tokio::test]
    async fn should_hand_out_a_nonce_asked_back_again_after_the_settle_time() {
        let (sdk, identity_id) = sdk_storing_identity_nonce(4 | not_seen(4, 1)).await;
        sdk.reuse_identity_nonce(identity_id, 1);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 1);

        let_asked_back_nonces_settle(&sdk);
        sdk.reuse_identity_nonce(identity_id, 1);

        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 1);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 5);
    }

    /// A signer that answers late: the nonce it took was asked back anew
    /// meanwhile and handed to a second transition. When the first one fails
    /// to sign, its give-back must not take the nonce from the second, so no
    /// third transition is handed it.
    #[tokio::test]
    async fn should_not_give_back_a_nonce_asked_back_that_a_later_transition_holds() {
        let (sdk, identity_id) = sdk_storing_identity_nonce(4 | not_seen(4, 1)).await;
        let settings = PutSettings::default();
        let cache = &sdk.nonce_cache;
        sdk.reuse_identity_nonce(identity_id, 1);
        let first = cache
            .reserve_identity_nonce(&sdk, identity_id, &settings)
            .await
            .unwrap();
        let_asked_back_nonces_settle(&sdk);
        sdk.reuse_identity_nonce(identity_id, 1);
        let second = cache
            .reserve_identity_nonce(&sdk, identity_id, &settings)
            .await
            .unwrap();
        assert_eq!((first.nonce, second.nonce), (1, 1));

        assert!(!cache.release_identity_nonce(identity_id, first).await);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 5);

        // The transition that holds it gives it back.
        assert!(cache.release_identity_nonce(identity_id, second).await);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 1);
    }

    /// A node behind the highest nonce the cache has seen Platform hold shows
    /// nonce 6 as unused. Nothing is handed out on its word, the cache counts
    /// on from where it was, and the request waits for a read that is not
    /// behind.
    #[tokio::test]
    async fn should_not_hand_out_a_nonce_asked_back_on_a_lagging_response() {
        let (mut sdk, identity_id) = sdk_storing_identity_nonce(10).await;
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 11);
        store_identity_nonce(&mut sdk, identity_id, 5).await;

        sdk.reuse_identity_nonce(identity_id, 6);

        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 12);
        assert_eq!(sdk.nonce_cache.asked_back().len(), 1);
        store_identity_nonce(&mut sdk, identity_id, 10 | not_seen(10, 6)).await;
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 6);
    }

    /// The same for a node one block behind that shows the same nonce as
    /// Platform's highest: which lower nonces it has not seen is the older
    /// state's word, and the later state may have used the one asked back.
    #[tokio::test]
    async fn should_not_hand_out_a_nonce_asked_back_on_a_read_proved_at_an_older_block() {
        let (mut sdk, identity_id) = sdk_storing_identity_nonce(10 | not_seen(10, 6)).await;
        sdk.mock().set_response_height(100);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 11);
        assert_eq!(sdk.last_seen_height(), 100);
        sdk.mock()
            .set_response_height_for::<IdentityNonceFetcher, _>(identity_id, 99);

        sdk.reuse_identity_nonce(identity_id, 6);

        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 12);
        assert_eq!(sdk.nonce_cache.asked_back().len(), 1);
        sdk.mock()
            .set_response_height_for::<IdentityNonceFetcher, _>(identity_id, 100);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 6);
    }

    /// A node that is behind answers a transition of an identity the cache
    /// holds nothing of, and the usual path hands out the very nonce that
    /// waits to be asked back. That is its hand-out: the next transition is
    /// not handed the same nonce as one asked back.
    #[tokio::test]
    async fn should_not_hand_out_twice_a_nonce_asked_back_that_the_usual_path_handed_out() {
        let (mut sdk, identity_id) = sdk_storing_identity_nonce(10).await;
        let other = Identifier::from([8; 32]);
        store_identity_nonce(&mut sdk, other, 3).await;
        sdk.mock().set_response_height(100);
        assert_eq!(next_identity_nonce(&sdk, other).await, 4);
        assert_eq!(sdk.last_seen_height(), 100);
        sdk.mock()
            .set_response_height_for::<IdentityNonceFetcher, _>(identity_id, 99);

        sdk.reuse_identity_nonce(identity_id, 11);

        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 11);
        sdk.mock()
            .set_response_height_for::<IdentityNonceFetcher, _>(identity_id, 100);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 12);
    }

    /// An SDK built without a height tolerance keeps no mark of the blocks its
    /// answers were proved at. A read for a nonce asked back is still held to
    /// the earlier reads made for one.
    #[tokio::test]
    async fn should_hold_reads_for_a_nonce_asked_back_to_their_own_height_mark() {
        let mut sdk = crate::SdkBuilder::new_mock()
            .with_height_tolerance(None)
            .build()
            .unwrap();
        let identity_id = Identifier::from([7; 32]);
        store_identity_nonce(&mut sdk, identity_id, 10 | not_seen(10, 6)).await;
        sdk.mock().set_response_height(100);
        sdk.reuse_identity_nonce(identity_id, 6);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 6);
        assert_eq!(sdk.last_seen_height(), 0);
        let_asked_back_nonces_settle(&sdk);
        sdk.mock().set_response_height(99);

        sdk.reuse_identity_nonce(identity_id, 6);

        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 11);
        sdk.mock().set_response_height(100);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 6);
    }

    /// A read that fails fails the transition and keeps the request: the next
    /// transition is handed the nonce asked back.
    #[tokio::test]
    async fn should_keep_a_nonce_asked_back_when_platform_cannot_be_read() {
        let (mut sdk, identity_id) = sdk_storing_identity_nonce(4 | not_seen(4, 1)).await;
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 5);
        sdk.reuse_identity_nonce(identity_id, 1);
        sdk.mock()
            .remove_fetch_expectation::<IdentityNonceFetcher, _>(identity_id)
            .await;

        sdk.get_identity_nonce(identity_id, true, None)
            .await
            .expect_err("no node answers the nonce read");

        store_identity_nonce(&mut sdk, identity_id, 4 | not_seen(4, 1)).await;
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 1);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 6);
    }

    /// The read that finds a nonce asked back already used also shows that
    /// Platform moved on (another client). The transition is handed the nonce
    /// after Platform's, not the one after the cache's older view.
    #[tokio::test]
    async fn should_count_on_from_the_read_that_refused_a_nonce_asked_back() {
        let (mut sdk, identity_id) = sdk_storing_identity_nonce(4).await;
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 5);
        store_identity_nonce(&mut sdk, identity_id, 9).await;

        sdk.reuse_identity_nonce(identity_id, 5);

        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 10);
    }

    /// Builders asking at the same moment: one is handed the nonce asked
    /// back, and the others distinct new ones.
    #[tokio::test(flavor = "multi_thread")]
    async fn should_hand_a_nonce_asked_back_to_one_of_several_concurrent_transitions() {
        let (sdk, identity_id) = sdk_storing_identity_nonce(4 | not_seen(4, 1)).await;
        sdk.reuse_identity_nonce(identity_id, 1);

        let builders: Vec<_> = (0..8)
            .map(|_| {
                let sdk = sdk.clone();
                tokio::spawn(async move { next_identity_nonce(&sdk, identity_id).await })
            })
            .collect();
        let mut nonces = Vec::new();
        for builder in builders {
            nonces.push(builder.await.unwrap());
        }

        nonces.sort_unstable();
        assert_eq!(nonces, [1, 5, 6, 7, 8, 9, 10, 11]);
    }

    /// A nonce handed out and never asked back again is forgotten, so the
    /// requests do not pile up.
    #[tokio::test]
    async fn should_forget_a_nonce_asked_back_once_it_was_handed_out_and_settled() {
        let (sdk, identity_id) = sdk_storing_identity_nonce(4 | not_seen(4, 1)).await;
        sdk.reuse_identity_nonce(identity_id, 1);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 1);
        let_asked_back_nonces_settle(&sdk);

        sdk.reuse_identity_nonce(Identifier::from([9; 32]), 2);

        assert_eq!(
            sdk.nonce_cache.asked_back().keys().collect::<Vec<_>>(),
            [&(Identifier::from([9; 32]), 2)]
        );
    }

    /// Reserves the next nonce of key 1, as a builder does, Platform reporting
    /// `platform_nonce` if asked.
    async fn reserve(
        cache: &Mutex<LruCache<u32, NonceCacheEntry>>,
        platform_nonce: u64,
    ) -> NonceReservation {
        NonceCache::get_or_fetch_nonce(
            cache,
            1u32,
            true,
            &never_stale(),
            DEFAULT_IDENTITY_NONCE_STALE_TIME_S,
            || async move { Ok(platform_nonce) },
        )
        .await
        .unwrap()
        .1
        .expect("a bumped nonce carries its reservation")
    }

    async fn current_nonce(cache: &Mutex<LruCache<u32, NonceCacheEntry>>) -> u64 {
        cache.lock().await.peek(&1).unwrap().current_nonce
    }

    /// A nonce given back is the next one handed out, and the release does not
    /// count as a hand-out: when the cache last handed out a usable nonce is
    /// what it was before the reservation, so the release neither starts nor
    /// extends the minute that holds off reuse. A reservation given back once
    /// is not given back again.
    #[tokio::test]
    async fn should_hand_out_a_given_back_nonce_again_without_counting_it() {
        let cache = seeded_cache(1, 5, now_s(), 5);
        let earlier = moved_back_by_settle_time(Instant::now());
        set_last_reservation(&cache, Some(earlier)).await;

        let reservation = reserve(&cache, 5).await;
        assert_eq!(reservation.nonce, 6);
        assert_ne!(last_reservation(&cache).await, Some(earlier));

        assert!(NonceCache::release(&cache, 1u32, reservation).await);
        assert_eq!(current_nonce(&cache).await, 5);
        assert_eq!(last_reservation(&cache).await, Some(earlier));

        let again = reserve(&cache, 5).await;
        assert_eq!(again.nonce, 6, "the nonce given back is handed out again");
        assert!(
            !NonceCache::release(&cache, 1u32, reservation).await,
            "the first reservation was given back already"
        );
        assert_eq!(current_nonce(&cache).await, 6);
    }

    /// A release is a compare-and-set: once a later nonce was handed out (a
    /// concurrent builder), the earlier one is not given back and stays unused,
    /// so the later holder's nonce is never handed out again. The gap is left
    /// to the window's recovery.
    #[tokio::test]
    async fn should_keep_a_nonce_unused_once_a_later_one_was_handed_out() {
        let cache = seeded_cache(1, 5, now_s(), 5);
        let first = reserve(&cache, 5).await;
        let second = reserve(&cache, 5).await;
        assert_eq!((first.nonce, second.nonce), (6, 7));

        assert!(!NonceCache::release(&cache, 1u32, first).await);
        assert_eq!(
            current_nonce(&cache).await,
            7,
            "the later reservation stands"
        );
        assert_eq!(reserve(&cache, 5).await.nonce, 8);
    }

    /// A nonce the cache no longer holds as its newest is not given back: one
    /// whose entry was evicted, or one the cache moved off since (it started
    /// again from Platform's nonce).
    #[tokio::test]
    async fn should_not_give_back_a_nonce_the_cache_no_longer_holds() {
        let cache = seeded_cache(1, 5, now_s(), 5);
        let reservation = reserve(&cache, 5).await;
        cache.lock().await.pop(&1);
        assert!(!NonceCache::release(&cache, 1u32, reservation).await);

        let cache = seeded_cache(1, 5, now_s(), 5);
        let reservation = reserve(&cache, 5).await;
        cache.lock().await.peek_mut(&1).unwrap().current_nonce = 3;
        assert!(!NonceCache::release(&cache, 1u32, reservation).await);
        assert_eq!(current_nonce(&cache).await, 3);
    }

    /// A full window whose reservations settled starts again from Platform's
    /// nonce. Giving back the nonce that reservation handed out leaves the
    /// minute as settled as it was, so the next reservation is not held off,
    /// and it is handed the same number again.
    #[tokio::test]
    async fn should_not_hold_off_a_recovered_window_after_a_give_back() {
        let platform = 5;
        let full = highest_accepted_nonce(platform);
        let cache = seeded_cache(1, full, now_s(), platform);
        let settled = moved_back_by_settle_time(Instant::now());
        set_last_reservation(&cache, Some(settled)).await;

        let reservation = reserve(&cache, platform).await;
        assert_eq!(reservation.nonce, platform + 1, "the window started again");
        assert!(NonceCache::release(&cache, 1u32, reservation).await);
        assert_eq!(current_nonce(&cache).await, platform);
        assert_eq!(last_reservation(&cache).await, Some(settled));

        assert_eq!(reserve(&cache, platform).await.nonce, platform + 1);
    }

    /// A reservation of an entry the cache evicted is not given back, even
    /// once the entry is created again holding the same nonce: the new entry's
    /// reservation stands, and the next builder is handed the nonce after it.
    #[tokio::test]
    async fn should_not_give_back_a_reservation_of_an_entry_evicted_and_created_again() {
        let cache = seeded_cache(1, 5, now_s(), 5);
        let evicted = reserve(&cache, 5).await;
        cache.lock().await.pop(&1);
        let again = reserve(&cache, 5).await;
        assert_eq!(
            (evicted.nonce, again.nonce),
            (6, 6),
            "Platform has not moved"
        );

        assert!(!NonceCache::release(&cache, 1u32, evicted).await);
        assert_eq!(current_nonce(&cache).await, 6, "the new reservation stands");
        assert_eq!(reserve(&cache, 5).await.nonce, 7);
    }

    /// A reconciliation with Platform while a reservation is out ends what it
    /// may give back: here it learns that Platform holds the reserved nonce
    /// (another session sent a transition with it), so giving it back would
    /// hand out a nonce Platform refuses as already used.
    #[tokio::test]
    async fn should_not_give_back_a_nonce_once_the_cache_reconciled_with_platform() {
        let cache = seeded_cache(1, 5, now_s(), 5);
        let reservation = reserve(&cache, 5).await;
        assert_eq!(reservation.nonce, 6);
        cache
            .lock()
            .await
            .peek_mut(&1)
            .unwrap()
            .last_fetch_timestamp = STALE_TIMESTAMP;
        // A read without a bump, of the entry gone stale, reconciles.
        assert_eq!(fetch(&cache, false, &PutSettings::default(), 6).await, 6);

        assert!(!NonceCache::release(&cache, 1u32, reservation).await);
        assert_eq!(current_nonce(&cache).await, 6);
        assert_eq!(reserve(&cache, 6).await.nonce, 7);
    }

    /// A reconciliation ends what a reservation made before it may give back even when the
    /// reserved nonce is still above the one Platform holds. With the window full, a nonce
    /// handed out past it (30) is out when a read without a bump learns Platform moved (5 to
    /// 6): that read counts the nonces past the old window as handed out now, holding off
    /// their reuse for a minute. Giving 30 back would undo that hold and hand out 30 again
    /// while it may be on its way; the next builder is handed 31.
    #[tokio::test]
    async fn should_not_give_back_a_nonce_past_the_window_once_platform_moved() {
        let platform = 5;
        let full = highest_accepted_nonce(platform);
        let cache = seeded_cache(1, full, now_s(), platform);
        set_last_reservation(&cache, Some(Instant::now())).await;

        let past_the_window = reserve(&cache, platform).await;
        assert_eq!(past_the_window.nonce, full + 1);
        assert_eq!(
            fetch(&cache, false, &never_stale(), platform + 1).await,
            full + 1
        );

        assert!(!NonceCache::release(&cache, 1u32, past_the_window).await);
        assert_eq!(reserve(&cache, platform + 1).await.nonce, full + 2);
    }

    async fn is_from_memory(sdk: &crate::Sdk, identity_id: Identifier, nonce: u64) -> bool {
        sdk.nonce_cache
            .is_from_memory(identity_id, None, nonce)
            .await
    }

    /// Only a nonce the cache counted on to is one no other transition of this SDK took: not
    /// the one Platform's was read for, and none it did not hand out.
    #[tokio::test]
    async fn should_know_the_nonces_it_handed_out_from_memory() {
        let (mut sdk, identity_id) = sdk_storing_identity_nonce(4).await;
        assert!(!is_from_memory(&sdk, identity_id, 5).await, "never read");
        for nonce in 5..=7 {
            assert_eq!(next_identity_nonce(&sdk, identity_id).await, nonce);
        }
        for (nonce, expected) in [(4, false), (5, false), (6, true), (7, true), (8, false)] {
            assert_eq!(
                is_from_memory(&sdk, identity_id, nonce).await,
                expected,
                "{nonce}"
            );
        }
        assert!(!is_from_memory(&sdk, Identifier::from([8; 32]), 6).await);

        // Read again for the next one, and counted on from there.
        store_identity_nonce(&mut sdk, identity_id, 9).await;
        sdk.refresh_identity_nonce(&identity_id).await;
        assert!(
            is_from_memory(&sdk, identity_id, 7).await,
            "a refusal marks the entry stale and forgets nothing"
        );
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 10);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 11);
        for (nonce, expected) in [(7, false), (10, false), (11, true)] {
            assert_eq!(
                is_from_memory(&sdk, identity_id, nonce).await,
                expected,
                "{nonce}"
            );
        }
    }

    /// A read without a bump hands out nothing, so the nonce after it may be one a transition
    /// signed before a restart holds.
    #[tokio::test]
    async fn should_not_call_the_nonce_after_a_plain_read_one_from_memory() {
        let (sdk, identity_id) = sdk_storing_identity_nonce(4).await;
        sdk.get_identity_nonce(identity_id, false, None)
            .await
            .unwrap();
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 5);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 6);
        assert!(!is_from_memory(&sdk, identity_id, 5).await);
        assert!(is_from_memory(&sdk, identity_id, 6).await);
    }

    /// The holder of a nonce asked back relies on at most one of two transitions executing, so
    /// the refusal of the other must stand.
    #[tokio::test]
    async fn should_not_call_a_nonce_asked_back_one_from_memory() {
        let (sdk, identity_id) = sdk_storing_identity_nonce(4 | not_seen(4, 1)).await;
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 5);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 6);
        assert!(is_from_memory(&sdk, identity_id, 6).await);

        sdk.reuse_identity_nonce(identity_id, 1);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 1);
        assert!(!is_from_memory(&sdk, identity_id, 1).await);
        // Asked back after it was handed out from memory.
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 7);
        assert!(is_from_memory(&sdk, identity_id, 7).await);
        sdk.reuse_identity_nonce(identity_id, 7);
        assert!(!is_from_memory(&sdk, identity_id, 7).await);
    }

    /// A full window that starts again hands out numbers it handed out before: until it is
    /// past them, an earlier transition of this SDK may be what used one.
    #[tokio::test]
    async fn should_not_call_a_nonce_handed_out_twice_one_from_memory() {
        let (sdk, identity_id) = sdk_storing_identity_nonce(4).await;
        let full = highest_accepted_nonce(4);
        for nonce in 5..=full {
            assert_eq!(next_identity_nonce(&sdk, identity_id).await, nonce);
        }
        let_reservations_settle(&sdk.nonce_cache).await;

        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 5);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 6);

        assert!(!is_from_memory(&sdk, identity_id, 6).await);
    }

    /// A nonce given back unsigned was never sent, so its next holder is the first.
    #[tokio::test]
    async fn should_call_a_nonce_given_back_one_from_memory() {
        let (sdk, identity_id) = sdk_storing_identity_nonce(4).await;
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 5);
        let reservation = sdk
            .nonce_cache
            .reserve_identity_nonce(&sdk, identity_id, &PutSettings::default())
            .await
            .unwrap();
        assert_eq!(reservation.nonce, 6);
        assert!(
            sdk.nonce_cache
                .release_identity_nonce(identity_id, reservation)
                .await
        );
        assert!(!is_from_memory(&sdk, identity_id, 6).await);
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 6);
        assert!(is_from_memory(&sdk, identity_id, 6).await);
    }

    /// An entry evicted from a full cache takes with it what it handed out, so the entry that
    /// replaces it cannot tell which of its nonces another transition holds.
    #[tokio::test]
    async fn should_not_call_a_nonce_one_from_memory_once_its_entry_may_have_been_evicted() {
        let (sdk, identity_id) = sdk_storing_identity_nonce(4).await;
        for nonce in 5..=6 {
            assert_eq!(next_identity_nonce(&sdk, identity_id).await, nonce);
        }
        assert!(is_from_memory(&sdk, identity_id, 6).await);
        {
            let mut entries = sdk.nonce_cache.identity_nonces.lock().await;
            let entry = *entries.peek(&identity_id).unwrap();
            for other in 0..DEFAULT_NONCE_CACHE_SIZE.get() as u32 {
                let mut id = [9; 32];
                id[..4].copy_from_slice(&other.to_be_bytes());
                entries.put(Identifier::from(id), entry);
            }
            assert!(entries.peek(&identity_id).is_none(), "evicted");
        }

        for nonce in 5..=6 {
            assert_eq!(next_identity_nonce(&sdk, identity_id).await, nonce);
        }

        assert!(!is_from_memory(&sdk, identity_id, 6).await);
    }

    /// An entry marked stale is read again even with settings under which none goes stale by
    /// time: a write signed again after a refusal must not count on from the refused nonce.
    #[tokio::test]
    async fn should_read_an_entry_marked_stale_whatever_the_settings() {
        let (mut sdk, identity_id) = sdk_storing_identity_nonce(4).await;
        assert_eq!(next_identity_nonce(&sdk, identity_id).await, 5);
        store_identity_nonce(&mut sdk, identity_id, 9).await;
        sdk.refresh_identity_nonce(&identity_id).await;
        assert_eq!(
            sdk.get_identity_nonce(identity_id, true, Some(never_stale()))
                .await
                .unwrap(),
            10
        );
    }
}
