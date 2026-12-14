//! In-memory registry backing the deferred build → broadcast/release core-send
//! lifecycle (BIP70 / BIP270 "sign now, submit on merchant ack").
//!
//! The regular send path
//! ([`CoreWallet::finalize_transaction`](crate::CoreWallet::finalize_transaction)
//! then
//! [`CoreWallet::broadcast_finalized_transaction`](crate::CoreWallet::broadcast_finalized_transaction))
//! builds and signs in one call and broadcasts in the next, with nothing in
//! between. BIP70-style flows must put a wait there: sign now (reserving the
//! funding UTXOs), hand the raw bytes to a merchant server, and broadcast
//! **only** once the server acks — or release the reservation if it nacks /
//! the user abandons.
//!
//! `TransactionBuilder::build_signed` already reserves the selected UTXOs in the
//! funding account's `ReservationSet` and leaves the reservation held on
//! success (see [`crate::wallet::reservations`]). This registry owns the built
//! transaction and its held reservation between build and submission, keyed by
//! an opaque [`ReservationToken`], and enforces the lifecycle invariants:
//!
//! * [`broadcast`](SignedPaymentRegistry::broadcast) validates the wallet
//!   binding **under the lock** and removes **only a matching** entry, so a
//!   repeated or concurrent broadcast of the same token can never
//!   double-broadcast — the second caller finds nothing and gets
//!   [`SignedPaymentError::StaleToken`] — and a wrong-wallet caller cannot
//!   consume (and thereby strand) the rightful owner's token.
//! * [`release`](SignedPaymentRegistry::release) is idempotent: releasing an
//!   unknown / already-consumed token is a silent no-op.
//! * A token is bound to the exact wallet *generation* it was minted against
//!   ([`CoreWallet::is_same_generation`](crate::CoreWallet::is_same_generation) —
//!   the same identity the V2 finalized-transaction handle path uses). Two
//!   wallets sharing one multi-wallet `PlatformWalletManager`, or a re-created
//!   wallet under the same id whose in-memory `ReservationSet` no longer holds
//!   the inputs, are both told apart: broadcasting through either is a
//!   [`SignedPaymentError::WalletMismatch`] rather than a spend against stale
//!   state. That check happens at the registry lock, but the reservation
//!   cleanup that follows it runs later, off the registry lock — so the
//!   check-then-cleanup is *not* one atomic step against a same-id recreation.
//!   The cleanup is made safe on its own: every reservation release
//!   ([`CoreWallet::release_transaction_reservation`]) re-validates the
//!   generation and mutates the `ReservationSet` under a single manager-lock
//!   hold, acting only if the wallet still registered under the id is the same
//!   generation the token captured (its per-generation balance `Arc`). A
//!   recreation needs the manager write lock, so it cannot slip between that
//!   check and the release; a stale token can therefore never free a re-created
//!   generation's reservation.
//! * A token has a bounded lifetime
//!   ([`RESERVATION_MAX_AGE_BLOCKS`](crate::wallet::reservations::RESERVATION_MAX_AGE_BLOCKS)). Once the
//!   wallet's `last_processed_height` has advanced far enough past the height at
//!   which `build_signed` / `finalize_transaction` stamped the reservation that
//!   key-wallet's own `ReservationSet` TTL could have swept and re-selected the
//!   funding UTXO for an unrelated build, a **broadcast** would spend against
//!   state that may no longer be its own — so it is refused with
//!   [`SignedPaymentError::StaleReservationToken`] and the caller must rebuild.
//!   The stale entry's *reservation*, however, is still reconciled on the way
//!   out: key-wallet's `release_reservation_if_owner` (the per-reservation
//!   ownership check the funding token unlocks) frees the inputs only while
//!   this build still owns them and no-ops after a sweep/re-reservation, so
//!   releasing is safe at any age — and necessary, since below the TTL the
//!   inputs are typically still held and the demanded rebuild would otherwise
//!   fail selection. Only a token-less entry falls back to drop-without-release
//!   (its by-outpoint release is unguarded).
//!
//! ## Process-death semantics
//!
//! The registry and the underlying `ReservationSet` are both in-memory. An app
//! crash between build and broadcast drops the registry entry **and** the
//! reservation together, so nothing leaks across a restart — the UTXOs are
//! spendable again on reload. This matches dashj's behaviour (its in-flight
//! reservations are likewise memory-only). No on-disk reservation persistence
//! exists to follow.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use dashcore::{Transaction, Txid};
// key-wallet's UTXO-reservation token, distinct from this registry's own
// `ReservationToken` (the u64 payment handle below). Aliased so the two never
// blur: the funding token identifies the reserved *inputs* for an owner-guarded
// release, the payment handle identifies the *registered payment*.
use key_wallet::ReservationToken as FundingReservationToken;

use crate::broadcaster::TransactionBroadcaster;
use crate::wallet::core::{CoreWallet, SignedCoreTransaction};
// The age bound and its predicate are shared with the atomic finalized-
// transaction handle path (`broadcast_finalized_transaction`), so both surfaces
// measure a reservation's lifetime against key-wallet's TTL with one number.
use crate::wallet::reservations::reservation_expired;
use crate::{PaymentDelivery, PlatformWalletError};

/// Opaque handle to a registered, signed-but-unsent payment. Minted by
/// [`SignedPaymentRegistry::register`]; consumed by
/// [`SignedPaymentRegistry::broadcast`] or
/// [`SignedPaymentRegistry::release`]. Values are unique for the process
/// lifetime and never reused, so a stale token can always be recognised.
///
/// A distinct newtype rather than a bare `u64` alias so a payment handle can
/// never be silently confused with any other numeric identifier (the funding
/// [`FundingReservationToken`], an account index, a raw height). It crosses the
/// C ABI as a `u64` — [`from`](ReservationToken::from) / [`as_u64`](ReservationToken::as_u64)
/// are the only conversions, applied at the FFI boundary.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ReservationToken(u64);

impl ReservationToken {
    /// The raw wire value handed back across the FFI boundary to the host.
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

impl From<u64> for ReservationToken {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

impl From<ReservationToken> for u64 {
    fn from(token: ReservationToken) -> Self {
        token.0
    }
}

impl std::fmt::Display for ReservationToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Failure of a deferred broadcast/release token operation.
#[derive(Debug, thiserror::Error)]
pub enum SignedPaymentError {
    /// The token is unknown, already broadcast, or already released. The
    /// registry never re-broadcasts, so this is the guard that turns a
    /// double-broadcast into a typed error instead of a second send.
    #[error("reservation token {0} is unknown, already broadcast, or already released")]
    StaleToken(ReservationToken),

    /// The token was minted against a different (re-created) wallet instance
    /// than the one it is being broadcast through. Its reservation lives in
    /// that other instance's `ReservationSet`, so submitting it here would spend
    /// against state this wallet never reserved.
    #[error("reservation token {0} was minted against a different wallet instance")]
    WalletMismatch(ReservationToken),

    /// The wallet the token was minted against is no longer registered in the
    /// manager — it was removed (`platform_wallet_manager_remove_wallet`), so
    /// its accounts and their `ReservationSet`s ceased to exist along with it.
    ///
    /// Distinct from [`WalletMismatch`](Self::WalletMismatch), which means a
    /// *different* live generation answers to the same id. Here there is no live
    /// generation at all, so there is nothing to broadcast against and nothing
    /// to reconcile: the token is dropped WITHOUT releasing (a release by
    /// outpoint would have no `ReservationSet` to act on, and the reservation
    /// died with the generation).
    ///
    /// Refusing here is what stops a retained handle from pushing a removed
    /// wallet's payment onto the network after the host believed the wallet was
    /// gone. The network was NOT touched.
    #[error("reservation token {0} belongs to a wallet that is no longer in the manager")]
    WalletRemoved(ReservationToken),

    /// The token has outlived
    /// [`RESERVATION_MAX_AGE_BLOCKS`](crate::wallet::reservations::RESERVATION_MAX_AGE_BLOCKS), so its underlying
    /// UTXO reservation may already have been swept by key-wallet's TTL and
    /// re-selected by an unrelated build. The *broadcast* is refused and the
    /// caller must rebuild the payment — but the reservation itself is
    /// reconciled on the way out: with the build's owner token present the
    /// release is owner-guarded and safe at any age (it no-ops once ownership
    /// transferred), freeing still-owned inputs for the rebuild. Only a
    /// token-less entry is dropped without releasing.
    #[error("reservation token {0} has outlived its reservation lifetime; rebuild the payment")]
    StaleReservationToken(ReservationToken),

    /// The underlying broadcast failed. Carries the still-typed wallet error so
    /// the FFI boundary can preserve the retry semantics (e.g. the ambiguous
    /// [`PlatformWalletError::TransactionBroadcastUnconfirmed`] "may already be
    /// on the network" signal).
    #[error(transparent)]
    Broadcast(#[from] PlatformWalletError),
}

impl SignedPaymentError {
    /// Whether the payment behind the token may have left the wallet, decided
    /// here as [`PlatformWalletError::payment_delivery`] decides it for a
    /// wallet error, so the FFI copies it instead of choosing one.
    pub fn payment_delivery(&self) -> PaymentDelivery {
        match self {
            // Unknown, already broadcast or already released: the registry
            // cannot tell which, and an earlier broadcast of this token may
            // have sent the payment.
            Self::StaleToken(_) => PaymentDelivery::MaybeSent,
            // The entry stays in the registry for the generation it was minted
            // against; this call sent nothing.
            Self::WalletMismatch(_) => PaymentDelivery::NotSent,
            Self::WalletRemoved(token) => {
                PlatformWalletError::WalletRemovedBeforeSend(token.to_string()).payment_delivery()
            }
            Self::StaleReservationToken(_) => {
                PlatformWalletError::StaleReservation.payment_delivery()
            }
            Self::Broadcast(error) => error.payment_delivery(),
        }
    }

    /// Whether a host may run the failed broadcast again, decided here as
    /// [`PlatformWalletError::is_retryable`] decides it. Never for a token
    /// refusal: running the same token again meets the same refusal (the
    /// token is gone, bound to another generation, or past its lifetime).
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::StaleToken(_) | Self::WalletMismatch(_) => false,
            Self::WalletRemoved(token) => {
                PlatformWalletError::WalletRemovedBeforeSend(token.to_string()).is_retryable()
            }
            Self::StaleReservationToken(_) => PlatformWalletError::StaleReservation.is_retryable(),
            Self::Broadcast(error) => error.is_retryable(),
        }
    }
}

/// The wallet handed to [`SignedPaymentRegistry::register`] is **not** the
/// generation the payment was finalized against, so registering it would bind
/// the reservation to the wrong wallet. Registration is refused up front rather
/// than minting a token that later broadcasts through — and runs cleanup
/// against — a wallet whose `ReservationSet` never held the inputs.
///
/// The rejected [`SignedCoreTransaction`] is returned so its held funding
/// reservation is **never stranded**: the caller still owns it and can release
/// it through the correct wallet ([`CoreWallet::abandon_transaction`]) or drop
/// it. This mirrors the owner-guarded discipline of the rest of the deferred
/// path — an ownership object is never dropped on a failure path without the
/// caller getting a chance to reconcile its reservation.
#[derive(Debug)]
pub struct RegisterWrongGeneration {
    /// The finalized payment `register` refused to bind, handed back intact.
    pub signed: SignedCoreTransaction,
}

impl std::fmt::Display for RegisterWrongGeneration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("registration wallet is not the generation the payment was finalized against")
    }
}

impl std::error::Error for RegisterWrongGeneration {}

/// A built, signed transaction whose funding UTXOs are reserved, awaiting a
/// deferred broadcast or an explicit release.
struct RegisteredPayment<B: TransactionBroadcaster + ?Sized> {
    /// The wallet instance the payment was built against — captured so the
    /// broadcast/release act on the exact `ReservationSet` that holds the
    /// inputs, and so a re-created wallet can be detected via `Arc::ptr_eq`.
    core: CoreWallet<B>,
    /// The signed transaction to broadcast.
    tx: Transaction,
    /// Every account whose reservation `finalize` took — a pooled build spans
    /// the standard families and DashPay receiving accounts, and a rejected
    /// broadcast or an explicit release must reconcile EACH of them (the one
    /// build token stamps every account's reserved inputs). Concrete
    /// [`AccountType`]s so CoinJoin- and DashPay-funded deferred payments
    /// retain releasable handles too.
    funding_accounts: Vec<key_wallet::account::AccountType>,
    /// Wallet `last_processed_height` captured inside the funding critical
    /// section — the exact clock `finalize_transaction` stamps the funding
    /// reservation with (`SignedCoreTransaction::reservation_height`). Compared
    /// against the wallet's current `last_processed_height` to refuse a
    /// broadcast/release once the reservation could plausibly have been swept by
    /// key-wallet's TTL (see
    /// [`RESERVATION_MAX_AGE_BLOCKS`](crate::wallet::reservations::RESERVATION_MAX_AGE_BLOCKS)).
    /// Mandatory: it is derived from the consumed ownership object, never
    /// sampled independently.
    registered_height: u32,
    /// The key-wallet [`FundingReservationToken`] stamped onto the funding
    /// inputs when `finalize_transaction` reserved them
    /// (`SignedCoreTransaction::reservation_token`), or `None` if the build
    /// reserved nothing. A deferred payment can sit here across many blocks, so
    /// key-wallet's TTL may sweep its reservation and a concurrent build
    /// re-reserve the same inputs under a new token before this entry is
    /// broadcast or released. Presenting this token to the owner-guarded release
    /// frees only inputs still owned by this build, never the other build's.
    funding_reservation_token: Option<FundingReservationToken>,
}

/// Registry of signed-but-unsent payments keyed by [`ReservationToken`].
///
/// Generic over the broadcaster `B` so it can be unit-tested with mock
/// broadcasters; the FFI layer instantiates a single process-global registry
/// pinned to the production `SpvBroadcaster`.
pub struct SignedPaymentRegistry<B: TransactionBroadcaster + ?Sized> {
    next_token: AtomicU64,
    entries: Mutex<HashMap<ReservationToken, RegisteredPayment<B>>>,
}

impl<B: TransactionBroadcaster + ?Sized> Default for SignedPaymentRegistry<B> {
    fn default() -> Self {
        Self::new()
    }
}

impl<B: TransactionBroadcaster + ?Sized> SignedPaymentRegistry<B> {
    /// A fresh, empty registry.
    pub fn new() -> Self {
        Self {
            // Start at 1 so 0 is never a valid token (matches the FFI's
            // null-handle convention).
            next_token: AtomicU64::new(1),
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// Lock the entries map, recovering from a poisoned mutex rather than
    /// panicking. The registry is a single process-global, so a panic elsewhere
    /// while the lock was held would otherwise permanently disable deferred
    /// payments for every wallet; the guarded `HashMap` has no invariant a
    /// partial write could break, so recovery is safe (mirrors key-wallet's
    /// sibling `ReservationSet::lock`).
    fn lock(&self) -> MutexGuard<'_, HashMap<ReservationToken, RegisteredPayment<B>>> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Take ownership of a finalized [`SignedCoreTransaction`] (whose funding
    /// UTXOs `finalize` already reserved) and return an opaque token for a later
    /// [`broadcast`](Self::broadcast) or [`release`](Self::release).
    ///
    /// `signed` is **consumed**, which is what enforces unique reservation
    /// ownership: `SignedCoreTransaction` is not `Clone`, so a single finalize
    /// can be registered at most once — there is no way to mint two live tokens
    /// that name the same held reservation. The built
    /// transaction, the funding account, the mandatory reservation height
    /// (`SignedCoreTransaction::reservation_height` — captured inside the
    /// funding critical section before the potentially-slow external signer ran,
    /// so the age guard measures the reservation's true age rather than a
    /// post-signing sample), and the owner-guard token
    /// (`SignedCoreTransaction::reservation_token`) are all derived from that
    /// object here rather than supplied independently by the caller.
    ///
    /// `core` is the wallet the token is bound to for its later broadcast /
    /// release. It **must** be the same wallet *generation* the payment was
    /// finalized against — validated here against the unforgeable
    /// `origin_generation` marker `SignedCoreTransaction` captured at finalize.
    /// Binding to any other wallet is refused with [`RegisterWrongGeneration`]
    /// (the rejected `signed` handed back so its reservation is not stranded):
    /// otherwise safe public code could finalize through wallet A and
    /// `register(core_b, signed_from_a)`, after which broadcasting through B
    /// would pass the generation check and submit A's transaction through B's
    /// broadcaster while cleanup ran against B and A's real reservation leaked
    /// until its TTL. Deriving/validating the core from the consumed object
    /// (rather than trusting a separate argument) upholds the documented
    /// guarantee that a token is bound to the generation whose `ReservationSet`
    /// owns the inputs.
    ///
    /// Synchronous **by design**: the body performs the reservation-owning
    /// insertion with no `.await`, so there is no future that could be dropped
    /// before its first poll and silently drop the consumed `signed` — and its
    /// held reservation — without inserting it. An `async fn` here would only
    /// move `signed` into a future whose body runs on the first poll; dropping
    /// that future before polling would leak the reservation to key-wallet's TTL.
    /// Callers invoke it directly.
    ///
    /// # Liveness is the caller's obligation
    ///
    /// The generation check here is `signed`-relative: it proves `core` is the
    /// wallet that *finalized* the payment. It says nothing about whether that
    /// wallet is still registered in the manager, and being synchronous it
    /// cannot ask (the manager lock is `async`). `finalize_transaction` drops
    /// the manager write lock before awaiting the signer, so a teardown can run
    /// to completion — sweep included — while a finalize is mid-signature; the
    /// `register` that follows would then insert a live token for a removed
    /// generation, defeating the documented teardown invariant that dropping
    /// tokens makes stale handles inert.
    ///
    /// Callers must therefore hold
    /// [`CoreWallet::generation_payment_guard`] — the finalizing generation's own
    /// lifecycle gate — across `CoreWallet::is_current_generation` and this call,
    /// and abandon the payment (releasing its reservation) when the wallet is
    /// gone. The FFI's `core_wallet_signed_payment_finalize` is the production
    /// caller and does exactly that.
    ///
    /// The gate is acquired **after** the external signer returns, not around it:
    /// holding a generation's gate across an open signing prompt would stall that
    /// wallet's teardown for as long as the user takes, and the liveness check
    /// makes it unnecessary. A finalizer whose wallet was torn down mid-signature
    /// therefore observes the missing generation at its check and abandons
    /// instead of registering.
    pub fn register(
        &self,
        core: CoreWallet<B>,
        signed: SignedCoreTransaction,
    ) -> Result<ReservationToken, RegisterWrongGeneration> {
        // Bind the payment to the EXACT generation it was finalized against.
        // `core.generation()` and `signed.origin_generation()` are the same kind
        // of per-generation balance `Arc` `is_same_generation` pointer-compares;
        // a mismatch means `core` is a different (switched / stale / unrelated)
        // wallet than the one whose `ReservationSet` holds the inputs. Refuse
        // BEFORE consuming `signed`, and hand it back so the caller can reconcile
        // its reservation.
        if !Arc::ptr_eq(core.generation(), signed.origin_generation()) {
            return Err(RegisterWrongGeneration { signed });
        }
        let parts = signed.into_registered_parts();
        let token = ReservationToken(self.next_token.fetch_add(1, Ordering::SeqCst));
        self.lock().insert(
            token,
            RegisteredPayment {
                core,
                tx: parts.transaction,
                funding_accounts: parts.funding_accounts,
                registered_height: parts.reservation_height,
                funding_reservation_token: parts.reservation_token,
            },
        );
        Ok(token)
    }

    /// Broadcast the payment behind `token`, reconciling its UTXO reservation on
    /// failure, then consume the token.
    ///
    /// The wallet binding is validated **under the registry lock**, and only a
    /// *matching* entry is removed. So a wrong-wallet caller can never consume
    /// (and thereby destroy) the rightful owner's token: a mismatched token is
    /// left in the registry for its owner and this call returns
    /// [`SignedPaymentError::WalletMismatch`]. `current` must be the same wallet
    /// *generation* the token was minted against
    /// (`CoreWallet::is_same_generation`); a re-created wallet under the same id
    /// is a mismatch, not a spend against stale state.
    ///
    /// Because the check-and-consume happen atomically under one lock hold, a
    /// repeated or concurrent broadcast of the same token by the rightful owner
    /// gets [`SignedPaymentError::StaleToken`] instead of a second send — the
    /// first consumer removed it.
    ///
    /// On a definitive rejection the reservation is released for an immediate
    /// rebuild; on an ambiguous ("may already be on the network") failure it is
    /// kept — the same policy as the non-deferred send path.
    pub async fn broadcast(
        &self,
        token: ReservationToken,
        current: &CoreWallet<B>,
    ) -> Result<Txid, SignedPaymentError> {
        // Validate the wallet binding UNDER the lock and consume ONLY a matching
        // entry. Peeking first means a mismatched caller leaves the entry in
        // place for its rightful owner rather than removing it (which would
        // strand the owner's reservation until the TTL backstop). The
        // check-then-remove is one lock hold, so it is atomic against a
        // concurrent broadcast; the std::Mutex guard is dropped before any await.
        //
        // Hold `current`'s OWN generation lifecycle gate for the whole operation.
        // That generation's teardown needs the exclusive side, so it cannot
        // interleave between the liveness check below and the send: either the
        // wallet is gone before we enter (our entry was already swept →
        // `StaleToken`), or it stays live until we leave. Shared, so concurrent
        // payments — on this generation and on every other — are unaffected, and
        // scoped per generation, so holding it across the network send below
        // blocks only THIS wallet's teardown rather than every wallet's.
        //
        // Taking `current`'s gate rather than the entry's is sound because the
        // only path that proceeds past the check below is one where
        // `entry.core.is_same_generation(current)` held — i.e. they are the same
        // generation and therefore the same gate. A mismatched caller returns
        // without touching the entry or the network.
        let _lifecycle = current.generation_payment_guard().await;

        let entry = {
            let mut entries = self.lock();
            match entries.get(&token) {
                None => return Err(SignedPaymentError::StaleToken(token)),
                Some(entry) => {
                    // Same wallet generation the token was minted against — the
                    // single identity the V2 handle path also uses. A re-created
                    // wallet (same id + manager, new generation) is a mismatch.
                    if !entry.core.is_same_generation(current) {
                        // Leave the entry for its rightful owner.
                        return Err(SignedPaymentError::WalletMismatch(token));
                    }
                }
            }
            entries
                .remove(&token)
                .expect("entry present under the same lock hold")
        };

        // Refuse a token whose wallet is no longer registered in the manager.
        //
        // `is_same_generation` above compares two HANDLES, so it passes for a
        // removed generation: both sides are the same removed wallet. Nothing
        // further down re-checks — `broadcast_payment_releasing_reservation`
        // goes straight to the broadcaster with no manager lookup, and the age
        // guard below is *disabled* for a removed wallet
        // (`last_processed_height` is `None`). So without this check a retained
        // handle broadcasts a removed wallet's payment onto the network, and the
        // teardown sweep cannot stop it: the sweep and the removal are one
        // linearization point, but a broadcast that entered the gate first is
        // outside it.
        //
        // The entry is already removed, so we drop it WITHOUT releasing — the
        // reservation ceased to exist with the generation, and a release by
        // outpoint has no live `ReservationSet` to act on. Held under the
        // lifecycle gate, so this is not a check-then-act: the wallet cannot be
        // removed between here and the send below.
        if !current.is_current_generation().await {
            return Err(SignedPaymentError::WalletRemoved(token));
        }

        // One releasing-broadcast path for every funding variant, CoinJoin
        // included: a definitive rejection releases the reservation for an
        // immediate rebuild, an ambiguous outcome keeps it, and the release is
        // bound to the token's own wallet generation.
        //
        // The age bound is NOT pre-checked here: it is re-validated at
        // dispatch time inside `broadcast_payment_releasing_reservation`
        // (height sampled under the manager read guard, which drops before
        // the broadcaster await) — a check made out here is stale by the
        // time the send begins (catch-up can advance the clock, and a
        // concurrent finalization can sweep + re-reserve the inputs in
        // the gap). On the stale outcome the
        // broadcaster was never touched and the entry is reconciled below
        // exactly as the old pre-check did: with the build's owner token
        // present the release is safe at ANY age
        // (`release_reservation_if_owner` no-ops once ownership was
        // transferred); between the guard bound and key-wallet's TTL the
        // reservation is typically STILL HELD, so releasing is what lets
        // the instructed immediate rebuild reselect the inputs. Only a
        // token-less entry falls back to drop-without-release (an
        // unguarded by-outpoint release could free a newer build's
        // reservation).
        match entry
            .core
            .broadcast_payment_releasing_reservation(
                &entry.funding_accounts,
                &entry.tx,
                entry.funding_reservation_token,
                entry.registered_height,
            )
            .await
        {
            Ok(txid) => Ok(txid),
            Err(PlatformWalletError::StaleReservation) => {
                Self::reconcile_removed_entry(entry).await;
                Err(SignedPaymentError::StaleReservationToken(token))
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Reconcile one already-removed entry's reservation, bound to the token's
    /// own wallet generation and — when the build stamped an owner token —
    /// owner-guarded, which makes it safe at ANY age:
    /// `release_reservation_if_owner` frees the inputs only while this build
    /// still owns them, and no-ops once a TTL sweep or a re-reservation has
    /// transferred ownership. Between [`RESERVATION_MAX_AGE_BLOCKS`] and
    /// key-wallet's own TTL the reservation is typically still held, so
    /// releasing here is what lets an immediate rebuild reselect the inputs
    /// instead of stranding them until the TTL backstop.
    ///
    /// Only a token-less entry (`funding_reservation_token == None` — a build
    /// that reserved nothing, unreachable on the funded finalize path) honours
    /// the age guard and is dropped without touching the `ReservationSet`: its
    /// only release primitive is the unguarded by-outpoint form, which after a
    /// sweep could free a newer build's reservation.
    async fn reconcile_removed_entry(entry: RegisteredPayment<B>) {
        if entry.funding_reservation_token.is_none()
            && reservation_expired(
                entry.registered_height,
                entry.core.last_processed_height().await,
            )
        {
            return;
        }
        entry
            .core
            .release_transaction_reservation(
                &entry.funding_accounts,
                &entry.tx,
                entry.funding_reservation_token,
            )
            .await;
    }

    /// Release the funding reservation behind `token` and drop it. Idempotent:
    /// releasing an unknown / already-consumed token is a silent no-op, so a
    /// double release (or a release after a broadcast) is harmless.
    ///
    /// The release acts on the wallet instance the token was minted against —
    /// the one whose `ReservationSet` actually holds the inputs — so no wallet
    /// handle need be threaded in.
    pub async fn release(&self, token: ReservationToken) {
        // Same per-generation lifecycle gate as `broadcast`: the reconciliation
        // below reads the manager to bind its release to a live generation, so
        // that generation's teardown must not interleave between taking the entry
        // and acting on it.
        //
        // No wallet handle is threaded in, so the gate has to come from the entry
        // itself. PEEK the entry's generation without consuming it, drop the map
        // lock (a `std::sync::Mutex` — it must never be held across an `.await`),
        // take that generation's gate, and only then consume. Both ways the peek
        // can go stale are already the correct outcome: if a teardown swept the
        // entry, or a concurrent release/broadcast consumed it, the `remove`
        // below returns `None` and this is the documented idempotent no-op.
        let generation = {
            let entries = self.lock();
            match entries.get(&token) {
                // Unknown / already consumed — idempotent no-op.
                None => return,
                Some(entry) => Arc::clone(entry.core.generation()),
            }
        };
        let _lifecycle = generation.payment_guard().await;

        let entry = { self.lock().remove(&token) };
        let Some(entry) = entry else {
            // Swept or consumed while we were acquiring the gate — no-op.
            return;
        };
        Self::reconcile_removed_entry(entry).await;
    }

    /// Drop every outstanding token bound to `wallet` (same shared
    /// `WalletManager` and `wallet_id`), WITHOUT releasing, returning how many
    /// were removed.
    ///
    /// Called from the FFI at actual wallet-generation *teardown*
    /// (`platform_wallet_manager_remove_wallet`): the wallet — and its accounts'
    /// `ReservationSet`s — are removed from the manager, so the reservations
    /// cease to exist and there is nothing to reconcile. Dropping the tokens here
    /// also makes any stale handle to that generation inert, so a later
    /// destroy/release of a lingering handle can never release-by-outpoint
    /// against a re-created generation's inputs — this is the teardown half of
    /// the single generation policy the deferred paths share.
    ///
    /// # Must be called under the removed generation's [`WalletGeneration::teardown_guard`]
    ///
    /// Dropping the tokens is only half of teardown; the other half is the
    /// manager removal itself, and the two are one atomic step only if the
    /// caller holds that generation's exclusive lifecycle gate across BOTH.
    /// Sweeping without it leaves two windows a payment operation slips through —
    /// a broadcast between the removal and this sweep still finds its entry, and
    /// an in-flight finalizer registers a fresh token *after* this sweep has run.
    /// This function cannot take the gate itself: it
    /// is synchronous, and the removal it must be atomic with is `async`.
    ///
    /// [`PlatformWalletManager::remove_wallet_with_teardown`](crate::PlatformWalletManager::remove_wallet_with_teardown)
    /// is the supported way to satisfy this: it holds the gate across the removal
    /// and runs the sweep as its teardown hook, so the ordering cannot be got
    /// wrong by a caller — including a direct Rust embedder that never goes
    /// through the FFI.
    pub fn remove_entries_for_wallet(&self, wallet: &CoreWallet<B>) -> usize {
        let mut entries = self.lock();
        let before = entries.len();
        entries.retain(|_, entry| !entry.core.is_same_generation(wallet));
        before - entries.len()
    }

    /// Number of outstanding (registered but not yet broadcast/released) tokens.
    /// Exposed under `test-utils` so downstream FFI-layer tests (e.g. the
    /// `platform_wallet_destroy` lifecycle tests) can observe registry state.
    #[cfg(any(test, feature = "test-utils"))]
    pub fn outstanding(&self) -> usize {
        self.lock().len()
    }
}

#[cfg(test)]
mod tests;
