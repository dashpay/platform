//! In-memory registry backing the deferred build → broadcast/release core-send
//! lifecycle (BIP70 / BIP270 "sign now, submit on merchant ack").

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use dashcore::{Transaction, Txid};
use key_wallet::ReservationToken as FundingReservationToken;

use crate::broadcaster::TransactionBroadcaster;
use crate::wallet::core::{CoreWallet, SignedCoreTransaction};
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
            Self::StaleToken(_) => PaymentDelivery::MaybeSent,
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
    core: CoreWallet<B>,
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
    pub async fn broadcast(
        &self,
        token: ReservationToken,
        current: &CoreWallet<B>,
    ) -> Result<Txid, SignedPaymentError> {
        let _lifecycle = current.generation_payment_guard().await;

        let entry = {
            let mut entries = self.lock();
            match entries.get(&token) {
                None => return Err(SignedPaymentError::StaleToken(token)),
                Some(entry) => {
                    if !entry.core.is_same_generation(current) {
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

    /// Release the funding reservation behind `token` and drop it.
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
                None => return,
                Some(entry) => Arc::clone(entry.core.generation()),
            }
        };
        let _lifecycle = generation.payment_guard().await;

        let entry = { self.lock().remove(&token) };
        let Some(entry) = entry else {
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
    #[cfg(any(test, feature = "test-utils"))]
    pub fn outstanding(&self) -> usize {
        self.lock().len()
    }
}

#[cfg(test)]
mod tests;
