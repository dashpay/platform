use crate::core_wallet_types::OutPointFFI;
use crate::wait_result::WritePanic;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::ConsensusError;
use dpp::platform_value::string_encoding::Encoding;
use platform_wallet::changeset::PersistenceErrorKind;
use platform_wallet::{
    handback_failure_payment_class, pending_batch_recovery_failure_payment_class,
    refused_before_submission_payment_class, PaymentDelivery, PlatformWalletError,
};
#[cfg(feature = "shielded")]
use platform_wallet::{signing_material_failure_payment_class, SigningMaterialFailure};
use rs_sdk_ffi::{
    check_resolver_passphrase, consensus_error_detail_c_string, MnemonicResolveError,
    PASSPHRASE_RESOLVER_BUFFER_CAPACITY,
};
use std::ffi::{CStr, CString};
use std::fmt::Display;
use std::os::raw::c_char;

/// Compile-time drift guard for the signer key-unavailable machine prefix.
///
/// `platform-wallet` cannot depend on this FFI crate, so it mirrors the
/// reserved prefix locally (`platform_wallet::error::SIGNER_KEY_UNAVAILABLE_PREFIX`)
/// to promote a structured signer failure to [`PlatformWalletError::Sdk`]
/// *before* an operation wrapper stringifies it. This crate — which sees both
/// definitions — pins the mirror byte-identical to the canonical
/// [`rs_sdk_ffi::DASH_SDK_SIGNER_ERR_KEY_UNAVAILABLE_PREFIX`], so any drift is a
/// build failure rather than a silent code-31 regression
/// (dashpay/platform#4183 review).
const fn const_str_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}
const _: () = assert!(
    const_str_eq(
        platform_wallet::error::SIGNER_KEY_UNAVAILABLE_PREFIX,
        rs_sdk_ffi::DASH_SDK_SIGNER_ERR_KEY_UNAVAILABLE_PREFIX,
    ),
    "platform-wallet's mirrored SIGNER_KEY_UNAVAILABLE_PREFIX drifted from \
     rs-sdk-ffi's canonical DASH_SDK_SIGNER_ERR_KEY_UNAVAILABLE_PREFIX"
);

#[macro_export]
macro_rules! deref_ptr {
    ($ptr:expr) => {{
        if $ptr.is_null() {
            return $crate::error::PlatformWalletFFIResult::err(
                $crate::error::PlatformWalletFFIResultCode::ErrorNullPointer,
                format!("{} ptr is null", stringify!($ptr)),
            );
        }
        unsafe { &*$ptr }
    }};
}

#[macro_export]
macro_rules! deref_ptr_mut {
    ($ptr:expr) => {{
        if $ptr.is_null() {
            return $crate::error::PlatformWalletFFIResult::err(
                $crate::error::PlatformWalletFFIResultCode::ErrorNullPointer,
                format!("{} ptr is null", stringify!($ptr)),
            );
        }
        unsafe { &mut *$ptr }
    }};
}

#[macro_export]
macro_rules! check_ptr {
    ($ptr:expr) => {{
        if $ptr.is_null() {
            return $crate::error::PlatformWalletFFIResult::err(
                $crate::error::PlatformWalletFFIResultCode::ErrorNullPointer,
                format!("{} ptr is null", stringify!($ptr)),
            );
        }
    }};
}

#[macro_export]
macro_rules! unwrap_result_or_return {
    ($expr:expr) => {{
        match $expr {
            Ok(v) => v,
            Err(e) => return e.into(),
        }
    }};
}

#[macro_export]
macro_rules! unwrap_option_or_return {
    ($expr:expr) => {{
        let Some(v) = $expr else {
            return $expr.into();
        };
        v
    }};
}

/// The result codes of this crate's exports.
///
/// The integers are public ABI: hosts compare against them, and a host built
/// against one numbering keeps it. Never renumber or reuse a released code.
///
/// A new code takes the highest value here plus one. Never fill a gap: its
/// number is retired or held by an open branch. A new code is mirrored in the
/// same change, and nothing checks the mirrors across the ABI:
///
/// - Swift, `PlatformWalletResult.swift`: the `PlatformWalletResultCode` case,
///   its `init(ffi:)` arm (that switch has a `default`, so a missing arm
///   compiles and reports `errorUnknown`) and the `PlatformWalletError` case.
/// - Kotlin, `DashSdkError.kt`: the `fromPlatformWalletNative` arm (a missing
///   one falls back to `PlatformWallet.Generic`, which keeps the integer).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformWalletFFIResultCode {
    Success = 0,
    ErrorInvalidHandle = 1,
    ErrorInvalidParameter = 2,
    ErrorNullPointer = 3,
    ErrorSerialization = 4,
    ErrorDeserialization = 5,
    ErrorWalletOperation = 6,
    ErrorIdentityNotFound = 7,
    ErrorContactNotFound = 8,
    ErrorInvalidNetwork = 9,
    ErrorInvalidIdentifier = 10,
    ErrorMemoryAllocation = 11,
    ErrorUtf8Conversion = 12,
    /// Maps `PlatformWalletError::InputSumOverflow`: summing candidate input
    /// balances overflowed `u64`. Nothing was built or broadcast; retrying the
    /// same inconsistent wallet state cannot succeed.
    ErrorArithmeticOverflow = 13,
    /// Auto-select had no candidate inputs. Covers all three "can't-select-inputs"
    /// wallet variants: `NoSpendableInputs` (account has nothing spendable),
    /// `OnlyOutputAddressesFunded` (every funded address is also a destination),
    /// and `OnlyDustInputs` (every funded address is below `min_input_amount`).
    /// The typed Display rendering survives via the result message so callers
    /// can distinguish the underlying cause. Caller must rotate to a fresh
    /// receive address, consolidate sub-min balances, or fall back to
    /// `InputSelection::Explicit`.
    ErrorNoSelectableInputs = 14,
    /// Maps `PlatformWalletError::WalletAlreadyExists`. Callers that create
    /// a wallet across multiple networks (or enable an additional network on
    /// an existing wallet) treat this as a benign "already present" no-op
    /// rather than a hard failure — the wallet's mnemonic/metadata were
    /// stored under its scoped id at original creation, so there is nothing
    /// to re-persist. The typed Display rendering still survives as the
    /// result message for logging/detail.
    ErrorWalletAlreadyExists = 15,
    /// Maps `PlatformWalletError::ShieldedBroadcastFailed`. The shielded
    /// transition (a shield from Platform addresses, identity-create,
    /// identity top-up, unshield, transfer, or withdrawal) was DEFINITIVELY
    /// not executed: it never left the wallet, refused before anything was
    /// sent (no address to send it to, or the SDK's own refusal). An
    /// endpoint's refusal or verdict (CheckTx or execution) proves nothing,
    /// as no proof backs it: that is [`Self::ErrorShieldedSpendUnconfirmed`]
    /// ([`Self::ErrorShieldedBroadcastUnconfirmed`] for an identity create),
    /// as is any broadcast that may have been delivered. Any note
    /// reservations were released, with the spend's recovery record, and the
    /// caller is free to retry.
    /// A shield from an identity or from Platform addresses also reports it once
    /// it is proved not to have executed: classed `MaybeSent` when a block holds
    /// it with an error, as it was sent and paid its fee.
    /// For identity-create, the new identity does NOT exist and
    /// `out_identity_id` is left untouched (still zeroed).
    ErrorShieldedBroadcastFailed = 16,
    /// Maps `PlatformWalletError::ShieldedBroadcastUnconfirmed`. The broadcast
    /// was accepted by the relay, or may have been delivered, but the SDK
    /// could not confirm its execution result (a broadcast attempt that failed
    /// in transport, an endpoint's refusal or verdict, a result-proof
    /// fetch/verify failure, …), and a direct fetch of the derived id also
    /// came back empty, without proven reads showing its inputs consumed
    /// ([`Self::ErrorShieldedIdentityCreateInputsConsumed`]). The wallet keeps the notes reserved and the create's
    /// recovery record, which it saved before the broadcast. The identity may
    /// already exist on chain, so the caller must NOT treat
    /// it as unregistered or re-submit. UNLIKE every other error code,
    /// `out_identity_id` IS written (the 32-byte derived id) on this code so
    /// the caller can hold the slot and surface the pending identity.
    ErrorShieldedBroadcastUnconfirmed = 17,
    /// Maps `PlatformWalletError::ShieldedSpendUnconfirmed` (shield from
    /// Platform addresses or from an identity / unshield / shielded transfer /
    /// shielded withdrawal / identity top-up / private document create from
    /// the pool; an identity created from the pool reports
    /// [`Self::ErrorShieldedBroadcastUnconfirmed`] (17) instead), and
    /// `PlatformWalletError::ShieldedBroadcastMaybeDelivered`.
    /// The transition was accepted by the relay, or may have been delivered,
    /// but its execution result could not be confirmed (a broadcast attempt
    /// that failed in transport, an endpoint's refusal or consensus verdict,
    /// a DAPI wait timeout, a result-proof fetch/verify failure, …). It may
    /// have executed on chain, or may still execute. For a spend that consumes
    /// notes the wallet intentionally KEEPS the notes reserved and its
    /// recovery record, saved before the broadcast and restored after a
    /// restart: a nullifier sync that sees the spend promotes them to spent, and the redrive and anchor-prune passes release them once it
    /// provably never can. A shield from an identity or from Platform addresses
    /// reserves no notes and is a pending operation of the wallet, which settles
    /// by itself: the host waits for it, and hears of its outcome through
    /// `on_pending_operation_resolved_fn`; until then the wallet refuses a
    /// second one ([`Self::ErrorPendingOperationInProgress`]). The host must NOT
    /// auto-retry: a retry would select different unreserved notes, and could
    /// double-send if the original landed.
    /// When the only node the transition was sent to refused it, the result
    /// carries that refusal in `consensus_code` and comes back without the
    /// result wait.
    ErrorShieldedSpendUnconfirmed = 18,
    /// Maps `PlatformWalletError::ShieldedNoRecordedAnchor`. The wallet could
    /// not build the spend against any Platform-recorded anchor yet: its local
    /// commitment tree is mid-block (an index-chunk sync routinely stops
    /// between block boundaries) while Platform records an anchor only at each
    /// block boundary. The transition was NOT broadcast and any note
    /// reservations were released, so this is RETRYABLE — the host should wait
    /// for the next shielded sync (which advances the tree onto a recorded
    /// boundary) and try again. Distinct from `ErrorShieldedSpendUnconfirmed`,
    /// where a spend WAS broadcast and must NOT be retried.
    ErrorShieldedNoRecordedAnchor = 19,
    /// Maps `PlatformWalletError::TransactionBroadcastUnconfirmed`. A Core
    /// transaction broadcast (send-to-addresses, DashPay payment, or
    /// asset-lock funding) failed with an AMBIGUOUS outcome — the transaction
    /// may already be on the network (transport timeout after delivery,
    /// partial peer send, or an internal multi-node retry whose earlier
    /// attempt may have delivered), or a rejected pooled wallet drain (one
    /// with an operation context) or unbound identity top-up lock recording
    /// its identity whose tracked row could not be removed durably, so the row may come back after a restart and be
    /// resumed. The wallet intentionally KEEPS the spent
    /// inputs' UTXO reservation, so an immediate retry fails at input
    /// selection instead of double-spending; observing the spend reconciles
    /// the outcome. Also covers Platform state transitions whose result
    /// could not be verified after possible acceptance, without Core UTXO
    /// reservations. The host must reconcile the original operation and NOT
    /// auto-retry. Shielded sibling: [`Self::ErrorShieldedSpendUnconfirmed`].
    ErrorTransactionBroadcastUnconfirmed = 20,
    /// Maps `PlatformWalletError::AddressNonceMismatch`. Platform rejected an
    /// address-funds transition (a transfer or withdrawal from Platform
    /// addresses, or an identity registration from them)
    /// because the submitted address nonce raced Platform's expected next
    /// value (a lagging DAPI replica stale read; consensus code 40603). Its
    /// OWN code so hosts can recognize this specific failure; it is not a
    /// retry signal: reconcile the original operation before submitting
    /// another transition (see its payment delivery below). A shield from Platform
    /// addresses does not report it: an endpoint's nonce verdict on a shield
    /// that was dispatched reads as [`Self::ErrorShieldedSpendUnconfirmed`],
    /// as no proof backs it, and an identity top-up from Platform addresses
    /// never reports it for the same reason: a nonce verdict that is the
    /// reason its send ended comes back as [`Self::ErrorUnknown`] (99) with
    /// the result's `consensus_code` and `platform_refusal` set, and one that
    /// follows a dispatch that may have been delivered reads as
    /// [`Self::ErrorTransactionBroadcastUnconfirmed`] (20). The submitted and Platform-
    /// expected nonce values travel in the result `message` (the typed
    /// `Display`); they are not exposed as structured out-fields (that would
    /// require an ABI-breaking change to `PlatformWalletFFIResult`).
    /// Its payment delivery is nonetheless `MaybeSent`: a verdict no proof
    /// backs can follow an earlier dispatch of the same transition that
    /// landed, so the re-fetched nonce may sign a second payment.
    ErrorAddressNonceMismatch = 21,
    /// Atomic Core selection found no or insufficient unreserved UTXOs.
    ///
    /// Also returned when only coins that are not final yet, neither
    /// confirmed nor InstantSend-locked, would fund the build
    /// (`PlatformWalletError::CoreFundsAwaitingFinality`). The message then
    /// reads "Core funds awaiting finality" and names the waiting duffs: the
    /// same payment can succeed once those coins are final, so the user waits
    /// and does not need to add funds.
    ErrorCoreInsufficientFunds = 22,
    /// Existing-lock recovery referenced an outpoint not owned/tracked by the wallet.
    ///
    /// `platform_wallet_acknowledge_unfinished_asset_lock` also returns it for a
    /// tracked lock that no refusal (132) has named since it was built or the
    /// wallet was loaded. The message says so.
    ErrorAssetLockNotTracked = 23,
    /// Asset-lock funding cannot reuse this one-shot output. A claim or
    /// top-up reclaim that finds the invitation's identity before signing
    /// returns this code with `NotSent` when the wallet does not record the
    /// identity. The message names it and suggests a rescan. An already-used
    /// lock alone leaves completion unconfirmed (`MaybeSent`).
    ///
    /// A new identity registration or top-up, or a payment from Core to someone
    /// else's Platform address, returns it with `NotSent`, once, when the check
    /// for unfinished locks (132) finds that Platform has used an earlier lock
    /// for the same purpose: that payment has most likely gone through, and the
    /// user may be repeating it. The message names the locks. Show it.
    /// For a registration or top-up the identity or its balance is in the
    /// wallet by then, unless it could not be read. For a payment to an address
    /// the wallet has nothing else to show.
    /// The same call made again is a new payment: these locks no longer refuse
    /// it, another unfinished one still can (132).
    ErrorAssetLockAlreadyConsumed = 24,
    /// Existing-lock recovery attempted to use a lock for the wrong funding
    /// family or bound identity index. A registration lock resumed for
    /// another identity slot reports
    /// [`Self::ErrorAssetLockRegistrationSlotMismatch`] (114) instead.
    ErrorAssetLockFundingMismatch = 25,
    /// The Core transaction did not go through and never will on its own, so its
    /// UTXO reservation was released and the host may build another. The network
    /// itself never says no; the wallet returns this code for what it knows:
    ///
    /// - `PlatformWalletError::TransactionBroadcast`: this send did not leave the
    ///   device (no SPV client running, or no connected peer).
    /// - `PlatformWalletError::TransactionSuperseded`: an InstantSend-locked
    ///   transaction won one of its inputs, or of one it builds on, known before
    ///   the send or learned while it waited. The
    ///   message names the winner. A resumed asset lock reports it too: that lock
    ///   can never confirm, and its row is removed.
    ///
    /// A send whose outcome the wallet does not know is
    /// [`Self::ErrorTransactionBroadcastUnconfirmed`] (20) instead. For a
    /// pooled wallet drain (one with an operation context), an identity
    /// registration or top-up lock, or an external Platform-address funding,
    /// only once its tracked row's removal is durable; otherwise the outcome is
    /// [`Self::ErrorTransactionBroadcastUnconfirmed`] (20). For every other
    /// asset lock, a single-account drain (such as the CoinJoin drain into
    /// shielded) included, the row's removal is best effort,
    /// so 26 does not certify that the row is gone: it may come back after a
    /// restart (#6773).
    ErrorTransactionBroadcastRejected = 26,
    /// A quiesce/drain barrier did not complete within its budget: an
    /// in-flight sync pass was still running when a reset or
    /// sync-stop needed it provably drained. The operation failed closed
    /// (no state was wiped) and the host should retry once sync is idle.
    /// Also returned by SPV start, stop and storage clear while an SPV
    /// teardown is still running: call SPV stop again.
    /// Also returned by the platform address sync-state reset when a
    /// wallet was being registered under the id of a wallet it was to
    /// reset and could not be reached yet. That case is not all-or-nothing:
    /// the wallets the reset could reach ARE reset in Rust's memory, that
    /// one is not. (The persistence callbacks carry no reset, so nothing in
    /// the host's store changed in either case.) The
    /// code does not tell the two reset cases apart, and the host does the
    /// same for both: it does not clear its own platform address rows, and
    /// calls the reset again once sync is idle or the registration has
    /// finished.
    /// NOT returned by `platform_wallet_manager_destroy` — with owned
    /// callback contexts (`release_fn`) a straggling worker keeps its
    /// context alive and releases it on exit, so destroy logs a non-clean
    /// join instead of erroring. Swift mirror:
    /// `PlatformWalletResultCode.errorShutdownIncomplete`.
    ErrorShutdownIncomplete = 27,
    /// Asset-lock coin selection came up short over the *permitted* funding
    /// set (dashpay/platform#4073). Carries the structured
    /// `available`/`required` duff amounts in the message string — the
    /// by-value `PlatformWalletFFIResult` has no per-error value fields, so
    /// the figures ride the typed `Display` rendering or not at all.
    ///
    /// Distinct from [`Self::ErrorCoreInsufficientFunds`] (22), which is the
    /// atomic Core-send selector rather than the asset-lock builder. What the
    /// figures cover depends on the build's funding form: an exact-amount
    /// build pools the default source list (BIP44 + BIP32 + every DashPay
    /// contact-receiving account), so its shortfall describes that whole
    /// permitted union — not any single account — while a whole-account
    /// *drain* build names exactly one account's shortfall. CoinJoin funds
    /// only through the drain form (never pooled).
    ///
    /// Reached by the CoinJoin → shielded migration when the mixed account
    /// cannot cover the lock, which is why the Android binding needs it typed.
    ErrorAssetLockInsufficientFunds = 29,
    /// A state transition could not be signed because the signer has no
    /// usable private key for the requested public key — the stored blob is
    /// missing, stranded, or written under a different Keystore/Keychain
    /// alias — rather than the operation itself failing. Restored from the
    /// typed signer completion code
    /// ([`rs_sdk_ffi::DashSDKSignerErrorCode::SigningKeyUnavailable`]) via
    /// the stable machine prefix
    /// [`rs_sdk_ffi::DASH_SDK_SIGNER_ERR_KEY_UNAVAILABLE_PREFIX`] riding the
    /// `ProtocolError::Generic` segment (dashpay/platform#4060 finding 7).
    /// Hosts route this to key repair instead of treating it as an opaque
    /// wallet-operation failure. Not retryable as-is — the key must be
    /// (re-)derived first.
    ///
    /// Also produced by
    /// [`CoreWallet::sign_message`](platform_wallet::CoreWallet::sign_message),
    /// both without a signer round-trip (a message-signing address that
    /// belongs to no signable funds account of this wallet, so no key can
    /// exist for it) and from the signer itself (the resolver reported no
    /// mnemonic stored — `MnemonicResolverCoreSigner::NotFound`, whose
    /// rendering stamps the same machine prefix at position 0 and which
    /// `sign_message` promotes to the typed
    /// `MessageSigningKeyUnavailable` before adding context). Hosts route
    /// all of these to key repair / address correction rather than to an
    /// opaque wallet-operation failure.
    ErrorSigningKeyUnavailable = 31,

    /// Maps `SignedPaymentError::StaleReservationToken` from the deferred
    /// build → broadcast/release core-send lifecycle (`core_wallet_signed_payment_*`):
    /// the token has outlived the registry's `RESERVATION_MAX_AGE_BLOCKS` bound
    /// and its funding reservation may already have been swept and re-selected by
    /// key-wallet's TTL, so acting on it could touch a newer, unrelated
    /// reservation. The operation did NOT touch the network. NOT retryable in
    /// place — the host must rebuild the payment.
    ///
    /// Sibling codes split out the other two deferred-token failures that this
    /// code used to conflate: [`Self::ErrorReservationTokenConsumed`] (35,
    /// unknown / already broadcast / already released) and
    /// [`Self::ErrorReservationWalletMismatch`] (36, minted against a different
    /// wallet generation). All three are non-retryable-in-place and none touched
    /// the network; they are distinct codes so a host can message each precisely.
    ///
    /// Also maps `PlatformWalletError::StaleReservation` from the atomic
    /// finalized-transaction handle path
    /// (`core_wallet_broadcast_signed_transaction`): a pinned handle whose
    /// funding reservation aged past the SAME `RESERVATION_MAX_AGE_BLOCKS` bound
    /// carries the identical "may already have been swept — rebuild" meaning, so
    /// the two surfaces intentionally share this one code. The handle carries
    /// no numeric reservation token, hence a distinct (token-less) wallet-error
    /// variant behind the same FFI code. The refusal reconciles the reservation
    /// on the way out: a funded finalize always stamps an owner token, so the
    /// release is owner-guarded (safe at any age — a no-op once ownership
    /// transferred) and the still-owned inputs are freed for the instructed
    /// rebuild. Abandon/free of a handle never surfaces this — abandon returns
    /// no result code and likewise releases owner-guarded at any age; only a
    /// token-less build skips its unguarded by-outpoint release past the bound
    /// (leaving the aged outpoint to key-wallet's TTL, since releasing it
    /// unguarded could free an unrelated newer build's reservation).
    ///
    /// Also maps `PlatformWalletError::PreparedPaymentAddressTaken`: a prepared
    /// DashPay contact payment whose address another payment took (or that
    /// left the contact's pool) before the send. Same contract: nothing sent,
    /// inputs released, prepare the payment again.
    ErrorStaleReservationToken = 34,

    /// Maps `SignedPaymentError::StaleToken`. The deferred reservation token is
    /// unknown, already broadcast, or already released — the guard that turns a
    /// double-broadcast (or a broadcast after release) into a typed error
    /// instead of a second send. Did NOT touch the network, but an earlier
    /// broadcast of the token may have sent the payment, so it is `MaybeSent`:
    /// let sync settle it before building the payment again. NOT retryable.
    /// Release is idempotent and never surfaces this.
    ErrorReservationTokenConsumed = 35,

    /// Maps `SignedPaymentError::WalletMismatch`. The deferred reservation token
    /// was minted against a different wallet *generation* than the one it is
    /// being broadcast through (e.g. a wallet re-created under the same id); its
    /// reservation lives in that other generation's `ReservationSet`. Did NOT
    /// touch the network and did NOT consume the rightful owner's token; NOT
    /// retryable through this handle (rebuild the payment).
    ///
    ErrorReservationWalletMismatch = 36,

    // DPNS username-marketplace trade rejections (37-40). 38, 39 and 40 carry
    // a stable JSON detail object in the result `message` instead of the typed
    // `Display`, because `PlatformWalletFFIResult` has no per-error value
    // fields.
    /// Maps `PlatformWalletError::DocumentNotForSale`. The document
    /// carries no `$price`, so it cannot be purchased (and a DPNS delist
    /// has nothing to clear). Raised by the wallet's pre-flight read and
    /// by the downcast of the consensus `DocumentNotForSaleError` (DPP
    /// code 40108). The transition did NOT execute.
    ///
    /// Message: the typed `Display` rendering (no structured detail —
    /// the only value is the document id, which the caller already has).
    ErrorDocumentNotForSale = 37,

    /// Maps `PlatformWalletError::DocumentPriceChanged`. The listing no
    /// longer matches the price the user confirmed — either the wallet's
    /// pre-flight read disagreed, or consensus rejected the broadcast
    /// with `DocumentIncorrectPurchasePriceError` (DPP code 40109)
    /// because the listing changed between read and broadcast. The
    /// purchase did NOT execute in either case; re-confirm at the new
    /// price and retry.
    ///
    /// Message: a STABLE JSON detail object so hosts recover the typed
    /// values without parsing prose —
    /// `{"documentId":"<base58>","expected":<u64>,"actual":<u64>}`
    /// (credits). Swift mirror: `PlatformWalletError.priceChanged`.
    ErrorDocumentPriceChanged = 38,

    /// Maps `PlatformWalletError::InsufficientIdentityCredits`. The
    /// identity's credit balance cannot cover the operation — the
    /// wallet's purchase pre-flight (price + fee reserve against the
    /// local balance snapshot) or the downcast of the consensus
    /// `IdentityInsufficientBalanceError` (DPNS purchase, identity credit
    /// withdrawal, identity credit transfer to addresses). Nothing
    /// executed; top the identity up or send less and retry.
    ///
    /// Message: a STABLE JSON detail object —
    /// `{"identityId":"<base58>","required":<u64>,"available":<u64>}`
    /// (credits). Swift mirror:
    /// `PlatformWalletError.insufficientIdentityCredits`.
    ErrorInsufficientIdentityCredits = 39,

    /// Maps `PlatformWalletError::ContestedNameNotTradable`. The DPNS
    /// name is inside an active contested-name vote, so its domain
    /// document is not in the documents tree and no trade transition can
    /// reference it. Without this typed code the network's bare
    /// `DocumentNotFoundError` (40101) would read as "no such name".
    /// Retry after the contest resolves.
    ///
    /// Message: a STABLE JSON detail object —
    /// `{"label":"<string>","endsAtMs":<u64>}`, where `endsAtMs == 0`
    /// means the vote's end time was unavailable. Swift mirror:
    /// `PlatformWalletError.contestedNameNotTradable`.
    ErrorContestedNameNotTradable = 40,

    /// Maps `PlatformWalletError::PlatformShieldCapacityExceeded`. A shield's
    /// selected Platform-address set cannot cover the requested claim plus the
    /// fee reserve retained on input 0. The transition was not built or
    /// broadcast; refresh preflight capacity and ask the user to confirm the
    /// new amount. The public C spelling is retained for numeric ABI and
    /// language-surface compatibility; it is a Platform Payment-account
    /// shortfall, not a shielded-note shortfall.
    ErrorShieldedInsufficientBalance = 41,
    /// Maps `PlatformWalletError::MasternodeWithdrawalUnconfirmed`. A
    /// masternode (evonode) identity credit withdrawal was broadcast and
    /// accepted, or may have been delivered, but its execution result could
    /// not be confirmed (a broadcast attempt that failed in transport, an
    /// endpoint's refusal or consensus verdict, a wait timeout, …). It may
    /// already have executed, or may still execute, and the identity nonce
    /// was taken for it, so
    /// a blind retry could submit a SECOND withdrawal. The host must NOT
    /// retry; it must re-read the identity's claimable balance (and the
    /// payout) and let the user decide from the reconciled state. Only a
    /// failure before the broadcast, or a broadcast refused before anything
    /// was sent, keeps its ordinary code and stays retryable. Siblings:
    /// [`Self::ErrorShieldedSpendUnconfirmed`],
    /// [`Self::ErrorTransactionBroadcastUnconfirmed`].
    ErrorMasternodeWithdrawalUnconfirmed = 42,
    /// The list is not current. Enable masternode sync and start SPV if needed.
    /// Even after sync catches up, an out-of-range header time can require a
    /// new block or a clock correction before a list-backed call can succeed.
    ErrorMasternodeListUnavailable = 46,

    /// Maps `PlatformWalletError::AssetLockInputConflict`. **RESERVED —
    /// no wallet code path currently produces it**, so this code does not
    /// cross the boundary today.
    ///
    /// It is the terminal form of the double-spend verdict: a tracked
    /// asset-lock transaction spending an outpoint that a different,
    /// already-confirmed transaction of the same wallet spent first, where
    /// that spender's block is PROVEN to be on the finalized chain. That
    /// proof is what is missing. The wallet can see a confirmed spender,
    /// a chainlocked record context and the applied chainlock height, but
    /// all of those are height-based promotion artifacts rather than
    /// evidence of finalized ancestry (the SPV chainlock manager counts a
    /// missing header as a passing block-hash check, so a chainlock on a
    /// replacement branch can promote losing-branch records). Until the
    /// SPV layer exposes an ancestry predicate, every hit — chainlocked
    /// spenders included — reports
    /// [`Self::ErrorAssetLockInputContested`] (48) instead.
    ///
    /// The code number and this variant are kept pinned so the reserved
    /// slot stays stable for hosts and for the future emitter. A host must
    /// read NOTHING into its absence: it is not a liveness signal, not a
    /// "not final yet" signal, and not a statement about any lock. Hosts
    /// that already branch on it may keep doing so — if it ever ships, it
    /// keeps its meaning: the one code that authorises discarding a
    /// tracked asset lock and rebuilding from currently-unspent inputs.
    ///
    /// Message (when it ships): the typed `Display` rendering, which names
    /// the asset-lock outpoint, the conflicting input, the confirmed
    /// spender's txid, and the spender's finality (always chainlocked for
    /// this code).
    ErrorAssetLockInputConflict = 47,

    /// Maps `PlatformWalletError::AssetLockInputContested`. The double-spend
    /// screen's ONLY verdict: a confirmed transaction of this wallet
    /// already spent one of the tracked lock's inputs. The resume still
    /// attempts recovery. With a ready transport the sighting bounds the
    /// proof wait and this is what that wait expired with; in the `Broadcast`
    /// arm, after a readiness miss and pre-dispatch rejection, a still-standing
    /// conflict returns immediately after refreshing local finality and leaves
    /// the next proof wait to the readiness-deferred retry. PROVISIONAL — the
    /// wallet cannot prove the spender's block is on the finalized branch (see
    /// [`Self::ErrorAssetLockInputConflict`] (47), the reserved terminal
    /// form), so this is what a chainlocked-looking spender reports too.
    ///
    /// NOT a discard licence. The host keeps the tracked lock and retries
    /// later (next launch, or after the next chainlock) — but note that a
    /// chainlock does NOT upgrade this to 47 today; what a retry can
    /// resolve is the other direction, a reorg dropping the sibling so the
    /// next resume proceeds normally. Nor does repetition license a
    /// discard: a conflict that persists across sessions still proves
    /// nothing about finalized ancestry — the sighting can be a block
    /// record restored from a previous session whose block was reorganized
    /// out while the host was offline. Only code 47, or an independent
    /// finalized-ancestry proof, authorises dropping the tracked state,
    /// because a lock whose sibling sits on a losing branch can still be
    /// replayed and confirm. Keeping the lock costs the host nothing: the
    /// conflicting spender is this wallet's own transaction, so the value
    /// lives on in the sibling either way.
    ///
    /// Raised only on a positive detection; its ABSENCE is not a liveness
    /// signal. The wallet-side scan reads confirmed records still held in
    /// memory, and under the default `keep-finalized-transactions = OFF`
    /// build those are pruned once chainlocked, so an old conflict can go
    /// unseen and surface as the usual finality timeout instead.
    ///
    /// Message: the typed `Display` rendering, which names the asset-lock
    /// outpoint, the conflicting input, the confirmed spender's txid and
    /// height, and says the verdict is provisional.
    ErrorAssetLockInputContested = 48,

    // -----------------------------------------------------------------
    // Persister failures, operation x retry classification (49-54).
    //
    // The wallet's PersisterLoad / PersisterStore / PersisterRestore each
    // carry a typed `PersistenceError` whose `kind` says whether a retry can
    // help. One code per (operation, kind) pair keeps both halves: a host can
    // tell a failed read from a failed write AND a retryable failure from a
    // permanent one, without parsing the message.
    // -----------------------------------------------------------------
    /// Maps `PlatformWalletError::PersisterLoad` classified
    /// [`Transient`](platform_wallet::changeset::PersistenceErrorKind::Transient):
    /// a retryable condition (`SQLITE_BUSY` and friends) while reading.
    ///
    /// Host action: retry later. Nothing was mutated — a load is a read.
    ErrorPersisterLoadTransient = 49,

    /// Maps `PlatformWalletError::PersisterLoad` for every other
    /// classification — `Fatal`, `Constraint`, and a poisoned persister lock:
    /// a corrupt or unreadable store, or a decode that will fail identically
    /// next time.
    ///
    /// Host action: do NOT retry; inspect the message and repair or
    /// re-provision the store. `Constraint` folds in here because a read
    /// cannot violate one — reported on a load it is a backend defect, not a
    /// caller data error, and not retryable either way.
    ErrorPersisterLoadFatal = 50,

    /// Maps `PlatformWalletError::PersisterStore` classified
    /// [`Transient`](platform_wallet::changeset::PersistenceErrorKind::Transient):
    /// a busy or momentarily unavailable store rejected the write.
    ///
    /// The operation is safe to issue again: nothing of it was applied to the
    /// store, or, after a commit that failed
    /// ([`Unsettled`](platform_wallet::changeset::PersistenceErrorKind::Unsettled)),
    /// a restart may find all of it. A change the wallet keeps in memory despite
    /// the error (an outpoint lock) it also stores again by itself. A callback
    /// host's transient store failure gets this code only when the host attests
    /// atomic changesets; without that it maps to `ErrorPersisterStoreFatal`.
    ///
    /// Host action: retry later.
    ErrorPersisterStoreTransient = 51,

    /// Maps `PlatformWalletError::PersisterStore` classified `Fatal`, and a
    /// poisoned persister lock: a full disk, a corrupt schema, an I/O error
    /// outside the retryable class.
    ///
    /// Host action: do NOT retry; inspect the message. The wallet's in-memory
    /// state was rolled back to before the operation, so the host may
    /// re-attempt once the underlying fault is fixed.
    ErrorPersisterStoreFatal = 52,

    /// Maps `PlatformWalletError::PersisterStore` classified
    /// [`Constraint`](platform_wallet::changeset::PersistenceErrorKind::Constraint):
    /// a SQL constraint / foreign-key / integrity violation. Distinct from
    /// [`Self::ErrorPersisterStoreFatal`] so a host can separate "your data is
    /// wrong" (caller or schema-mapping bug) from "the storage engine is
    /// unhappy" (operator problem) — they route to different people.
    ///
    /// Host action: do NOT retry unchanged — fix the data, or the host-side
    /// schema mapping that produced it.
    ErrorPersisterStoreConstraint = 53,

    /// Maps `PlatformWalletError::PersisterRestore`: rehydrating persisted
    /// platform-address state into a freshly registered wallet failed. One
    /// code, not three — it wraps a `PlatformWalletError` rather than a
    /// `PersistenceError`, so there is no retry classification to split on,
    /// and the wrapped error's `Display` is the only detail channel.
    ///
    /// Host action: inspect the message; the wallet was registered but its
    /// persisted address state did not come back.
    ErrorPersisterRestore = 54,

    /// Maps `PlatformWalletError::ShieldedIdentityDebitPending`: an earlier
    /// identity-funded shield is unresolved. This request did not build or
    /// broadcast a transaction. Wait for shielded sync to reconcile the
    /// earlier debit before starting another shield from this identity.
    /// Distinct from `ErrorShieldedSpendUnconfirmed`, which describes the
    /// outcome of the request that was submitted.
    ///
    /// For a shield of credits that earlier debit is one an older build sent:
    /// this build's are pending operations, and one of them that is not
    /// resolved refuses the next with [`Self::ErrorPendingOperationInProgress`].
    ErrorShieldedIdentityDebitPending = 55,

    /// A durable shielded recovery record is malformed or invalid.
    /// Preserve it for diagnosis; do not submit a replacement payment blindly.
    ErrorShieldedRecoveryCorrupted = 56,

    /// Shielded recovery requires its account and compatible viewing keys.
    /// Incompatible keys and damaged ciphertext can produce the same symptom.
    ErrorShieldedRecoveryKeysRequired = 57,

    /// Platform returned no balance for a managed identity. Retrying this read
    /// is safe; this does not imply missing ownership or require registration.
    ErrorIdentityBalanceUnavailable = 58,

    /// Maps `PlatformWalletError::SpvProcessRestartRequired`: SPV startup or
    /// teardown panicked. Not retryable, unlike
    /// [`Self::ErrorShutdownIncomplete`]: restart the host process.
    ErrorSpvProcessRestartRequired = 59,

    /// An asset lock exceeds the asset-lock input cap (100: Dash Core relay
    /// policy, and Platform consensus for an instant proof): a drain of every
    /// eligible input, or a fixed amount (registration, top-up, invitation,
    /// platform-address funding) held only in many small coins. A fresh build
    /// submitted nothing; a resumed lock over the cap may have been sent by an
    /// earlier attempt, so the result's `payment_delivery` says which. A drain
    /// host must not silently substitute a partial drain. Consolidating the
    /// coins can let a fresh build fit; it changes nothing about a lock already
    /// built, which a resume does not send again: reconcile its earlier send
    /// before considering a replacement.
    ErrorAssetLockTooManyInputs = 60,

    /// A shielded funding is being resumed to a different Orchard recipient
    /// than the one its tracked asset lock recorded when it was built. This
    /// call submitted nothing new, but the lock is held (`LockHeld`): resume
    /// it with the recorded recipient (the row exposes it). Rows tracked
    /// before the recipient was recorded carry none and accept the caller's.
    ///
    /// Also an unbound identity top-up lock resumed (or assigned) to a
    /// different identity than the one its row recorded
    /// (`PlatformWalletError::AssetLockIdentityRecipientMismatch`). This call
    /// submitted nothing new. Use `held_asset_lock` only when `payment_delivery`
    /// is `LockHeld`, and resume it to the recorded identity, which the row
    /// exposes; a lock recovered from the chain can return `MaybeSent` with no
    /// held outpoint and needs reconciliation instead.
    ///
    /// Also an external Platform-address funding lock (it recorded the
    /// addresses it pays) resumed as an owned funding or to other recipients
    /// (`PlatformWalletError::AssetLockPlatformAddressRecipientMismatch`):
    /// nothing was submitted; resume to the recorded recipients. The same for
    /// a refund of a payment the network can still make, or one that names
    /// other recipients than the lock recorded.
    ErrorAssetLockRecipientMismatch = 61,

    /// Maps `PlatformWalletError::InvitationKeysAlreadyRegistered`. A key of
    /// the DashPay invitation claim is already registered to another
    /// identity (usually one this wallet registered before at the same
    /// index), so Platform would refuse the claim and charge the voucher.
    /// Definitive for these keys. Found by the claim's lookup, nothing was
    /// broadcast; with a consensus error attached, Platform refused the
    /// broadcast instead and the voucher may have been charged.
    ///
    /// Message: a STABLE JSON detail object —
    /// `{"identityId":"<base58>"}`, or `{"identityId":null}` when Platform
    /// refused the broadcast and the owner is unknown. Swift mirror:
    /// `PlatformWalletError.invitationKeysAlreadyRegistered`.
    ErrorInvitationKeysAlreadyRegistered = 63,

    /// Maps `PlatformWalletError::InvitationClaimedByThisWallet`. The
    /// invitation's identity exists and this wallet already records it in
    /// one of its registration slots (no key the identity holds decides
    /// this). A claim or top-up reclaim that finds it before signing is
    /// `NotSent`. Load the identity as any of the wallet's own.
    ///
    /// Message: a STABLE JSON detail object — `{"identityId":"<base58>"}`.
    /// Swift mirror: `PlatformWalletError.invitationClaimedByThisWallet`.
    ErrorInvitationClaimedByThisWallet = 64,

    /// Maps `PlatformWalletError::InvitationNotReady`. The claim or top-up
    /// reclaim could not verify the identity lookup yet (the trusted
    /// quorum source is not ready), so nothing was broadcast. Retry once the
    /// wallet has synced.
    ErrorInvitationNotReady = 65,

    /// Maps `PlatformWalletError::AssetLockNotChainLocked`. The asset lock
    /// cannot be used yet: its transaction has not reached the queried node,
    /// or it needs a ChainLock proof and is not chain-locked yet. Produced
    /// today by the DashPay invitation claim and by
    /// `platform_wallet_invitation_link`. The result's class says when:
    /// `NotSent` and retryable before the claim was built, and always for the
    /// link (retry once the lock propagates or is chain-locked), `MaybeSent`
    /// and not retryable when the claim was submitted with its islock proof
    /// and refused (stale islock, input cap, or a size verdict that may be a
    /// node's): it may have been sent, so check the invitation's identity
    /// before claiming again.
    ErrorAssetLockNotChainLocked = 66,

    /// Maps `PlatformWalletError::PrivateContactRequestNeedsPrivateReply`:
    /// the contact requests with that identity came or went privately
    /// (protocol version 15), so a public `contactRequest` to it, in reply or
    /// as a rotation, would publish the relationship. The public send and the
    /// public accept refuse it, and nothing was sent: the request goes
    /// privately instead, and the in-kind accept picks the private reply
    /// itself. The shielded spend contract (`map_spend_result`) keeps the code,
    /// as the in-kind accept can raise it. Send it with
    /// `platform_wallet_manager_send_private_contact_request`, or accept it
    /// with `platform_wallet_manager_accept_contact_request_replying_in_kind`
    /// or `platform_wallet_manager_accept_private_contact_request`.
    ErrorPrivateContactRequestNeedsPrivateReply = 68,

    /// The operation needs the shielded pool, and this library was built
    /// without the `shielded` feature: accepting a contact request that came
    /// privately with
    /// `platform_wallet_manager_accept_contact_request_replying_in_kind`
    /// (exported in every build), whose private reply is paid from the pool.
    /// Nothing was sent. Not retryable on this build; a build with shielded
    /// support accepts it.
    ErrorShieldedBuildRequired = 69,

    /// The SDK refused the request without sending it: the network is proven
    /// at a protocol version below the one that serves it (for example
    /// DashPay's private contact request store before protocol version 15).
    /// Expected on such a network, and lifts when the network upgrades. A
    /// refusal from an SDK pinned below the required version is
    /// [`Self::ErrorSdkPinnedBelowProtocolVersion`] (75). A refusal whose
    /// query for the network's version failed keeps the catch-all code,
    /// whether that may pass or comes from the SDK's own setup (a context
    /// provider that cannot give quorum keys at all), as neither shows the
    /// network runs an earlier version.
    ErrorProtocolVersionNotActive = 70,

    /// Maps `PlatformWalletError::PrivateContactRequestPending`: a private
    /// contact request to that identity is in flight (another send or reply
    /// reserved it), or was paid for and is not yet read back from the store,
    /// or a private payment the shielded store's journal keeps unresolved
    /// holds the pair. Nothing new was paid. Pending, not failed: do not
    /// submit it again. A later private contact request sync settles it once
    /// the entry is read back, and the shielded sync once the payment provably
    /// never executes. A read of the private store that did not finish before
    /// the request was decided is not pending: it is
    /// [`Self::ErrorPrivateContactStoreNotRead`] (74).
    ErrorPrivateContactRequestPending = 71,

    /// Maps `PlatformWalletError::PrivateContactPaymentsNotRestored`: the
    /// wallet, not one contact, is held, as its unconfirmed private payments
    /// may hold pairs no reservation shows yet, which only a restoration from
    /// the shielded store's journal shows. No contact request, public or
    /// private, is sent or accepted, nothing signed or broadcast, until they
    /// are restored. In a build with the `shielded` feature: the wallet was
    /// published (created or loaded) while no shielded store was configured,
    /// its persister declaring the private scan state (bit 15); it was loaded
    /// after binding a shielded account in an earlier process; or its last
    /// restoration failed, or waits for a busy store. In every build: the
    /// identity was loaded with its private scan state marking a private
    /// payment that may be unresolved, or was added to a wallet whose backend
    /// kept its record marked after an earlier wallet under the id was
    /// removed. Configuring the shielded store restores
    /// them with no keys, as binding the wallet's shielded account does, and a
    /// contact request retries a failed restoration once without waiting; a
    /// private sync does not. A host whose persister declares the private
    /// scan state configures the shielded store when the manager is
    /// activated, before loading or creating wallets: until it does, and
    /// while a failed configure is not retried, 72 holds.
    /// `platform_wallet_get_private_contact_readiness` reads whether they are
    /// restored and whether the last restoration failed. A build without the
    /// `shielded` feature never restores them.
    ErrorPrivateContactPaymentsNotRestored = 72,

    /// Maps `PlatformWalletError::PrivateContactRecoveryUnsupported`: the
    /// persister does not declare that it keeps the private contact request
    /// scan state (`PRIVATE_CONTACT_REQUEST_SCAN_STATE`, bit 15) in atomic
    /// changesets (`ATOMIC_CHANGESETS`, bit 0, with the changeset begin and end
    /// callbacks wired), so a private contact request is not paid for, nothing
    /// sealed or paid. Its recovery
    /// marker could not survive a restart, and a process reopening the wallet
    /// could then publish the pair while the payment may still execute. Not
    /// retryable as it is: a host persisting the scan state declares both.
    ErrorPrivateContactRecoveryUnsupported = 73,

    /// Maps `PlatformWalletError::PrivateContactStoreNotRead`: DashPay's
    /// private contact request store was not read to its end for the sending
    /// identity, with the keys Platform proves it holds, before a contact
    /// request or acceptance, public or private, was decided. Nothing was
    /// reserved, sealed, paid or broadcast. Calling again continues the read
    /// from where it stopped: a node behind the store the wallet already saw,
    /// or keys that kept changing, stop it. Not a pending request (71).
    ErrorPrivateContactStoreNotRead = 74,

    /// The SDK refused the request without sending it because the SDK itself
    /// is pinned below the protocol version the request needs
    /// (`dash_sdk::Error::ProtocolVersionNotActive` with `pinned`), whatever
    /// the network runs. A network upgrade does not lift it: only raising or
    /// removing the pin does. A network proven below the version is
    /// [`Self::ErrorProtocolVersionNotActive`] (70).
    ErrorSdkPinnedBelowProtocolVersion = 75,

    /// Maps `PlatformWalletError::PublicContactRequestUnconfirmed`: a public
    /// contact request to that identity was broadcast and may have been
    /// delivered (its own send or accept reported
    /// [`Self::ErrorTransactionBroadcastUnconfirmed`] (20)), and no proof
    /// settled its outcome yet. Nothing new was signed. Unconfirmed, not
    /// failed: do not submit it again. A public contact request sync settles
    /// it, recording the request once its document is proved on Platform and
    /// freeing the pair once its transition is proved unable to write it.
    /// Also what a public send or accept gets while another public request
    /// to that identity is being sent: one public request to an identity is
    /// sent at a time, and nothing is signed for the second.
    /// A private request pending to the identity is
    /// [`Self::ErrorPrivateContactRequestPending`] (71).
    ErrorPublicContactRequestUnconfirmed = 76,

    /// Maps `PlatformWalletError::ShieldedPlanChanged`: a shielded spend run
    /// against a plan (`platform_wallet_manager_shielded_plan_spend`, then a
    /// `_with_plan` spend export) selected different notes or a different fee
    /// than the plan, as the wallet's notes changed since (a sync added or
    /// spent one, or another spend reserved one), or it is priced at another
    /// protocol version than the plan. Nothing is built or broadcast and no
    /// note stays reserved. Plan again and have the new fee confirmed.
    ErrorShieldedPlanChanged = 77,

    /// Maps `PlatformWalletError::ShieldedSpendTooManyNotes`: the wallet's
    /// notes cover a shielded spend (or its plan) only with more notes than
    /// one shielded transition can spend (`max_shielded_actions_per_transition`).
    /// Nothing was reserved, built or broadcast. A smaller amount fits, or the
    /// notes can be merged first.
    ErrorShieldedSpendTooManyNotes = 78,

    /// Maps `PlatformWalletError::ShieldedWithdrawalAmountOutOfRange`: a
    /// shielded withdrawal (or its plan) reserves an amount for Core below the
    /// protocol minimum for its Core fee rate or above the maximum. Nothing was
    /// reserved, built or broadcast. Another amount fits.
    ErrorShieldedWithdrawalAmountOutOfRange = 79,

    /// Maps `PlatformWalletError::IdentityLookupFailed`: Platform could not be
    /// asked for an identity the operation names (a transport or proof
    /// failure of the lookup, not Platform's answer that the identity does not
    /// exist, which is [`Self::ErrorIdentityNotFound`] (7)). Key exchanges
    /// and other pre-funding lookups are unsent and retryable. A top-up
    /// resuming a funded asset lock can be `LockHeld` or `MaybeSent`.
    /// Check `payment_delivery` and `retryable` before retrying.
    ErrorIdentityLookupFailed = 80,
    /// Maps `PlatformWalletError::ShieldedIdentityCreateInputsConsumed`: an
    /// identity create from the shielded pool did not create its identity and
    /// can never execute, as proven reads (at the node it was delivered to)
    /// show: every nullifier it publishes (a padding action's included) is
    /// spent, and the identity is absent at or
    /// above the height they were spent by. The wallet keeps the notes
    /// reserved and the recovery record, as for an unconfirmed create, until a
    /// scan sees the notes spent. The result describes what the reads proved,
    /// not what history shows: the activity row stays as for an unconfirmed
    /// create. Nothing is to be re-submitted. The reads do not show what
    /// spent the notes: Platform's paid failure path for this transition (a
    /// key-state check failing in the block, which credits the denomination
    /// minus a penalty to `send_to_address_on_creation_failure`) is one
    /// possible cause; for a create of two or more notes, the same notes
    /// spent by another transition (another device with this wallet's keys)
    /// is another. A single-note create also carries the nullifier of the
    /// dummy action that pads it, which no other transition spends, so such a
    /// spend leaves it unconfirmed (17). `out_identity_id` is not
    /// written. No consensus code rides the result: the proof is the reads,
    /// not a node's verdict.
    ErrorShieldedIdentityCreateInputsConsumed = 91,

    /// Maps `PlatformWalletError::NetworkProtocolVersionUnsupported`: the
    /// network runs a protocol version this SDK has no tables for, so a
    /// shielded transfer, unshield, withdrawal or identity top-up from the
    /// pool, or its plan, cannot be priced (private document create does not
    /// check it). Nothing was built or broadcast and no note stays reserved:
    /// a version verified before the spend refuses it before any note is
    /// reserved or the network asked, and one the spend learns from its anchor
    /// fetch releases its notes. Retrying does not help: the host asks the user to update
    /// the app.
    ErrorNetworkProtocolVersionUnsupported = 81,

    /// Maps `PlatformWalletError::BalanceHistoryInconsistentHeights`: the
    /// balance history read kept getting one page of Platform's address
    /// balance changes proved below a height it had already used, within its
    /// per-page retry bound, so it returned no history rather than a partial
    /// one. Nothing was changed; the read can be made again later. Only
    /// replies the SDK fetched and proof-verified count: an SDK error (its
    /// own stale-node rejection, a transport or proof failure) keeps its
    /// existing mapping.
    ErrorBalanceHistoryInconsistentHeights = 83,

    /// Maps `PlatformWalletError::ShieldedTipPending`: a shielded tip was
    /// refused before anything was selected, built or sent, because another
    /// tip from this wallet is being sent or an earlier shielded payment to
    /// the same recipient may still execute. This call sent nothing. The
    /// earlier payment may be the same tip and may pay the recipient: a
    /// shielded sync resolves it as executed or as unable to execute, so the
    /// refusal ending is not a reason to send again. Not the "may have left
    /// the wallet" code ([`Self::ErrorShieldedSpendUnconfirmed`], 18).
    ErrorShieldedTipPending = 85,

    /// Maps `PlatformWalletError::ShieldedTipRecipientMismatch`: a shielded
    /// tip started from a saved contact names the identity the username is
    /// expected to belong to, and the name resolves to another identity: it
    /// moved since the contact was saved. Nothing was sent. The user picks
    /// the recipient again; a tip to the name's new owner starts from the
    /// name, with no expected identity.
    ///
    /// Also a contact request sent from a scanned contact code
    /// (`platform_wallet_manager_send_private_contact_request_v2_from_code`)
    /// whose username resolves to another identity than the one the caller
    /// named (`PlatformWalletError::ContactCodeRecipientMismatch`). Nothing
    /// was sent, paid or recorded: ask the user again, about the identity the
    /// name belongs to now.
    ErrorShieldedTipRecipientMismatch = 86,

    /// A local shielded balance read did not finish within its wait budget
    /// (the wallet's state or its shielded store was held, by a scan for
    /// instance). Nothing failed and nothing changed: keep the last state
    /// shown and read again later. The only code of that read that means retry. Maps
    /// `PlatformWalletError::ShieldedBalanceBusy`, which the wallet's bounded
    /// read (`PlatformWallet::shielded_identity_balance_now`) returns.
    /// Returned by `platform_wallet_manager_shielded_identity_balance`;
    /// `platform_wallet_manager_local_shielded_balance_snapshot` still
    /// reports its busy case as [`Self::ErrorWalletOperation`] (6).
    ErrorShieldedBalanceBusy = 87,

    /// Maps `PlatformWalletError::ShieldedMerkleWitnessUnavailable`: no
    /// checkpoint of the wallet's local commitment tree covers a selected note
    /// yet (its position was appended after the latest checkpoint), or a token
    /// pool spend selected a note past the leaves its pool's scan kept. Raised
    /// while the spend is assembled, before any proof is built or anything
    /// broadcast, and the note reservations are released, so nothing left the
    /// wallet: RETRYABLE. For a credit pool note, the next shielded sync
    /// checkpoints the tree at its size; after a wallet resync, once the scan
    /// has reached the note again. For a token pool note, a sync gets
    /// past it only when its scan reads the missing positions: the scan
    /// resumes from the lowest account watermark rounded down to a chunk
    /// boundary, so a gap before that point returns 88 after every sync until
    /// a scan starts at or before it (a wallet resync restarts the scan from
    /// position 0). Only those cases: a store that cannot produce the path
    /// (unreadable, poisoned, a covered position the tree cannot witness, or a
    /// token pool tree that does not build) is `ShieldedStoreError`, which
    /// keeps the generic code. Returned by every note spend (transfer,
    /// unshield, withdrawal, identity top-up and identity create from the
    /// pool, private document create, token purchase from the pool) and by
    /// the token pool transfer and unshield. The message is the wallet's
    /// diagnostic alone, which says how to get past it, without code 19's
    /// "try again shortly" prefix. Distinct from
    /// [`Self::ErrorShieldedSpendUnconfirmed`] (18), which must NOT be retried.
    ErrorShieldedMerkleWitnessUnavailable = 88,

    /// Maps `PlatformWalletError::AssetLockRecipientUnknown`: an unbound
    /// identity top-up lock records no identity to pay (it was rebuilt from
    /// the chain or recovered from a host's record, and its credit output
    /// names none), so no resume pays it: it may have been meant for someone
    /// else's identity. Nothing was submitted or paid. Not retryable as is.
    /// The lock may be recoverable once the user assigns it a recipient
    /// (`platform_wallet_assign_identity_top_up_recipient` with
    /// `acknowledge_unknown_consumption` set, after telling the user Platform
    /// may already have used it; without it the assignment is
    /// [`Self::ErrorAssetLockConsumptionUnknown`] (90)), after which a resume
    /// to that identity proceeds. The tracked-lock lists flag the likely
    /// candidates `identity_recipient_unassigned`; a lock with status 5
    /// (`RecoveredFromChain`) is not flagged but may be assigned the same way.
    ErrorAssetLockRecipientUnknown = 89,
    /// Maps `PlatformWalletError::AssetLockConsumptionUnknown`: an unbound
    /// identity top-up lock that records no recipient was assigned one
    /// without `acknowledge_unknown_consumption`. Such a lock was not built
    /// with a recipient (it was rebuilt from the chain or recovered from a
    /// host's record), so whether Platform already used it is unknown.
    /// Nothing was assigned and nothing was sent (`NotSent`). The same call
    /// is refused again; the assignment made with the acknowledgement, once
    /// the user has been told the lock may be spent, proceeds: Platform uses
    /// an outpoint once, so a spent lock is refused there (24 on the resume)
    /// and nothing is paid twice. Distinct from
    /// [`Self::ErrorAssetLockAlreadyConsumed`] (24), which says the wallet
    /// will not use the lock again (it is not proof that Platform consumed
    /// it): this one refuses only the assignment, until the user
    /// acknowledges that the lock may already be spent.
    ErrorAssetLockConsumptionUnknown = 90,
    /// Maps `PlatformWalletError::WithdrawalAmountOutOfRange`: a withdrawal of
    /// a requested amount from Platform addresses asks for less than the
    /// protocol minimum at its Core fee rate, or for more than the account's
    /// addresses can withdraw in one transition. Raised while the withdrawal
    /// is planned, before anything is signed or broadcast. Another amount
    /// fits: `platform_address_wallet_preflight_withdrawal_amount` reports
    /// the bounds.
    ErrorWithdrawalAmountOutOfRange = 92,
    /// Maps `PlatformWalletError::AssetLockAbandonedBeforeSend`: an asset lock
    /// was built, but its row could not be made durable before the broadcast,
    /// so no row of it is left and its inputs are released. Nothing was sent and
    /// nothing can send it (`NotSent`): a new call builds another lock and
    /// cannot pay twice. The result's `retryable` says whether the store's
    /// failure was transient, so the same call may get past it; a permanent
    /// refusal is not retryable.
    /// `platform_wallet_top_up_external_identity_with_funding_signer` clears
    /// its outpoint output for this code. An outpoint an export already
    /// delivered to a build callback (the CoinJoin account drain's, for one)
    /// names the abandoned lock: it was never sent and must not be resumed.
    ErrorAssetLockAbandonedBeforeSend = 93,

    /// Maps `PlatformWalletError::AssetLockFeeAboveCeiling`: a fixed-amount
    /// asset lock built with a fee ceiling (the fee the user approved) would
    /// pay a higher Core miner fee. The build was abandoned before it was
    /// tracked or broadcast and its inputs were released, so nothing was
    /// sent. The host shows the fee and, once the user accepts it, funds
    /// again with that fee as the ceiling.
    ///
    /// Message: a STABLE JSON detail object —
    /// `{"feeDuffs":<u64>,"maxFeeDuffs":<u64>}` (the fee the build would pay,
    /// the ceiling it was given). Swift mirror:
    /// `PlatformWalletError.assetLockFeeAboveCeiling`.
    ErrorAssetLockFeeAboveCeiling = 94,

    /// Maps `PlatformWalletError::ShieldedTipNameNotFound`: a shielded tip
    /// was reviewed or sent for a username that has no DPNS name. Nothing
    /// was sent. Returned by `platform_wallet_manager_review_shielded_tip`
    /// and both tip sends. Not [`Self::NotFound`] (98), which the
    /// name-trading lookups return for a missing name.
    ErrorShieldedTipNameNotFound = 95,

    /// Maps `PlatformWalletError::ShieldedTipNoShieldedAddress`: the identity
    /// the username resolves to has no DashPay profile, or its profile
    /// publishes no shielded address or one that is not valid, as the profile
    /// read proved. Nothing was sent. Never the code of a read that failed.
    /// Returned by `platform_wallet_manager_review_shielded_tip` and both tip
    /// sends.
    ErrorShieldedTipNoShieldedAddress = 96,

    /// Maps `PlatformWalletError::ShieldedTipRecipientChanged`: a tip was
    /// sent against a reviewed recipient, and the username now resolves to
    /// another one: another identity, another shielded address, or both.
    /// Nothing was sent; the user reviews and confirms the payment again.
    /// When the call names the contact's identity, a name that moved to
    /// another identity is [`Self::ErrorShieldedTipRecipientMismatch`] (86)
    /// instead. Returned by both tip sends, never by the review, which
    /// reports a recipient that differs from the last confirmed one in its
    /// result.
    ErrorShieldedTipRecipientChanged = 97,

    /// The named thing does not exist.
    ///
    /// Originally (and still mostly) the code for every `Option` returned as an
    /// error — a handle that resolves to nothing, a lookup that came back empty.
    ///
    /// The deferred build → broadcast/release lifecycle also reports its
    /// wallet-was-REMOVED case here rather than minting a fourth
    /// deferred-token code, because it *is* that same "does not exist" case:
    /// `core_wallet_signed_payment_broadcast` maps
    /// `SignedPaymentError::WalletRemoved` (the token's wallet is no longer
    /// registered in the manager), and `core_wallet_signed_payment_finalize`
    /// refuses to register a payment whose wallet was removed while it was being
    /// signed — reconciling that build's reservation before returning. Neither
    /// touched the network. Contrast [`Self::ErrorReservationWalletMismatch`]
    /// (36), where a DIFFERENT live generation answers to the same wallet id;
    /// here there is no live generation at all, so there is nothing to retry
    /// against (`dashpay/platform#4185`).
    NotFound = 98,
    ErrorUnknown = 99,

    /// Maps `PlatformWalletError::IdentityFundingBelowMinimum`: an
    /// asset-lock-funded identity registration would lock less than its keys
    /// need, by the wallet's estimate of what the identity create, submitted
    /// with its user fee increase, takes from the lock at the network's
    /// protocol version. From
    /// `platform_wallet_register_identity_with_funding_signer`, refused before a
    /// lock was built or funded: not sent, not retryable as it is, and the host
    /// registers again with at least the minimum, which
    /// `platform_wallet_new_identity_funding_minimum` and
    /// `NewIdentityKeysFFI::funding_minimum_credits` give ahead of time (at no
    /// fee increase). From
    /// `platform_wallet_resume_identity_with_existing_asset_lock_signer`, for a
    /// lock the call would relay with no finality proof (`Built` or
    /// `Broadcast`): this call withheld the relay, the lock stays tracked and
    /// is named as held, and an earlier send of it may still confirm. A lock
    /// with its proof is never refused for its amount.
    ///
    /// Message: a STABLE JSON detail object,
    /// `{"fundingDuffs":<u64>,"minimumDuffs":<u64>}` (the lock's amount, the
    /// minimum, both in duffs).
    ErrorIdentityFundingBelowMinimum = 100,

    /// Maps `PlatformWalletError::PendingOperationInProgress`: an earlier
    /// operation of the wallet was sent and its outcome is not known yet,
    /// and this request is the same operation or spends from what the
    /// earlier one holds. Nothing was signed or sent for this request: not
    /// sent, not retryable until the earlier one settles, which the host
    /// learns from `on_pending_operation_resolved_fn` or from
    /// `platform_wallet_manager_pending_operations`.
    ///
    /// Message: a STABLE JSON detail object, `{"operationId":"<hex>"}`, the
    /// 16-byte id of the earlier operation as 32 lowercase hex digits, the
    /// id `PendingOperationFFI::id` carries.
    ErrorPendingOperationInProgress = 101,

    /// Maps `PlatformWalletError::EarlierOperationExecuted`: an earlier
    /// request for this same operation, whose outcome was not known, was
    /// found to have executed. Nothing new was signed or sent, and the
    /// wallet's state shows the earlier result: not sent, not retryable as
    /// it is, because the same request made again is a new operation.
    ///
    /// Message: a STABLE JSON detail object, `{"operationId":"<hex>"}`, as
    /// for [`Self::ErrorPendingOperationInProgress`].
    ErrorEarlierOperationExecuted = 102,

    /// Maps `PlatformWalletError::PendingOperationStore`: the store of
    /// pending operations could not be read or written; with a host's
    /// store the message carries the host's reason
    /// (`platform_wallet_manager_pending_operation_store_status` says which
    /// store the manager uses). A new
    /// request refused with it was not sent; it may have been signed first,
    /// when the store failed while its signed bytes were recorded. This
    /// says nothing of an operation sent earlier: listing or giving up on
    /// one can fail with this code too, and that operation may have
    /// executed. The refused request is not retried by itself; the same
    /// manager works again once the host's store does.
    ErrorPendingOperationStore = 103,

    /// Maps `PlatformWalletError::PendingOperationNotAbandoned`:
    /// `platform_wallet_manager_abandon_pending_operation` was refused and the
    /// operation is as it was, because the wallet holds no such open
    /// operation, the operation is not one that can be given up on, the
    /// possible execution was not acknowledged, or the wallet could not write
    /// what giving up leaves in its state (it is not loaded or busy, its
    /// shielded keys are not bound, or the host refused the change). After a
    /// change the host refused, the activity row of a shield can read as
    /// unknown all the same.
    ErrorPendingOperationNotAbandoned = 104,

    /// Maps `PlatformWalletError::NewIdentityClassicalDashPayKeys`: a new
    /// identity's keys carry the classical DashPay pair (an ENCRYPTION or a
    /// DECRYPTION secp256k1 key bound to DashPay's `contactRequest`
    /// documents) on a network with the key exchange contract (protocol
    /// version 16 on), where a new identity no longer registers it. Refused
    /// on every way the wallet creates an identity (asset lock, Platform
    /// addresses, shielded pool, invitation claim), before anything was funded
    /// or sent: not sent, not retryable as it is. A create whose asset lock was
    /// already funded (a resumed lock whose keys are otherwise admissible but
    /// carry the pair) is refused by the check made again before submitting,
    /// and reports the lock's class instead: `LockHeld` with the lock while it
    /// can still fund a registration. The host registers the identity without
    /// the pair. (A protocol version 15 key set that crosses the activation of
    /// 16 while its lock waits carries the pair too, and is refused with this
    /// code: its secp256k1 keys are still taken at 16.) It asks before adding the pair
    /// (`platform_wallet_new_identity_takes_classical_dashpay_keys`, or
    /// `NewIdentityKeysFFI::takes_classical_dashpay_keys`) and never infers
    /// it.
    ///
    /// Message: a STABLE JSON detail object,
    /// `{"keyIds":[<u32>,...],"networkVersion":<u32>}` (the key ids of the
    /// pair's keys it found, the network's protocol version).
    ErrorNewIdentityClassicalDashPayKeys = 105,

    /// Maps `PlatformWalletError::IdentityUpdateKeysAlreadyHeld`: an identity
    /// update would add a key the identity already holds, by its key id or
    /// as the same key (its type and data, or its hash). Refused before
    /// anything was signed: not sent, not retryable as it is. The host plans
    /// the addition again from the identity as the network holds it now (for
    /// the key exchange keys, `platform_wallet_key_exchange_keys` again).
    ///
    /// Message: a STABLE JSON detail object,
    /// `{"identityId":"<base58>","keyIds":[<u32>,...]}` (the identity, and
    /// the key ids of the update's proposed keys that conflict with keys it
    /// holds, not necessarily ids it holds).
    ErrorIdentityUpdateKeysAlreadyHeld = 106,

    /// Maps `PlatformWalletError::P2pqkhAddressStorageUnsupported`: the call
    /// derives the wallet's own `P2pqkh` platform addresses, and the host does
    /// not store them
    /// (`PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PLATFORM_P2PQKH_ADDRESSES` is
    /// not attested). From `platform_address_wallet_p2pqkh_addresses_to_derive`
    /// and `platform_address_wallet_derive_p2pqkh_addresses`, refused before
    /// the mnemonic resolver is asked for a seed; nothing was sent. Not
    /// retryable: only a manager created with such storage lifts it.
    ErrorP2pqkhAddressStorageUnsupported = 107,

    /// Maps `PlatformWalletError::InvitationVoucherTooSmall`: Platform refused
    /// a DashPay invitation claim because the voucher does not pay for the
    /// identity it would create. Platform charges nothing for this refusal and
    /// does not consume the voucher. An earlier attempt may have reduced
    /// its balance. The invitee needs a larger invitation. Not retryable,
    /// classed `MaybeSent`, as every refusal a node answers is. The
    /// result carries Platform's consensus error.
    ///
    /// Message: a STABLE JSON detail object —
    /// `{"amountDuffs":<u64>,"requiredDuffs":<u64>}`, Platform's figures.
    /// Swift mirror: `PlatformWalletError.invitationVoucherTooSmall`.
    ErrorInvitationVoucherTooSmall = 109,

    /// The wallet has no durable pending-batch store available: its manager has not configured
    /// shielded support (`platform_wallet_manager_configure_shielded`, which a build without
    /// the `shielded` feature does not have) and no Rust caller attached one. Once configured,
    /// every wallet of the manager has the store, with no shielded binding.
    ErrorPendingBatchStoreUnavailable = 110,
    /// No stored batch matches this wallet, identity and intent.
    ErrorPendingBatchNotFound = 111,
    /// The store could not list the identity's pending batches.
    ErrorPendingBatchLookup = 112,
    /// Proof lookup or nonce reconciliation failed, or the result could not be persisted.
    ErrorPendingBatchResolution = 113,

    /// Maps `PlatformWalletError::AssetLockRegistrationSlotMismatch`: an
    /// identity registration resumed from a tracked registration lock named
    /// another identity slot than the one the lock was built for (its
    /// recorded registration index). A lock pays the registration of the
    /// slot it was built for. From
    /// `platform_wallet_resume_identity_with_existing_asset_lock_signer`,
    /// refused before the lock was relayed or anything was signed: not sent,
    /// not retryable (the same slot meets the same refusal), and the lock
    /// stays tracked. The host resumes the lock with its recorded slot and
    /// the keys the wallet derives there. An invitation lock reclaimed with
    /// `consume_invitation_voucher` registers at any slot and never returns
    /// it. Such a resume returned [`Self::ErrorAssetLockFundingMismatch`]
    /// (25) before, with the same class.
    ///
    /// Message: a STABLE JSON detail object,
    /// `{"outPoint":"<txid>:<vout>","recordedIdentityIndex":<u32>,"requestedIdentityIndex":<u32>}`
    /// (the lock's outpoint as `OutPoint`'s `Display` writes it, the txid in
    /// display order; the slot the lock was built for; the slot asked for).
    ErrorAssetLockRegistrationSlotMismatch = 114,

    /// Maps `PlatformWalletError::IdentityKeysNotDerivedAtSlot`: an identity
    /// registration resumed from a tracked lock was given keys that are not
    /// all the keys this wallet derives from its seed at the lock's identity
    /// slot, for their key ids and types (derived at another slot or key id,
    /// of a type the wallet does not derive, or not from this wallet's seed).
    /// From `platform_wallet_resume_identity_with_existing_asset_lock_signer`,
    /// which reads the seed through `core_signer_handle`'s resolver for this
    /// check before submitting. Refused before the lock was relayed or
    /// anything was signed, so a funded lock never registers the keys of
    /// another slot. Not retryable: the same keys meet the same refusal. The
    /// class is the lock's: `LockHeld`, with the lock in `held_asset_lock`,
    /// while a resume can still take it on, `NotSent` otherwise. The host
    /// derives the keys at the lock's slot again (for one,
    /// `platform_wallet_derive_and_persist_new_identity_keys` at that index)
    /// and resumes the lock with them; it never funds a new one.
    ///
    /// Message: a STABLE JSON detail object,
    /// `{"outPoint":"<txid>:<vout>","identityIndex":<u32>,"keyIds":[<u32>,...]}`
    /// (the lock's outpoint as `OutPoint`'s `Display` writes it, the txid in
    /// display order; the lock's slot; the key ids of the keys that are not
    /// derived there, in the order given).
    ErrorIdentityKeysNotDerivedAtSlot = 115,

    /// Maps `PlatformWalletError::AddressFeeAboveLimit`: a transfer or
    /// withdrawal from Platform addresses given a fee limit (the fee the user
    /// approved) would keep more for its fee. From the
    /// `..._within_fee_limit_...` exports, refused before anything was signed;
    /// nothing was sent. The host shows the fee and, once the user accepts
    /// it, sends again with that fee as the limit.
    ///
    /// Message: a STABLE JSON detail object —
    /// `{"feeCredits":<u64>,"maxFeeCredits":<u64>}` (the fee the spend would
    /// keep, the limit it was given). Swift mirror:
    /// `PlatformWalletError.addressFeeAboveLimit`.
    ErrorAddressFeeAboveLimit = 116,

    /// Maps `PlatformWalletError::NewIdentityKeysRefused`: Platform's rules
    /// for the keys of a new identity, at the protocol version the network
    /// runs, refuse the keys given (a key type the network does not admit
    /// yet, or a key structure its check refuses). A fresh create is refused
    /// before anything was funded or sent: not sent, nothing was charged. A
    /// create whose asset lock was already funded (a resumed lock, or one
    /// whose wait for its proof crossed a protocol upgrade) is refused by the
    /// check made again before submitting, and reports the lock's class
    /// instead: `LockHeld` with the lock while it can still fund a
    /// registration. The host reads `payment_delivery` and resumes that lock
    /// with another set of keys instead of funding a new one. Not retryable:
    /// the same keys meet the same refusal. The
    /// counterpart of `DashSDKErrorCode::IdentityCreateKeysRefused` (12) in
    /// `rs-sdk-ffi`; it was `ErrorUnknown` (99) before.
    ///
    /// Message: text naming the network's protocol version and Platform's
    /// reason. It is not a stable format.
    ErrorNewIdentityKeysRefused = 117,

    /// Maps `PlatformWalletError::DocumentTypeClosedToNewDocuments`: the data
    /// contract the network holds closes the document type to new documents
    /// (`creationRestrictionMode` "no creation allowed"), so the wallet
    /// refused the create before anything was signed, paid or sent: not sent,
    /// nothing was charged. It comes from the sends and accepts of a public
    /// contact request (the network would charge for refusing that one,
    /// consensus error 10416) and of a version 1 private contact request,
    /// where the network's DashPay closes `contactRequest` or
    /// `privateContactRequest` this way. DashPay keeps both open at protocol
    /// version 16; a later version is expected to close them once Core pays
    /// post-quantum addresses. Not retryable: the same send meets the same
    /// refusal for as long as the contract closes the type. It was a network
    /// refusal, reported as unconfirmed or under a general code, before.
    ///
    /// Message: text naming the document type and the contract. It is not a
    /// stable format. Swift mirror:
    /// `PlatformWalletError.documentTypeClosedToNewDocuments`.
    ErrorDocumentTypeClosedToNewDocuments = 118,

    /// Maps `PlatformWalletError::IdentityKeysUpdateRefused`: Platform's rules
    /// for an identity's keys, at the protocol version the network runs,
    /// refuse a key an identity update adds or the limits a key limits update
    /// would leave a key with: a key type that may no longer be added (an
    /// `ECDSA_HASH160` key from protocol version 16, consensus error 10541),
    /// a MASTER key of a type that may not be one (10543), or a temporary classical key with a total budget or an expiry beyond
    /// what such a key may carry (10542, and 40223, which the network charges
    /// for). Refused before anything was signed or sent: not sent, nothing
    /// was charged. Not retryable as it is: the host changes the key or the
    /// limits; an expiry refused for the age of the last proved block time
    /// passes once the identity is refreshed. The counterpart of
    /// `ErrorNewIdentityKeysRefused` (117) for an identity that exists. The
    /// key limits refusals were `ErrorInvalidIdentityData`, classed
    /// `MaybeSent`, before.
    ///
    /// Message: text naming the key and the reason. It is not a stable
    /// format. Swift mirror: `PlatformWalletError.identityKeysUpdateRefused`.
    ErrorIdentityKeysUpdateRefused = 119,

    /// Maps `PlatformWalletError::KeyExchangeNoShieldedFunds`: the shielded
    /// account that would pay for a key exchange has no spendable notes, as
    /// of a note scan completed in this process. Refused before anything was
    /// sealed, signed or sent. Not retryable as it is: the host waits for
    /// pending spends to settle or shields funds into the account.
    ///
    /// Message: text naming the account. It is not a stable format. Swift
    /// mirror: `PlatformWalletError.keyExchangeNoShieldedFunds`.
    ErrorKeyExchangeNoShieldedFunds = 120,

    /// Maps `PlatformWalletError::KeyExchangeShieldedBalanceNotKnown`: the
    /// account that would pay for a key exchange shows no notes, and no
    /// shielded scan has completed since the process started, so the wallet
    /// cannot say it is empty. Refused before anything was sealed, signed or
    /// sent. Retryable once the host has run the shielded sync; the same
    /// account then gives `ErrorKeyExchangeNoShieldedFunds` (120) when it is
    /// empty.
    ///
    /// Message: text naming the account. It is not a stable format. Swift
    /// mirror: `PlatformWalletError.keyExchangeShieldedBalanceNotKnown`.
    ErrorKeyExchangeShieldedBalanceNotKnown = 121,

    /// Maps `PlatformWalletError::KeyExchangeSigningKeyMissing`: the wallet's
    /// identity that would write a key exchange holds no key that signs one.
    /// Refused before anything was sealed or sent. Not retryable as it is:
    /// the host adds the keys with an identity update first
    /// (`platform_wallet_key_exchange_keys`). An identity that holds such a
    /// key the wallet's seed does not derive
    /// (`KeyExchangeSigningKeyNotHeld`) is not this code: adding a key does
    /// not lift it. Signing from the wallet that holds the key does, or
    /// disabling that key with an identity update. It keeps `ErrorUnknown`.
    ///
    /// Message: text naming the identity. It is not a stable format. Swift
    /// mirror: `PlatformWalletError.keyExchangeSigningKeyMissing`.
    ErrorKeyExchangeSigningKeyMissing = 122,

    /// Maps `PlatformWalletError::KeyExchangeRecipientKeyMissing` and
    /// `KeyExchangeRecipientNotFound`: the recipient is proved to hold no key
    /// a key exchange can be written to, or proved not to exist. Refused
    /// before anything was sealed or sent. Not retryable: nobody can write
    /// an exchange to that identity until it adds such a key.
    ///
    /// Message: text naming the recipient and which of the two it is. It is
    /// not a stable format. Swift mirror:
    /// `PlatformWalletError.keyExchangeRecipientUnavailable`.
    ErrorKeyExchangeRecipientUnavailable = 123,

    /// Maps `PlatformWalletError::KeyExchangePending`: an earlier key
    /// exchange between the same two identities was paid for and its payment
    /// is unconfirmed, so it may still be appended. Nothing was sealed or
    /// sent by this call. Not retryable until that payment settles, which
    /// the wallet's shielded sync does; a key exchange sync then reads the
    /// exchange, if it was appended. A host shows the pair as pending.
    ///
    /// Message: text naming the recipient. It is not a stable format. Swift
    /// mirror: `PlatformWalletError.keyExchangePending`.
    ErrorKeyExchangePending = 124,

    /// Maps `PlatformWalletError::KeyExchangeAlreadyEstablished`: the wallet
    /// already keeps a key exchange with the counterparty that still takes
    /// new documents. Refused before anything was sealed or sent. Not
    /// retryable: the host uses the exchange it has
    /// (`platform_wallet_get_key_exchanges` lists it).
    ///
    /// Message: text naming the counterparty. It is not a stable format.
    /// Swift mirror: `PlatformWalletError.keyExchangeAlreadyEstablished`.
    ErrorKeyExchangeAlreadyEstablished = 125,

    /// A key exchange was not written because what the wallet read to decide
    /// it was not settled: its reading of the buckets is not at their end
    /// (`KeyExchangeScanBehind`), an identity or the ECDSA P-384 switch was
    /// proved at too old a block (`KeyExchangeProofStale`,
    /// `KeyExchangeSigningCutOffStale`), the switch refresh failed
    /// (`KeyExchangeSigningCutOffRefreshFailed`), either key became unusable while
    /// the entry was signed (`KeyExchangeKeyNoLongerInForce`), or the read of
    /// the recipient's keys found none and does not prove there is none
    /// (`KeyExchangeRecipientKeysUnsettled`). Never a verdict on either
    /// identity. Refused before anything was paid or sent. `retryable` says
    /// whether the same call may be run again: it is true for all but a
    /// recipient with more keys than the wallet reads.
    ///
    /// Message: text naming what was not settled. It is not a stable format.
    /// Swift mirror: `PlatformWalletError.keyExchangeReadNotSettled`.
    ErrorKeyExchangeReadNotSettled = 126,

    /// Maps `PlatformWalletError::KeyExchangeSigningTurnedOff`: the network
    /// turned ECDSA P-384 off, and every reader refuses a key exchange
    /// appended from then on. Refused before anything was paid or sent.
    /// Not retryable: off is latched, and no exchange can be written in this
    /// entry format.
    ///
    /// Message: text naming the time it was turned off. It is not a stable
    /// format. Swift mirror: `PlatformWalletError.keyExchangeSigningTurnedOff`.
    ErrorKeyExchangeSigningTurnedOff = 127,

    /// Maps `PlatformWalletError::KeyExchangeRequestsUsedUp`: the identity has
    /// sent this contact as many contact requests through a key exchange as
    /// the version in an account reference can number, so no further one can
    /// be sent. Refused before anything was signed, paid or sent. Not
    /// retryable: the same send meets the same refusal. The requests sent
    /// before stay as they are, and the contact with them.
    ///
    /// Message: text naming the two identities. It is not a stable format.
    /// Swift mirror: `PlatformWalletError.keyExchangeRequestsUsedUp`.
    ErrorKeyExchangeRequestsUsedUp = 128,
    /// Maps `PlatformWalletError::ContactInfoNotFullyReadable`: saving a contact's nickname,
    /// note or hidden flag found the contact's `contactInfo` document on Platform written in a
    /// form this wallet cannot read in full (a newer format version, fields that do not parse,
    /// or data it does not understand), so it left the document as it is rather than lose that
    /// data. Nothing was sent and the local copy was not changed; it is not retryable as it is.
    ///
    /// Message: text naming the contact and the reason. It is not a stable format.
    /// Swift mirror: `PlatformWalletError.contactInfoNotFullyReadable`.
    ErrorContactInfoNotFullyReadable = 129,
    /// Maps `PlatformWalletError::ShieldedBalanceHeld`: the account's free shielded notes do not
    /// cover the payment, and others are held by a payment that is not settled yet (one in
    /// progress, or one that may have been sent and is sent again by later syncs). The held
    /// amount is not gone. Nothing was reserved or sent. Not retryable as it is: a shielded sync
    /// settles the earlier payment, which then spends its notes or frees them. Never offer to
    /// give up on that payment or to pay it again from other notes.
    ///
    /// The amount held is `reserved_credits` of the account in the shielded balance
    /// ([`ShieldedBalanceAccountFFI`](crate::shielded_types::ShieldedBalanceAccountFFI)).
    /// Message: text with the available, required and held credits. It is not a stable format.
    /// Swift mirror: `PlatformWalletError.shieldedBalanceHeld`.
    ErrorShieldedBalanceHeld = 130,

    /// Maps `PlatformWalletError::PublicContactRequestAlreadyDelivered`: a private contact
    /// request was asked for while a public one to the same identity had no proved outcome, and
    /// the wallet's read proved the public one on Platform. The wallet recorded it as sent, and
    /// signed and paid for nothing: the two identities are linked on chain already, which a
    /// private request cannot undo. Not retryable as it is. A host says that the public request
    /// was delivered and lets the user choose whether to send a private one too, with
    /// `CONTACT_REQUEST_INTENT_AGAIN`.
    ///
    /// Message: the wallet error's text, naming the recipient. It is not a stable format.
    /// Swift mirror: `PlatformWalletError.publicContactRequestAlreadyDelivered`.
    ErrorPublicContactRequestAlreadyDelivered = 131,

    /// Maps `PlatformWalletError::UnfinishedAssetLocks`: a new payment from
    /// Core was refused because earlier asset locks of the wallet for the same
    /// purpose are unfinished: any registration lock for the registration of an
    /// identity, the locks that pay the same identity for a top-up, and for a
    /// payment to someone else's Platform addresses the locks built to pay one
    /// of them. A new lock beside one that may still execute
    /// can pay twice. Refused before anything was built, signed or sent; not
    /// retryable as it is.
    ///
    /// For a payment to an address the class is always `NotSent`. So it is for
    /// a registration, and the slot the call
    /// named is free again: a new attempt provisions a slot first and uses the
    /// index it gets, which can be the same number. For a top-up it is
    /// `LockHeld`, with the first lock a resume pays the same identity with in
    /// `held_asset_lock`, or `NotSent` when none of them is known to be
    /// resumable.
    ///
    /// `platform_wallet_unfinished_asset_locks` lists every lock of an identity
    /// named here, with what takes it further. A lock that pays an address is
    /// found by its outpoint among the tracked locks, with who it pays. The
    /// host shows them and lets the user resume one, or pay with a new lock
    /// after a warning that both may be paid: it then passes each lock to
    /// `platform_wallet_acknowledge_unfinished_asset_lock` and calls again,
    /// unless a lock turns out to be used (24): see there. That call is a new
    /// payment. It is refused again for a lock that became unfinished
    /// meanwhile. An earlier lock the check finds used refuses the call once
    /// with [`Self::ErrorAssetLockAlreadyConsumed`] (24) instead.
    ///
    /// Below protocol version 16 no check can find out whether a lock was used.
    /// There a lock that pays someone else's address or identity refuses a new
    /// payment until it is resumed, and no longer once a resume returned 24 and
    /// the wallet kept that answer. It keeps it only when the ChainLock of the
    /// lock's transaction arrives within minutes, and only until the wallet is
    /// loaded again. Otherwise the lock refuses after a 24 as well: resume it
    /// again, or acknowledge it.
    ///
    /// Returned by `platform_wallet_register_identity_with_funding_signer`,
    /// `platform_wallet_top_up_identity_with_funding_signer`,
    /// `platform_wallet_top_up_external_identity_with_funding_signer` and the
    /// `platform_address_wallet_fund_from_asset_lock_external_signer` family. A
    /// resume never returns it.
    ///
    /// Message: a STABLE JSON detail object,
    /// `{"outPoints":["<txid>:<vout>",...]}` (every blocking lock, in the
    /// order of the list, as `OutPoint`'s `Display` writes it, the txid in
    /// display order). Swift mirror: `PlatformWalletError.unfinishedAssetLocks`.
    ErrorUnfinishedAssetLocks = 132,

    /// Maps `PlatformWalletError::ShieldedTransferUnresolved`: a shielded
    /// transfer, or a payment into the pool for the recipient of one, was
    /// refused before anything was selected, built or sent. An earlier
    /// shielded transfer from this wallet is not settled: it is being sent, or
    /// it may have been sent and its outcome is not known, or a saved shielded
    /// spend of the wallet does not read. This call sent nothing
    /// (`payment_delivery` is `NotSent`), and the same call is refused again
    /// until the earlier transfer settles.
    ///
    /// The hold is the wallet's own, read from the records it saved before
    /// sending: `platform_wallet_manager_shielded_transfer_hold` lists what
    /// holds the wallet, and a host keeps no record of its own. It ends when a
    /// shielded sync sees the earlier transfer executed or proves that it can
    /// never execute, or when the user releases it
    /// (`platform_wallet_manager_release_shielded_transfer_hold`). Not the "may
    /// have left the wallet" code
    /// ([`Self::ErrorShieldedSpendUnconfirmed`], 18): that one is what the
    /// earlier transfer returned.
    ///
    /// Returned by `platform_wallet_manager_shielded_transfer` and
    /// `..._with_plan` (whoever they pay), and, only when they pay the address
    /// an unsettled transfer pays, by
    /// `platform_wallet_manager_shielded_shield_to_recipient`,
    /// `platform_wallet_manager_shielded_shield_from_identity_to_recipient` and
    /// `platform_wallet_manager_shielded_fund_from_asset_lock`, with their
    /// `_with_wait_result` forms.
    ErrorShieldedTransferUnresolved = 133,

    /// Maps `PlatformWalletError::EarlierOperationUnattributed`: an earlier
    /// request for this same operation, whose outcome was not known, was
    /// closed by this call with nothing to show whether it executed. It may
    /// have. Nothing new was signed or sent: not sent, and not retryable as it
    /// is, because the user first checks the balance. The refusal is made
    /// once: the same request made again is a new operation and goes ahead.
    ///
    /// Unlike [`Self::ErrorEarlierOperationExecuted`] (102), nothing proves
    /// that the earlier request went through.
    ///
    /// Message: the wallet error's text, which says what to check. It names
    /// the earlier operation, but it is not a stable format. Swift mirror:
    /// `PlatformWalletError.earlierOperationUnattributed`.
    ErrorEarlierOperationUnattributed = 134,
}

/// Whether a failed payment may have left the wallet, carried on every
/// [`PlatformWalletFFIResult`] as `payment_delivery`. Mirror of
/// [`PaymentDelivery`], plus [`Self::None`] for a successful result and
/// [`Self::Unknown`] for a failure no wallet error classified; the outpoint
/// of [`PaymentDelivery::LockHeld`] rides the result's `held_asset_lock`.
///
/// The class is only ever the wallet error's own
/// ([`PlatformWalletError::payment_delivery`]): this crate copies it and never
/// derives one from a result code.
///
/// Hosts decide "retry", "wait" or "resume" from this, never from lists of
/// result codes: `NotSent` is about this attempt alone (an earlier payment it
/// was refused for may still have to settle; `retryable` says whether the call
/// may be run again), `MaybeSent` waits for sync and
/// never offers a second payment, `LockHeld` resumes the held asset lock and
/// never pays again.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformWalletFFIPaymentDelivery {
    /// The result is a success.
    None = 0,
    /// Nothing was dispatched, or the wallet proved the payment can never
    /// execute and paid nothing (a proof that leaves a payment possible, as
    /// for code 91, is `MaybeSent`). An earlier payment this one was refused for may still have to
    /// settle. Whether the same call may be run again is `retryable`.
    NotSent = 1,
    /// The payment may have left the wallet, and may execute or already has.
    MaybeSent = 2,
    /// The payment holds the tracked asset lock in `held_asset_lock`: it may
    /// be on the network and its funds left the spendable balance. Resume
    /// it; never fund a new one.
    LockHeld = 3,
    /// A failure no wallet error classified: refused at the FFI boundary (a
    /// null pointer, an invalid handle, an argument that does not parse) or
    /// reported by an export that carries no wallet error. It says nothing
    /// about whether a payment left the wallet, so it never invites a second
    /// one. An export that says so reports a refusal of its own as
    /// [`Self::NotSent`] instead: it is made before the wallet is asked to pay.
    Unknown = 4,
}

impl From<PaymentDelivery> for PlatformWalletFFIPaymentDelivery {
    fn from(delivery: PaymentDelivery) -> Self {
        match delivery {
            PaymentDelivery::NotSent => Self::NotSent,
            PaymentDelivery::MaybeSent => Self::MaybeSent,
            PaymentDelivery::LockHeld(_) => Self::LockHeld,
        }
    }
}

/// Which family a consensus rejection belongs to, paired with the numeric
/// `consensus_code` on [`PlatformWalletFFIResult`].
///
/// rs-dpp groups consensus errors by the ten-thousands digit of their code
/// (`packages/rs-dpp/src/errors/consensus/codes.rs`): basic 1xxxx, signature
/// 2xxxx, fee 3xxxx, state 4xxxx. The kind is handed over as its own value so
/// a host branches on it instead of re-deriving the grouping from the number.
///
/// [`Self::None`] is the only value a result carries when `consensus_code` is
/// 0, and it covers both "the failure was not a consensus rejection" and the
/// `ConsensusError::DefaultError` placeholder, which names no rejection a host
/// could act on.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformWalletFFIConsensusErrorKind {
    None = 0,
    Basic = 1,
    Signature = 2,
    Fee = 3,
    State = 4,
}

impl PlatformWalletFFIConsensusErrorKind {
    /// The kind of `error`, or [`Self::None`] for a variant that carries no
    /// actionable rejection. The wildcard arm also absorbs
    /// `ConsensusError::TestConsensusError`, which exists only in dpp's own
    /// `cfg(test)` builds.
    fn of(error: &ConsensusError) -> Self {
        match error {
            ConsensusError::BasicError(_) => Self::Basic,
            ConsensusError::SignatureError(_) => Self::Signature,
            ConsensusError::FeeError(_) => Self::Fee,
            ConsensusError::StateError(_) => Self::State,
            _ => Self::None,
        }
    }
}

/// Must be freed with ['platform_wallet_ffi_result_free']
///
/// `code` and `message` are the stable pair every host has always read.
/// `consensus_code` / `consensus_kind` describe Platform's own rejection when
/// the failure was one: the rs-dpp consensus code (10000 and up) and its
/// family, or `0` / [`PlatformWalletFFIConsensusErrorKind::None`] when the
/// failure came from anywhere else. They let a host branch on a rejection it
/// would otherwise have to recognize by its rendered text.
///
/// `payment_delivery` and `held_asset_lock` say whether a failed payment may
/// have left the wallet and, when it holds a tracked asset lock, which one.
///
/// **ABI:** the struct is returned by value from every export, so each field
/// added to it changes its size and layout: a C ABI break. A host binary built
/// against an older header misreads every result of a newer library (and the
/// reverse), so hosts rebuild against the new header together with the
/// library, never one without the other. Swift gets the header inside the
/// xcframework and Kotlin links this crate as an rlib of
/// `rs-unified-sdk-jni`, so both ship in lockstep with the library they were
/// built from. Consensus rejections carry their typed fields in
/// `consensus_detail`. Result codes that document a JSON payload still
/// carry it in `message`.
#[repr(C)]
#[derive(Debug)]
pub struct PlatformWalletFFIResult {
    pub code: PlatformWalletFFIResultCode,
    pub message: *mut c_char,
    /// The rs-dpp consensus error code Platform rejected the operation with,
    /// or 0 when the failure was not a consensus rejection. Real codes start
    /// at 10000, so 0 is unambiguous. It is the reason, not the outcome: a
    /// payment one node refused as it was sent carries the code and is still
    /// `MaybeSent` in `payment_delivery`.
    pub consensus_code: u32,
    /// The family `consensus_code` belongs to, or
    /// [`PlatformWalletFFIConsensusErrorKind::None`] when there is no code.
    pub consensus_kind: PlatformWalletFFIConsensusErrorKind,
    /// Whether the failed payment may have left the wallet:
    /// [`PlatformWalletFFIPaymentDelivery::None`] on success, otherwise the
    /// class of the wallet error behind the failure, or
    /// [`PlatformWalletFFIPaymentDelivery::Unknown`] when no wallet error is
    /// behind it.
    ///
    /// Added after `consensus_kind`: a C ABI break (see the struct docs), so
    /// hosts rebuild against the header that has it, together with the
    /// library.
    pub payment_delivery: PlatformWalletFFIPaymentDelivery,
    /// The tracked asset lock the failed payment holds, when
    /// `payment_delivery` is [`PlatformWalletFFIPaymentDelivery::LockHeld`]:
    /// resume it (it is the outpoint the resume entry points take, raw txid
    /// in wire order), never fund a new one. All zero for every other
    /// `payment_delivery`; read it only under `LockHeld`.
    ///
    /// Added with `payment_delivery`, the same C ABI break.
    pub held_asset_lock: OutPointFFI,
    /// Whether the host may run the failed operation again, as the wallet
    /// error behind the failure decided it
    /// ([`PlatformWalletError::is_retryable`]): never when the payment may
    /// have left the wallet, and never when it holds `held_asset_lock`
    /// (running it again would fund a second payment; the payment goes on by
    /// resuming that lock, read from `payment_delivery`). `false` on success
    /// and when no
    /// wallet error is behind the failure. Hosts read it; they never derive
    /// it from the code or from `payment_delivery`.
    ///
    /// Added after `held_asset_lock`: the same kind of C ABI break.
    pub retryable: bool,
    /// Whether hosts show this failure as Platform's refusal: Platform's consensus rules refused
    /// it (`consensus_code` says which) and `payment_delivery` is
    /// [`PlatformWalletFFIPaymentDelivery::MaybeSent`]. The delivery and every hold that goes with
    /// it stay: nothing proves the signed transition never reached the network (a node's refusal
    /// as it was sent is its word only; a refusal Platform made in a block was proved and paid).
    /// Show "Platform refused this" with the code, and ask the user to check before trying again.
    /// Rust decides it (`platform_wallet::is_platform_refusal`); hosts read it and never derive it.
    /// `false` on success and for every other failure.
    ///
    /// Added after `retryable`: the same kind of C ABI break.
    pub platform_refusal: bool,
    /// Typed refusal fields as a JSON object with a type tag, or null.
    /// Owned and freed by this result. Never free it separately. Copies
    /// borrow it until the original is freed.
    consensus_detail: *mut c_char,
}

/// The `held_asset_lock` of a result that holds none.
const NO_HELD_ASSET_LOCK: OutPointFFI = OutPointFFI {
    txid: [0; 32],
    vout: 0,
};

impl Drop for PlatformWalletFFIResult {
    fn drop(&mut self) {
        self.free_strings();
    }
}

impl PlatformWalletFFIResult {
    /// Typed fields borrowed until the result is freed or stamped again.
    pub fn consensus_detail(&self) -> Option<&CStr> {
        // SAFETY: only this owner sets the pointer, from CString::into_raw.
        (!self.consensus_detail.is_null()).then(|| unsafe { CStr::from_ptr(self.consensus_detail) })
    }

    fn clear_consensus_detail(&mut self) {
        if !self.consensus_detail.is_null() {
            // SAFETY: the result owns this allocation exclusively.
            unsafe { drop(CString::from_raw(self.consensus_detail)) };
            self.consensus_detail = std::ptr::null_mut();
        }
    }

    fn free_strings(&mut self) {
        if !self.message.is_null() {
            // SAFETY: the result owns the message until this pointer is cleared.
            unsafe { drop(CString::from_raw(self.message)) };
            self.message = std::ptr::null_mut();
        }
        self.clear_consensus_detail();
    }

    pub const fn ok() -> Self {
        Self {
            code: PlatformWalletFFIResultCode::Success,
            message: std::ptr::null_mut(),
            consensus_code: 0,
            consensus_kind: PlatformWalletFFIConsensusErrorKind::None,
            payment_delivery: PlatformWalletFFIPaymentDelivery::None,
            held_asset_lock: NO_HELD_ASSET_LOCK,
            retryable: false,
            platform_refusal: false,
            consensus_detail: std::ptr::null_mut(),
        }
    }

    pub fn err(code: PlatformWalletFFIResultCode, message: impl Into<String>) -> Self {
        let msg = message.into();
        let c_msg = CString::new(msg).unwrap_or_else(|_| CString::new("<invalid UTF-8>").unwrap());
        Self {
            code,
            message: c_msg.into_raw(),
            consensus_code: 0,
            consensus_kind: PlatformWalletFFIConsensusErrorKind::None,
            payment_delivery: PlatformWalletFFIPaymentDelivery::Unknown,
            held_asset_lock: NO_HELD_ASSET_LOCK,
            retryable: false,
            platform_refusal: false,
            consensus_detail: std::ptr::null_mut(),
        }
    }

    /// Platform's own verdict, for the variants that still hold the SDK
    /// error it arrived in (`Sdk`, `TokenOperationFailed`, and
    /// `InvitationKeysAlreadyRegistered` refused after the broadcast). It
    /// rides alongside the code already chosen rather than replacing it, so a
    /// host that branches on a dedicated code keeps seeing exactly what it
    /// saw before and one that wants the rejection itself no longer has to
    /// recognize it by its rendered text.
    fn with_consensus_of(self, error: &PlatformWalletError) -> Self {
        match error.consensus_error() {
            Some(consensus_error) => self.with_consensus_error(consensus_error),
            None => self,
        }
    }

    /// Stamp Platform's own rejection onto an already-built result.
    ///
    /// Leaves `code` and `message` alone: the numeric result code is the host
    /// ABI and must keep meaning what it did, so the consensus verdict is
    /// added beside it rather than in place of it. A `ConsensusError` with no
    /// actionable family (see [`PlatformWalletFFIConsensusErrorKind::of`])
    /// leaves the result untouched, so `consensus_code == 0` always means
    /// "no rejection to branch on".
    ///
    /// Stamped after the payment class (as a shielded spend's refusal is),
    /// the verdict updates `platform_refusal` too, so the two stamps may
    /// come in either order.
    pub(crate) fn with_consensus_error(mut self, error: &ConsensusError) -> Self {
        let kind = PlatformWalletFFIConsensusErrorKind::of(error);
        if kind != PlatformWalletFFIConsensusErrorKind::None {
            self.consensus_code = error.code();
            self.consensus_kind = kind;
            self.clear_consensus_detail();
            if let Some(detail) = consensus_error_detail_c_string(error) {
                self.consensus_detail = detail.into_raw();
            }
        }
        self.refresh_platform_refusal();
        self
    }

    /// The wallet's payment class this result carries, or `None` before one
    /// is stamped (success, or a failure no wallet error classified).
    fn stamped_delivery(&self) -> Option<PaymentDelivery> {
        match self.payment_delivery {
            PlatformWalletFFIPaymentDelivery::NotSent => Some(PaymentDelivery::NotSent),
            PlatformWalletFFIPaymentDelivery::MaybeSent => Some(PaymentDelivery::MaybeSent),
            PlatformWalletFFIPaymentDelivery::LockHeld => Some(PaymentDelivery::LockHeld(
                dashcore::OutPoint::from(&self.held_asset_lock),
            )),
            PlatformWalletFFIPaymentDelivery::None | PlatformWalletFFIPaymentDelivery::Unknown => {
                None
            }
        }
    }

    /// Set `platform_refusal` by the wallet's rule
    /// ([`platform_wallet::is_platform_refusal`]) from the class and the
    /// consensus verdict this result carries now.
    fn refresh_platform_refusal(&mut self) {
        self.platform_refusal = self.stamped_delivery().is_some_and(|delivery| {
            platform_wallet::is_platform_refusal(delivery, self.consensus_code != 0)
        });
    }

    /// Stamp the payment class of the wallet error behind an already-built
    /// result (see [`payment_class`]): its delivery, the asset lock it holds
    /// when that is [`PaymentDelivery::LockHeld`], whether a retry is
    /// allowed, and whether hosts show it as Platform's refusal
    /// ([`platform_wallet::is_platform_refusal`] of the delivery and the
    /// consensus verdict stamped so far; a verdict stamped later updates
    /// it). Leaves `code` and `message` alone, like
    /// [`Self::with_consensus_error`].
    pub(crate) fn with_payment_class(
        mut self,
        (delivery, retryable): (PaymentDelivery, bool),
    ) -> Self {
        self.payment_delivery = delivery.into();
        self.retryable = retryable;
        self.held_asset_lock = match delivery {
            PaymentDelivery::LockHeld(out_point) => OutPointFFI::from(&out_point),
            PaymentDelivery::NotSent | PaymentDelivery::MaybeSent => NO_HELD_ASSET_LOCK,
        };
        self.refresh_platform_refusal();
        self
    }

    /// Fold `error` into `code` with `message`, keeping the error's own
    /// consensus verdict and payment class (delivery, held asset lock, retry,
    /// Platform refusal). For the arms that
    /// report a payment's failure under a code of their own choosing, such as
    /// the shared `ErrorWalletOperation`.
    pub(crate) fn err_from_wallet_error(
        code: PlatformWalletFFIResultCode,
        message: impl Into<String>,
        error: &PlatformWalletError,
    ) -> Self {
        Self::err(code, message)
            .with_consensus_of(error)
            .with_payment_class(payment_class(error))
    }

    /// `code` and `message` for a payment whose wallet call succeeded but
    /// whose result could not be handed back (a txid or link that would not
    /// marshal), carrying the wallet's class for that failure
    /// ([`handback_failure_payment_class`]): `MaybeSent`, never retryable.
    pub fn handback_failure(code: PlatformWalletFFIResultCode, message: impl Into<String>) -> Self {
        Self::err(code, message).with_payment_class(handback_failure_payment_class())
    }

    /// This refusal of a new payment, made before the wallet was asked to make it, with the
    /// wallet's class for it ([`refused_before_submission_payment_class`]): `NotSent`, not retryable.
    /// `code` and `message` stay.
    pub(crate) fn refused_before_submission(self) -> Self {
        self.with_payment_class(refused_before_submission_payment_class())
    }

    /// This refusal of a new payment whose signing material could not be had, with the wallet's
    /// class for `failure` ([`signing_material_failure_payment_class`]). `code` and `message` stay.
    #[cfg(feature = "shielded")]
    pub(crate) fn without_signing_material(self, failure: SigningMaterialFailure) -> Self {
        self.with_payment_class(signing_material_failure_payment_class(failure))
    }

    /// Preserve the wallet's recovery class when a boundary rejects the request
    /// before it can call the wallet.
    pub fn pending_batch_recovery_failure(
        code: PlatformWalletFFIResultCode,
        message: impl Into<String>,
    ) -> Self {
        Self::err(code, message).with_payment_class(pending_batch_recovery_failure_payment_class())
    }

    /// A `Success`-coded result that still carries an advisory `message`.
    ///
    /// Used by non-error outcomes that want to convey a human-readable
    /// explanation alongside an out-parameter — e.g. the withdrawal preflight's
    /// "can't fund" case, where `can_withdraw = false` is the authoritative
    /// signal and the message is the planner's typed reason. The `Success` code
    /// keeps it off the error path (`.check()` on language bindings only
    /// inspects the code); the message is freed like any other via
    /// [`platform_wallet_ffi_result_free`] / `Drop`.
    pub fn success_with_message(message: impl Into<String>) -> Self {
        let msg = message.into();
        let c_msg = CString::new(msg).unwrap_or_else(|_| CString::new("<invalid UTF-8>").unwrap());
        Self {
            code: PlatformWalletFFIResultCode::Success,
            message: c_msg.into_raw(),
            consensus_code: 0,
            consensus_kind: PlatformWalletFFIConsensusErrorKind::None,
            payment_delivery: PlatformWalletFFIPaymentDelivery::None,
            held_asset_lock: NO_HELD_ASSET_LOCK,
            retryable: false,
            platform_refusal: false,
            consensus_detail: std::ptr::null_mut(),
        }
    }
}

/// `result` of handing back the output of a paid call that already
/// succeeded (encoding its JSON, copying it into a C string): its failure is
/// a handback failure ([`PlatformWalletFFIResult::handback_failure`],
/// `MaybeSent`, not retryable) under `code`, never an unclassified error that
/// would read as a refusal before any payment.
pub(crate) fn paid_output<T, E: Display>(
    result: Result<T, E>,
    code: PlatformWalletFFIResultCode,
    what: &str,
) -> Result<T, PlatformWalletFFIResult> {
    result.map_err(|e| PlatformWalletFFIResult::handback_failure(code, format!("{what}: {e}")))
}

/// `text`, the output of a paid call that already succeeded, as an owned C
/// string for the caller ([`paid_output`] for an interior NUL).
pub(crate) fn paid_output_c_string(
    text: String,
    what: &str,
) -> Result<*mut c_char, PlatformWalletFFIResult> {
    paid_output(
        CString::new(text),
        PlatformWalletFFIResultCode::ErrorUtf8Conversion,
        what,
    )
    .map(CString::into_raw)
}

/// The result for a failure a host detects after this crate reported a paid
/// call as succeeded: the call handed back no output, or an output the host
/// cannot read. It carries `ErrorDeserialization`, `message` and the
/// wallet's class for a failed handback
/// ([`PlatformWalletFFIResult::handback_failure`]), so the host reports the
/// same class as a handback failure detected in Rust and never chooses one
/// itself. The code is fixed: a host-chosen code could be `Success`, which
/// would erase the failure, or a value outside the enum. A NULL `message`
/// gives an empty message. The caller frees the result with
/// [`platform_wallet_ffi_result_free`].
///
/// # Safety
/// `message` must be NULL or point to a NUL-terminated C string valid for
/// the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_ffi_handback_failure(
    message: *const c_char,
) -> PlatformWalletFFIResult {
    let message = if message.is_null() {
        String::new()
    } else {
        CStr::from_ptr(message).to_string_lossy().into_owned()
    };
    PlatformWalletFFIResult::handback_failure(
        PlatformWalletFFIResultCode::ErrorDeserialization,
        message,
    )
}

/// Free the Rust-owned strings in this result. Both pointers are cleared,
/// so a second call or a subsequent drop is a no-op.
///
/// # Safety
/// `result` must point to a valid `PlatformWalletFFIResult`
/// produced by this crate. Mutates the struct through the pointer.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_ffi_result_free(result: *mut PlatformWalletFFIResult) {
    if result.is_null() {
        return;
    }
    (*result).free_strings();
}

impl<T> From<Option<T>> for PlatformWalletFFIResult {
    fn from(value: Option<T>) -> Self {
        match value {
            Some(_) => Self::ok(),
            None => Self::err(
                PlatformWalletFFIResultCode::NotFound,
                format!("requested {} not found", std::any::type_name::<T>()),
            ),
        }
    }
}

/// The value-carrying rejections (the DPNS-marketplace trio and the
/// invitation claim's identity outcomes), rendered as `(code, JSON detail)`
/// instead of `(code, Display)`.
///
/// `PlatformWalletFFIResult` has no per-error value fields, so a
/// host that needs the *values* — not prose naming them — can only get
/// them through the message. These therefore put a stable JSON
/// object there; the exact shape is documented on each
/// [`PlatformWalletFFIResultCode`] variant and parsed back by the Swift
/// mirror. Returns `None` for every other error, leaving the `Display`
/// rendering in charge.
///
/// `DocumentNotForSale` (37) is deliberately absent: its only value is
/// the document id the caller supplied, so its `Display` is enough.
fn error_json_detail(error: &PlatformWalletError) -> Option<(PlatformWalletFFIResultCode, String)> {
    match error {
        PlatformWalletError::DocumentPriceChanged {
            document_id,
            expected,
            actual,
        } => Some((
            PlatformWalletFFIResultCode::ErrorDocumentPriceChanged,
            serde_json::json!({
                "documentId": document_id.to_string(Encoding::Base58),
                "expected": expected,
                "actual": actual,
            })
            .to_string(),
        )),
        PlatformWalletError::InsufficientIdentityCredits {
            identity_id,
            required,
            available,
        } => Some((
            PlatformWalletFFIResultCode::ErrorInsufficientIdentityCredits,
            serde_json::json!({
                "identityId": identity_id.to_string(Encoding::Base58),
                "required": required,
                "available": available,
            })
            .to_string(),
        )),
        PlatformWalletError::ContestedNameNotTradable { label, ends_at_ms } => Some((
            PlatformWalletFFIResultCode::ErrorContestedNameNotTradable,
            serde_json::json!({
                "label": label,
                "endsAtMs": ends_at_ms,
            })
            .to_string(),
        )),
        PlatformWalletError::InvitationKeysAlreadyRegistered { identity_id, .. } => Some((
            PlatformWalletFFIResultCode::ErrorInvitationKeysAlreadyRegistered,
            serde_json::json!({
                "identityId": identity_id.map(|id| id.to_string(Encoding::Base58)),
            })
            .to_string(),
        )),
        PlatformWalletError::InvitationVoucherTooSmall {
            amount_duffs,
            required_duffs,
            ..
        } => Some((
            PlatformWalletFFIResultCode::ErrorInvitationVoucherTooSmall,
            serde_json::json!({
                "amountDuffs": amount_duffs,
                "requiredDuffs": required_duffs,
            })
            .to_string(),
        )),
        PlatformWalletError::InvitationClaimedByThisWallet { identity_id } => Some((
            PlatformWalletFFIResultCode::ErrorInvitationClaimedByThisWallet,
            serde_json::json!({
                "identityId": identity_id.to_string(Encoding::Base58),
            })
            .to_string(),
        )),
        PlatformWalletError::AddressFeeAboveLimit {
            fee_credits,
            max_fee_credits,
        } => Some((
            PlatformWalletFFIResultCode::ErrorAddressFeeAboveLimit,
            serde_json::json!({
                "feeCredits": fee_credits,
                "maxFeeCredits": max_fee_credits,
            })
            .to_string(),
        )),
        PlatformWalletError::AssetLockFeeAboveCeiling {
            fee_duffs,
            max_fee_duffs,
        } => Some((
            PlatformWalletFFIResultCode::ErrorAssetLockFeeAboveCeiling,
            serde_json::json!({
                "feeDuffs": fee_duffs,
                "maxFeeDuffs": max_fee_duffs,
            })
            .to_string(),
        )),
        PlatformWalletError::IdentityFundingBelowMinimum {
            funding_duffs,
            minimum_duffs,
        } => Some((
            PlatformWalletFFIResultCode::ErrorIdentityFundingBelowMinimum,
            serde_json::json!({
                "fundingDuffs": funding_duffs,
                "minimumDuffs": minimum_duffs,
            })
            .to_string(),
        )),
        PlatformWalletError::PendingOperationInProgress { operation } => Some((
            PlatformWalletFFIResultCode::ErrorPendingOperationInProgress,
            serde_json::json!({ "operationId": operation }).to_string(),
        )),
        PlatformWalletError::EarlierOperationExecuted { operation } => Some((
            PlatformWalletFFIResultCode::ErrorEarlierOperationExecuted,
            serde_json::json!({ "operationId": operation }).to_string(),
        )),
        PlatformWalletError::NewIdentityClassicalDashPayKeys {
            key_ids,
            network_version,
        } => Some((
            PlatformWalletFFIResultCode::ErrorNewIdentityClassicalDashPayKeys,
            serde_json::json!({
                "keyIds": key_ids,
                "networkVersion": network_version,
            })
            .to_string(),
        )),
        PlatformWalletError::IdentityUpdateKeysAlreadyHeld {
            identity_id,
            key_ids,
        } => Some((
            PlatformWalletFFIResultCode::ErrorIdentityUpdateKeysAlreadyHeld,
            serde_json::json!({
                "identityId": identity_id.to_string(Encoding::Base58),
                "keyIds": key_ids,
            })
            .to_string(),
        )),
        PlatformWalletError::AssetLockRegistrationSlotMismatch {
            out_point,
            recorded_identity_index,
            requested_identity_index,
        } => Some((
            PlatformWalletFFIResultCode::ErrorAssetLockRegistrationSlotMismatch,
            serde_json::json!({
                "outPoint": out_point.to_string(),
                "recordedIdentityIndex": recorded_identity_index,
                "requestedIdentityIndex": requested_identity_index,
            })
            .to_string(),
        )),
        PlatformWalletError::IdentityKeysNotDerivedAtSlot {
            out_point,
            identity_index,
            key_ids,
        } => Some((
            PlatformWalletFFIResultCode::ErrorIdentityKeysNotDerivedAtSlot,
            serde_json::json!({
                "outPoint": out_point.to_string(),
                "identityIndex": identity_index,
                "keyIds": key_ids,
            })
            .to_string(),
        )),
        PlatformWalletError::UnfinishedAssetLocks { out_points, .. } => Some((
            PlatformWalletFFIResultCode::ErrorUnfinishedAssetLocks,
            serde_json::json!({
                "outPoints": out_points.iter().map(ToString::to_string).collect::<Vec<_>>(),
            })
            .to_string(),
        )),
        _ => None,
    }
}

/// What the wallet decided about `error`'s payment: whether it may have left
/// the wallet ([`PlatformWalletError::payment_delivery`]) and whether a retry
/// is allowed ([`PlatformWalletError::is_retryable`]). The FFI copies both and
/// decides neither.
pub(crate) fn payment_class(error: &PlatformWalletError) -> (PaymentDelivery, bool) {
    (error.payment_delivery(), error.is_retryable())
}

/// The text a result reports for `operation` ending in `error`, worded by the
/// error's payment class: "failed" only when the payment was never sent or
/// can never execute having paid nothing ([`PaymentDelivery::NotSent`]). A payment that may have been sent, or that
/// holds its asset lock, "did not complete": a host shows this text, and
/// "failed" would tell the user nothing happened.
#[cfg(feature = "shielded")]
pub(crate) fn outcome_message(operation: &str, error: &PlatformWalletError) -> String {
    outcome_message_of(error.payment_delivery(), operation, error)
}

/// [`outcome_message`] for an error read out of its payment-class wrapper:
/// `delivery` is the wrapper's, the one the result carries.
#[cfg(feature = "shielded")]
pub(crate) fn outcome_message_of(
    delivery: PaymentDelivery,
    operation: &str,
    error: &PlatformWalletError,
) -> String {
    match delivery {
        PaymentDelivery::NotSent => format!("{operation} failed: {error}"),
        PaymentDelivery::MaybeSent | PaymentDelivery::LockHeld(_) => {
            format!("{operation} did not complete: {error}")
        }
    }
}

/// The message of a shielded spend refused until the next shielded sync
/// (code 19): what a host can show the user, with the wallet's own
/// diagnostic after it. Code 88 carries the wallet's diagnostic alone, which
/// says how to get past it (for a token pool gap, a sync alone may not).
#[cfg(feature = "shielded")]
pub(crate) fn retry_after_sync_message(error: &PlatformWalletError) -> String {
    format!("Wallet is still syncing to a confirmed state — try again shortly. ({error})")
}

impl PlatformWalletFFIResult {
    /// The result of a batch the SDK refused or could not finish. A typed refusal is
    /// `ErrorWalletOperation`, with Platform's verdict stamped beside it when the node sent a
    /// readable one; `execution_not_proved` is `ErrorInvalidParameter`; any other SDK failure
    /// keeps the classification every SDK failure gets. The host reads the refusal itself
    /// from the batch's error JSON. `class` is the wallet's class of the whole failure
    /// ([`WalletBatchError::payment_class`]), which `error` alone does not decide.
    ///
    /// [`WalletBatchError::payment_class`]: platform_wallet::wallet::identity::network::WalletBatchError::payment_class
    pub(crate) fn from_batch_error(
        error: dash_sdk::platform::transition::batch::BatchError,
        class: (PaymentDelivery, bool),
    ) -> Self {
        use dash_sdk::platform::transition::batch::BatchError;
        let result = match error {
            BatchError::Sdk(source) => match *source {
                dash_sdk::Error::ExecutionNotProved(message) => Self::err(
                    PlatformWalletFFIResultCode::ErrorInvalidParameter,
                    format!("state transition execution was not proved: {message}"),
                ),
                source => Self::from_wallet_error_parts(PlatformWalletError::Sdk(source)),
            },
            BatchError::Refused(refusal) => Self::err(
                PlatformWalletFFIResultCode::ErrorWalletOperation,
                format!("batch refused: {}", refusal.error),
            )
            .with_consensus_error(&refusal.error),
            error => Self::err(
                PlatformWalletFFIResultCode::ErrorWalletOperation,
                error.to_string(),
            ),
        };
        result.with_payment_class(class)
    }
}

impl From<PlatformWalletError> for PlatformWalletFFIResult {
    fn from(error: PlatformWalletError) -> Self {
        let class = payment_class(&error);
        Self::from_wallet_error_parts(error).with_payment_class(class)
    }
}

impl PlatformWalletFFIResult {
    /// The code, message and consensus verdict of the `From<PlatformWalletError>`
    /// conversion; the caller stamps the error's payment-delivery class on
    /// whichever result this returns.
    fn from_wallet_error_parts(error: PlatformWalletError) -> Self {
        // A refusal that followed a dispatch, or one proven before it, keeps
        // its own code, message and verdict; only its payment class (stamped
        // by the caller) differs.
        let error = match error {
            PlatformWalletError::PaymentAlreadyDispatched { source, .. }
            | PlatformWalletError::RefusedBeforeDispatch { source } => {
                return Self::from_wallet_error_parts(*source);
            }
            other => other,
        };
        // Preserve the SDK's submission phase before any diagnostic can be
        // interpreted as a definitive nonce, balance or marketplace refusal.
        if matches!(
            &error,
            PlatformWalletError::Sdk(source)
                | PlatformWalletError::TokenOperationFailed { source, .. }
                if source.is_state_transition_result_unconfirmed()
        ) {
            return Self::err(
                PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
                error.to_string(),
            );
        }
        // The value-carrying rejections replace the Display rendering with a
        // stable JSON detail object; everything else keeps Display as the
        // message.
        if let Some((code, detail)) = error_json_detail(&error) {
            return PlatformWalletFFIResult::err(code, detail).with_consensus_of(&error);
        }
        // Every variant is listed, with no wildcard arm, so a new variant
        // does not compile until its code is chosen here. The variants the
        // FFI hasn't assigned a dedicated code yet map to ErrorUnknown in
        // the arms at the end — those still carry the typed Display
        // rendering as the message.
        let code = match &error {
            PlatformWalletError::DocumentEraseBusy => {
                PlatformWalletFFIResultCode::ErrorWalletOperation
            }
            // A reload refused while the wallet's platform address state was
            // in use: nothing was loaded, and the host loads again later. No
            // code of its own yet; the message says what to do.
            PlatformWalletError::PlatformAddressStateBusy => {
                PlatformWalletFFIResultCode::ErrorWalletOperation
            }
            PlatformWalletError::IdentityBalanceUnavailable(_) => {
                PlatformWalletFFIResultCode::ErrorIdentityBalanceUnavailable
            }
            PlatformWalletError::NoSpendableInputs { .. }
            | PlatformWalletError::OnlyOutputAddressesFunded { .. }
            | PlatformWalletError::OnlyDustInputs { .. } => {
                PlatformWalletFFIResultCode::ErrorNoSelectableInputs
            }
            PlatformWalletError::InputSumOverflow => {
                PlatformWalletFFIResultCode::ErrorArithmeticOverflow
            }
            PlatformWalletError::WithdrawalAmountOutOfRange { .. } => {
                PlatformWalletFFIResultCode::ErrorWithdrawalAmountOutOfRange
            }
            PlatformWalletError::WalletAlreadyExists(..) => {
                PlatformWalletFFIResultCode::ErrorWalletAlreadyExists
            }
            // An identity the wallet does not hold, as a read or a contact
            // request names one: its own code, which Swift and Kotlin type.
            PlatformWalletError::IdentityNotFound(..) => {
                PlatformWalletFFIResultCode::ErrorIdentityNotFound
            }
            // A bound top-up lock whose identity (at its registration index)
            // is not loaded yet: the identity is not found locally, and
            // nothing was submitted.
            PlatformWalletError::AssetLockIdentityNotLoaded { .. } => {
                PlatformWalletFFIResultCode::ErrorIdentityNotFound
            }
            // The two shielded broadcast/wait variants. Today nothing routes
            // them through this blanket impl — the dedicated match in
            // `platform_wallet_manager_shielded_identity_create_from_pool`
            // (`shielded_send.rs`) owns them so it can also write
            // `out_identity_id` on the unconfirmed code. But any *future* FFI
            // entry point that propagates these via `?` / `.into()` would
            // otherwise silently flatten them to `ErrorUnknown` and defeat the
            // slot-holding contract. A blanket conversion can't write
            // `out_identity_id` (it has no out-param), so the most it can do is
            // keep the typed code alive — which is what these arms guarantee.
            PlatformWalletError::ShieldedBroadcastFailed(..) => {
                PlatformWalletFFIResultCode::ErrorShieldedBroadcastFailed
            }
            PlatformWalletError::ShieldedBroadcastUnconfirmed { .. } => {
                PlatformWalletFFIResultCode::ErrorShieldedBroadcastUnconfirmed
            }
            PlatformWalletError::ShieldedIdentityCreateInputsConsumed { .. } => {
                PlatformWalletFFIResultCode::ErrorShieldedIdentityCreateInputsConsumed
            }
            // A broadcast that may have been delivered may still execute: it
            // reads as unconfirmed, never as failed, so a host does not pay
            // again with other notes.
            PlatformWalletError::ShieldedSpendUnconfirmed { .. }
            | PlatformWalletError::ShieldedBroadcastMaybeDelivered(..) => {
                PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed
            }
            PlatformWalletError::ShieldedIdentityDebitPending { .. } => {
                PlatformWalletFFIResultCode::ErrorShieldedIdentityDebitPending
            }
            PlatformWalletError::ShieldedRecoveryCorrupted { .. } => {
                PlatformWalletFFIResultCode::ErrorShieldedRecoveryCorrupted
            }
            PlatformWalletError::ShieldedRecoveryKeysRequired { .. } => {
                PlatformWalletFFIResultCode::ErrorShieldedRecoveryKeysRequired
            }
            PlatformWalletError::ShieldedNoRecordedAnchor(..) => {
                PlatformWalletFFIResultCode::ErrorShieldedNoRecordedAnchor
            }
            // Raised before the proof and the broadcast: nothing was sent, so
            // it keeps a retryable code instead of the catch-all a host must
            // read as possibly sent.
            PlatformWalletError::ShieldedMerkleWitnessUnavailable(..) => {
                PlatformWalletFFIResultCode::ErrorShieldedMerkleWitnessUnavailable
            }
            PlatformWalletError::PlatformShieldCapacityExceeded { .. } => {
                PlatformWalletFFIResultCode::ErrorShieldedInsufficientBalance
            }
            PlatformWalletError::ShieldedPlanChanged { .. } => {
                PlatformWalletFFIResultCode::ErrorShieldedPlanChanged
            }
            PlatformWalletError::ShieldedSpendTooManyNotes { .. } => {
                PlatformWalletFFIResultCode::ErrorShieldedSpendTooManyNotes
            }
            PlatformWalletError::ShieldedWithdrawalAmountOutOfRange { .. } => {
                PlatformWalletFFIResultCode::ErrorShieldedWithdrawalAmountOutOfRange
            }
            PlatformWalletError::NetworkProtocolVersionUnsupported { .. } => {
                PlatformWalletFFIResultCode::ErrorNetworkProtocolVersionUnsupported
            }
            // The core-transaction sibling of the shielded pair above: the
            // do-not-retry signal must survive the boundary as a typed code
            // so hosts can distinguish it from a definitive rejection.
            PlatformWalletError::MasternodeListUnavailable(_) => {
                PlatformWalletFFIResultCode::ErrorMasternodeListUnavailable
            }
            PlatformWalletError::TransactionBroadcastUnconfirmed(..) => {
                PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
            }
            // Evonode claim sibling: the ambiguous "may have executed, nonce
            // consumed" outcome must reach the host as a typed do-not-retry code.
            PlatformWalletError::MasternodeWithdrawalUnconfirmed { .. } => {
                PlatformWalletFFIResultCode::ErrorMasternodeWithdrawalUnconfirmed
            }
            PlatformWalletError::TransactionBroadcast(..)
            | PlatformWalletError::TransactionSuperseded { .. } => {
                PlatformWalletFFIResultCode::ErrorTransactionBroadcastRejected
            }
            // The finalized-transaction handle path's age guard. Shares the
            // `ErrorStaleReservationToken` code with the deferred registry-token
            // sibling (`SignedPaymentError::StaleReservationToken`): both mean
            // "the funding reservation may already have been swept — rebuild",
            // and neither touched the network. See the code's doc note.
            PlatformWalletError::StaleReservation => {
                PlatformWalletFFIResultCode::ErrorStaleReservationToken
            }
            // A prepared contact payment whose address is no longer free:
            // the same "nothing sent, inputs released, prepare again" contract
            // as a stale prepared payment, so hosts handle both with one code.
            PlatformWalletError::PreparedPaymentAddressTaken(_) => {
                PlatformWalletFFIResultCode::ErrorStaleReservationToken
            }
            // Refused before the network, payment abandoned: the same code
            // the lifecycle refusals elsewhere use. A new identity's keys
            // refused because their wallet went away while the host stored
            // them are the same lifecycle refusal.
            PlatformWalletError::WalletRemovedBeforeSend(_)
            | PlatformWalletError::WalletRemovedBeforeKeysStored(_) => {
                PlatformWalletFFIResultCode::NotFound
            }
            // Keys the network admits that the SDK's pinned version cannot
            // build: only the pin lifts it, as for the SDK's own pinned
            // refusal.
            PlatformWalletError::IdentityKeysNeedNewerSdkVersion { .. } => {
                PlatformWalletFFIResultCode::ErrorSdkPinnedBelowProtocolVersion
            }
            // Keys Platform's own rules refuse at the network's version.
            PlatformWalletError::NewIdentityKeysRefused(_) => {
                PlatformWalletFFIResultCode::ErrorNewIdentityKeysRefused
            }
            // Added keys, or key limits, Platform's own rules refuse.
            PlatformWalletError::IdentityKeysUpdateRefused(_) => {
                PlatformWalletFFIResultCode::ErrorIdentityKeysUpdateRefused
            }
            // A document type its contract closes to new documents.
            PlatformWalletError::DocumentTypeClosedToNewDocuments { .. } => {
                PlatformWalletFFIResultCode::ErrorDocumentTypeClosedToNewDocuments
            }
            PlatformWalletError::PendingBatchResolution(_) => {
                PlatformWalletFFIResultCode::ErrorPendingBatchResolution
            }
            PlatformWalletError::PendingBatchStoreUnavailable => {
                PlatformWalletFFIResultCode::ErrorPendingBatchStoreUnavailable
            }
            PlatformWalletError::P2pqkhAddressStorageUnsupported => {
                PlatformWalletFFIResultCode::ErrorP2pqkhAddressStorageUnsupported
            }
            // A coin selection that picked an input still held by an in-flight
            // broadcast dispatch. Typed on the Rust side (it carries the
            // conflicting `OutPoint`; see the variant docs for the retry
            // contract — the intent is re-attemptable only after the fenced
            // dispatch's outcome is reconciled), but DELIBERATELY mapped to the
            // same numeric code it produced before that variant existed: all three
            // choke points previously returned it as
            // `TransactionBuild` / `AssetLockTransaction`, neither of which is
            // matched here, so both fell to `ErrorUnknown`.
            //
            // Minting a dedicated code is a separate change, as every new value
            // has to be mirrored into the Swift and Kotlin result enums. This arm exists
            // so the mapping is an explicit, reviewable decision in one place
            // rather than an accident of the catch-all, and so it is a one-line
            // change when a code is claimed (`dashpay/platform#4309`).
            PlatformWalletError::InputMidBroadcast { .. } => {
                PlatformWalletFFIResultCode::ErrorUnknown
            }
            // No key of the identity can sign the transition. Typed on the Rust
            // side, but kept on the code it had as `InvalidIdentityData`, which
            // fell to the catch-all: a dedicated code must be mirrored into the
            // Swift and Kotlin result enums, a separate coordinated change. The
            // message names the identity, accepted purposes, key types, levels and transition.
            PlatformWalletError::NoUsableSigningKey { .. } => {
                PlatformWalletFFIResultCode::ErrorUnknown
            }
            // An address-nonce mismatch, which proves nothing about an earlier
            // dispatch: the host reconciles before submitting again. (Reaches the blanket impl
            // via `?`/`.into()` from the address-funds paths that promote it;
            // an identity top-up from addresses never does.) Exposing
            // provided/expected nonce as structured out-fields is INTENTIONALLY
            // out of scope: `PlatformWalletFFIResult` is by-value and has no
            // per-error value fields, so the values travel in the message
            // string.
            PlatformWalletError::AddressNonceMismatch { .. } => {
                PlatformWalletFFIResultCode::ErrorAddressNonceMismatch
            }
            // Both shapes are "the wallet cannot cover this payment"; hosts
            // classify and retry them identically, so the pooled variant rides
            // the same code rather than forcing every host to learn a second
            // insufficient-funds value.
            // Funds awaiting finality share the code until hosts get a
            // dedicated one, as the asset-lock variant shares 29. The message
            // tells the two apart: it names the waiting duffs.
            PlatformWalletError::CoreInsufficientFunds { .. }
            | PlatformWalletError::CorePooledInsufficientFunds { .. }
            | PlatformWalletError::CoreFundsAwaitingFinality { .. } => {
                PlatformWalletFFIResultCode::ErrorCoreInsufficientFunds
            }
            PlatformWalletError::AssetLockNotTracked(..)
            | PlatformWalletError::UnfinishedAssetLockNotNamed(..) => {
                PlatformWalletFFIResultCode::ErrorAssetLockNotTracked
            }
            // A DashPay invitation link for the other network: definitive, so
            // hosts can say so instead of treating it as undetermined.
            PlatformWalletError::InvitationNetworkMismatch { .. } => {
                PlatformWalletFFIResultCode::ErrorInvalidNetwork
            }
            // Also an assignment refused because Platform already used the
            // lock: this lock cannot be used here either.
            PlatformWalletError::AssetLockAlreadyConsumed(..)
            // A new payment refused once beside locks found to be used.
            | PlatformWalletError::EarlierAssetLocksUsed { .. }
            | PlatformWalletError::InvitationAlreadyClaimed { .. } => {
                PlatformWalletFFIResultCode::ErrorAssetLockAlreadyConsumed
            }
            // The use is unknown, not confirmed: kept apart from 24 so a host
            // can tell a lock that may still be unspent on Platform.
            PlatformWalletError::AssetLockConsumptionUnknown(..) => {
                PlatformWalletFFIResultCode::ErrorAssetLockConsumptionUnknown
            }
            PlatformWalletError::AssetLockAbandonedBeforeSend { .. } => {
                PlatformWalletFFIResultCode::ErrorAssetLockAbandonedBeforeSend
            }
            PlatformWalletError::InvitationNotReady(..) => {
                PlatformWalletFFIResultCode::ErrorInvitationNotReady
            }
            PlatformWalletError::AssetLockNotChainLocked { .. } => {
                PlatformWalletFFIResultCode::ErrorAssetLockNotChainLocked
            }
            PlatformWalletError::AssetLockFundingMismatch { .. } => {
                PlatformWalletFFIResultCode::ErrorAssetLockFundingMismatch
            }
            // Double-spend verdicts. `AssetLockInputContested` is the one
            // the wallet actually raises — without this arm it reached
            // `ErrorUnknown` and a host could only render a spinner. The
            // terminal `AssetLockInputConflict` has no emitter today (it
            // needs a finalized-ancestry proof the SPV layer does not
            // expose); its arm is kept so the reserved code stays wired
            // for the future emitter and for direct constructions.
            PlatformWalletError::AssetLockInputConflict { .. } => {
                PlatformWalletFFIResultCode::ErrorAssetLockInputConflict
            }
            PlatformWalletError::AssetLockInputContested { .. } => {
                PlatformWalletFFIResultCode::ErrorAssetLockInputContested
            }
            // The asset-lock coin-selection shortfall (dashpay/platform#4073).
            // Without this arm it flattens to `ErrorUnknown` (99), hiding a
            // typed shortfall behind the catch-all and forcing hosts to
            // string-match the Display text. The structured
            // `available`/`required` duff amounts still travel in the message
            // (there are no out-params for them), but the code now lets a host
            // branch on the shortfall without parsing text.
            // Funds awaiting finality share the shortfall code until hosts
            // get a dedicated code for it.
            PlatformWalletError::AssetLockInsufficientFunds { .. }
            | PlatformWalletError::AssetLockFundsAwaitingFinality { .. } => {
                PlatformWalletFFIResultCode::ErrorAssetLockInsufficientFunds
            }
            PlatformWalletError::AssetLockTooManyInputs { .. } => {
                PlatformWalletFFIResultCode::ErrorAssetLockTooManyInputs
            }
            PlatformWalletError::AssetLockFeeAboveCeiling { .. } => {
                PlatformWalletFFIResultCode::ErrorAssetLockFeeAboveCeiling
            }
            PlatformWalletError::AddressFeeAboveLimit { .. } => {
                PlatformWalletFFIResultCode::ErrorAddressFeeAboveLimit
            }
            PlatformWalletError::AssetLockRecipientMismatch { .. }
            | PlatformWalletError::AssetLockIdentityRecipientMismatch { .. }
            | PlatformWalletError::AssetLockPlatformAddressRecipientMismatch { .. } => {
                PlatformWalletFFIResultCode::ErrorAssetLockRecipientMismatch
            }
            PlatformWalletError::AssetLockRecipientUnknown(..) => {
                PlatformWalletFFIResultCode::ErrorAssetLockRecipientUnknown
            }
            // A quiesce/drain barrier that did not complete within budget
            // (clear/reset paths). The host must fail closed: keep its
            // callback context alive and skip any paired persistence wipe.
            PlatformWalletError::ShutdownIncomplete(..) => {
                PlatformWalletFFIResultCode::ErrorShutdownIncomplete
            }
            PlatformWalletError::SpvProcessRestartRequired(..) => {
                PlatformWalletFFIResultCode::ErrorSpvProcessRestartRequired
            }
            // The public send or accept refused a contact whose requests came
            // or went privately; the host routes it to the private send or
            // accept.
            PlatformWalletError::PrivateContactRequestNeedsPrivateReply(..) => {
                PlatformWalletFFIResultCode::ErrorPrivateContactRequestNeedsPrivateReply
            }
            // A private request to the contact is in flight or paid and not
            // yet read back: pending, not failed, so the host must not submit
            // it again.
            PlatformWalletError::PrivateContactRequestPending(..) => {
                PlatformWalletFFIResultCode::ErrorPrivateContactRequestPending
            }
            // A public request to the contact was broadcast and its outcome is
            // not proved yet: unconfirmed, not failed, so the host must not
            // submit it again.
            PlatformWalletError::PublicContactRequestUnconfirmed(..) => {
                PlatformWalletFFIResultCode::ErrorPublicContactRequestUnconfirmed
            }
            PlatformWalletError::PublicContactRequestAlreadyDelivered(..) => {
                PlatformWalletFFIResultCode::ErrorPublicContactRequestAlreadyDelivered
            }
            // The identity or key lookup failed before payment.
            PlatformWalletError::IdentityLookupFailed { .. } => {
                PlatformWalletFFIResultCode::ErrorIdentityLookupFailed
            }
            // The balance history could not read its pages at consistent
            // heights: no history was returned, and the read can be retried.
            PlatformWalletError::BalanceHistoryInconsistentHeights { .. } => {
                PlatformWalletFFIResultCode::ErrorBalanceHistoryInconsistentHeights
            }
            // A shielded tip refused with nothing sent while an earlier
            // payment to the recipient is unresolved: pending, not failed and
            // not unconfirmed.
            PlatformWalletError::ShieldedTipPending => {
                PlatformWalletFFIResultCode::ErrorShieldedTipPending
            }
            // A shielded transfer, or a payment into the pool for the
            // recipient of one, refused with nothing sent while an earlier
            // shielded transfer of the wallet is not settled.
            PlatformWalletError::ShieldedTransferUnresolved => {
                PlatformWalletFFIResultCode::ErrorShieldedTransferUnresolved
            }
            // A shielded tip refused, nothing sent, because the name belongs
            // to another identity than the contact it was started from, or a
            // contact request from a scanned code for the same reason.
            PlatformWalletError::ShieldedTipRecipientMismatch { .. }
            | PlatformWalletError::ContactCodeRecipientMismatch { .. } => {
                PlatformWalletFFIResultCode::ErrorShieldedTipRecipientMismatch
            }
            // A shielded tip refused, nothing sent: the name does not exist,
            // no valid shielded address is published for it, or it now
            // resolves to another recipient than the one reviewed.
            PlatformWalletError::ShieldedTipNameNotFound { .. } => {
                PlatformWalletFFIResultCode::ErrorShieldedTipNameNotFound
            }
            PlatformWalletError::ShieldedTipNoShieldedAddress { .. } => {
                PlatformWalletFFIResultCode::ErrorShieldedTipNoShieldedAddress
            }
            PlatformWalletError::ShieldedTipRecipientChanged => {
                PlatformWalletFFIResultCode::ErrorShieldedTipRecipientChanged
            }
            // A bounded balance read that found the shielded store held:
            // nothing failed, and the host reads again later.
            PlatformWalletError::ShieldedBalanceBusy => {
                PlatformWalletFFIResultCode::ErrorShieldedBalanceBusy
            }
            // The wallet's private payments from an earlier process are not
            // restored yet: wallet readiness, not one contact's pending request.
            PlatformWalletError::PrivateContactPaymentsNotRestored => {
                PlatformWalletFFIResultCode::ErrorPrivateContactPaymentsNotRestored
            }
            // The persister cannot keep a private payment's recovery marker.
            PlatformWalletError::PrivateContactRecoveryUnsupported => {
                PlatformWalletFFIResultCode::ErrorPrivateContactRecoveryUnsupported
            }
            // The private store read before deciding did not finish: nothing
            // reserved or sent, and calling again continues it.
            PlatformWalletError::PrivateContactStoreNotRead(..) => {
                PlatformWalletFFIResultCode::ErrorPrivateContactStoreNotRead
            }
            // A signer failure can also reach this blanket impl wrapped as
            // `PlatformWalletError::Sdk(dash_sdk::Error::Protocol(..))` (any
            // wallet operation that propagates the SDK error via `?`). The
            // typed discriminator rides the stable machine prefix at the
            // START of the `ProtocolError::Generic` payload — restore it here
            // too, but ONLY on the catch-all: the dedicated retry-semantics
            // codes above are never overridden (dashpay/platform#4060 finding
            // 7). Inspect the payload STRUCTURALLY and require the marker at
            // position 0 rather than sniffing it as a substring of the fully
            // rendered error: a foreign signer can emit a generic (code-0)
            // failure whose human-readable text merely mentions the token, or
            // it can hide inside another variant's Display, and neither must
            // be routed into key repair (dashpay/platform#4183 review).
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(s)))
                if s.starts_with(rs_sdk_ffi::DASH_SDK_SIGNER_ERR_KEY_UNAVAILABLE_PREFIX) =>
            {
                PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable
            }
            // An unparseable / wrong-network / non-P2PKH message-signing
            // address: a caller-input error, so it is routed to the
            // already-mirrored ErrorInvalidParameter rather than spending a new
            // numeric code (and churning the Swift/Kotlin mirror enums) on a
            // case hosts handle by correcting the input. The typed Display
            // names which of the three it was.
            PlatformWalletError::MessageSigningAddressInvalid { .. } => {
                PlatformWalletFFIResultCode::ErrorInvalidParameter
            }
            // Message bytes that are not valid UTF-8: the same kind of
            // caller-input error as the address arm above, so it gets the same
            // code. It previously fell through to ErrorUnknown, which told a
            // host "internal failure" about a malformed argument it could fix.
            PlatformWalletError::MessageSigningMessageInvalid { .. } => {
                PlatformWalletFFIResultCode::ErrorInvalidParameter
            }
            // A caller-argument rejection raised below the FFI boundary — the
            // same class the boundary itself rejects with this code, so both
            // sides agree instead of one reporting a not-found or an internal
            // failure for a bad argument.
            // The caller named a key the wallet does not disable; the text says why.
            PlatformWalletError::IdentityKeyDisableRefused(_) => {
                PlatformWalletFFIResultCode::ErrorInvalidParameter
            }
            PlatformWalletError::InvalidParameter(..) => {
                PlatformWalletFFIResultCode::ErrorInvalidParameter
            }
            // A second producer of code 31 (the arm above is the first),
            // reached without any marker inspection at this layer: message
            // signing found no signable account for the address, or the signer
            // reported its key missing (the reserved marker at position 0 of
            // its rendering, which `sign_message` promotes to this typed
            // variant BEFORE composing any context string). Either way no key
            // can sign as things stand, so hosts route it to key repair /
            // address correction instead of an opaque failure.
            PlatformWalletError::MessageSigningKeyUnavailable { .. } => {
                PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable
            }
            // DPNS marketplace: the one trade rejection whose Display is
            // sufficient (the other three are handled by
            // `error_json_detail` above and never reach this match).
            PlatformWalletError::DocumentNotForSale { .. } => {
                PlatformWalletFFIResultCode::ErrorDocumentNotForSale
            }
            // An exact-label DPNS lookup that came back empty IS the
            // "does not exist" case this code has always covered, so it
            // rides `NotFound` rather than spending a fifth marketplace
            // code hosts would handle identically.
            PlatformWalletError::DpnsNameNotFound { .. } => PlatformWalletFFIResultCode::NotFound,
            // The same "does not exist" case: the proposal an edit names
            // was read and is absent.
            PlatformWalletError::DecisionProposalNotFound { .. } => {
                PlatformWalletFFIResultCode::NotFound
            }
            // The same "does not exist" case: the contract a read names was
            // read and is absent.
            PlatformWalletError::ContractNotFound { .. } => PlatformWalletFFIResultCode::NotFound,
            // The same "does not exist" case: the document a moderation names
            // was read and is absent.
            PlatformWalletError::DocumentNotFound { .. } => PlatformWalletFFIResultCode::NotFound,
            PlatformWalletError::AccountNotFound(..) => PlatformWalletFFIResultCode::NotFound,
            // The same "does not exist" case: the wallet has no voting key
            // with the hash the masternode registered.
            PlatformWalletError::MasternodeVotingKeyNotInWallet { .. } => {
                PlatformWalletFFIResultCode::NotFound
            }
            // The persister trio, split by the store's own retry
            // classification — flattened to ErrorUnknown a host could not tell
            // a busy database from a corrupt one. `PersisterRestore` carries
            // no kind to split on, so it takes a single code.
            PlatformWalletError::PersisterLoad(source) => match source.kind() {
                Some(PersistenceErrorKind::Transient) => {
                    PlatformWalletFFIResultCode::ErrorPersisterLoadTransient
                }
                Some(
                    PersistenceErrorKind::Unsettled
                    | PersistenceErrorKind::Constraint
                    | PersistenceErrorKind::Fatal,
                )
                | None => {
                    PlatformWalletFFIResultCode::ErrorPersisterLoadFatal
                }
            },
            PlatformWalletError::PersisterStore(source) => match source.kind() {
                Some(PersistenceErrorKind::Transient | PersistenceErrorKind::Unsettled) => {
                    PlatformWalletFFIResultCode::ErrorPersisterStoreTransient
                }
                Some(PersistenceErrorKind::Constraint) => {
                    PlatformWalletFFIResultCode::ErrorPersisterStoreConstraint
                }
                Some(PersistenceErrorKind::Fatal) | None => {
                    PlatformWalletFFIResultCode::ErrorPersisterStoreFatal
                }
            },
            PlatformWalletError::PersisterRestore(..) => {
                PlatformWalletFFIResultCode::ErrorPersisterRestore
            }
            // NOTE: `MessageSigningFailed` deliberately has no code of its
            // own and is listed with the `ErrorUnknown` variants below. Its causes are
            // internal invariant breaks (a public key that does not own the
            // address, no recovery id that recovers it) or an unclassifiable
            // signer failure, which should read as a bug rather than as a
            // key-repair prompt; it carries the signer's own `Display`, which
            // reaches the host in the message either way.
            //
            // The one signer failure with typed meaning never lands here:
            // key-wallet's `Signer::Error` is bounded only by `Display`, so a
            // key-unavailable backend stamps the reserved marker at position 0
            // of its rendering (`MnemonicResolverCoreSigner::NotFound`), and
            // `sign_message` recognizes exactly that — a position-0 check on
            // the UNWRAPPED rendering, never a substring sniff of a composed
            // reason (#4183 review) — and returns the typed
            // `MessageSigningKeyUnavailable` mapped above. By the time a
            // `MessageSigningFailed` reason exists, any marker in it sits
            // mid-string and is deliberately not matched.
            // The network does not serve the request yet, as its proven
            // protocol version shows, or the SDK is pinned below it. A
            // refusal whose query for the version failed stays on the
            // catch-all, whether that may pass (the network failing) or not
            // (a context provider configured so it cannot give quorum keys:
            // this SDK's own setup), as neither says the network runs an
            // earlier version.
            // A pin below the required version is the host's own setting, which
            // only it can lift: its own code, whatever the network's query
            // showed.
            // A token read refuses the same way inside `TokenOperationFailed`
            // (the token history listings below protocol version 14).
            PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
                pinned: true,
                ..
            })
            | PlatformWalletError::TokenOperationFailed {
                source: dash_sdk::Error::ProtocolVersionNotActive { pinned: true, .. },
                ..
            } => PlatformWalletFFIResultCode::ErrorSdkPinnedBelowProtocolVersion,
            PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
                pinned: false,
                cause: None,
                ..
            })
            | PlatformWalletError::TokenOperationFailed {
                source:
                    dash_sdk::Error::ProtocolVersionNotActive {
                        pinned: false,
                        cause: None,
                        ..
                    },
                ..
            } => PlatformWalletFFIResultCode::ErrorProtocolVersionNotActive,
            // Every other SDK and token operation failure: the arms above
            // take only the shapes with a code of their own.
            PlatformWalletError::Sdk(_) | PlatformWalletError::TokenOperationFailed { .. } => {
                PlatformWalletFFIResultCode::ErrorUnknown
            }
            PlatformWalletError::PendingOperationStore(..) => {
                PlatformWalletFFIResultCode::ErrorPendingOperationStore
            }
            PlatformWalletError::PendingOperationNotAbandoned { .. } => {
                PlatformWalletFFIResultCode::ErrorPendingOperationNotAbandoned
            }
            // The variants with no code of their own yet. They are listed
            // instead of left to a wildcard so that a new variant does not
            // compile until its code is chosen here. See
            // `PlatformWalletFFIResultCode` for how to add a code.
            //
            // Wallet, persistence and key state.
            PlatformWalletError::WalletCreation(..)
            | PlatformWalletError::WalletNotFound(..)
            | PlatformWalletError::WalletLocked
            | PlatformWalletError::NoWalletsConfigured
            | PlatformWalletError::Persistence(..)
            | PlatformWalletError::KeyDerivation(..)
            | PlatformWalletError::SeedMismatch { .. }
            | PlatformWalletError::SeedBindingUnanswered { .. }
            | PlatformWalletError::MessageSigningFailed { .. }
            // Identities and DashPay.
            | PlatformWalletError::IdentityAlreadyExists(..)
            | PlatformWalletError::NoPrimaryIdentity
            | PlatformWalletError::InvalidIdentityData(..)
            | PlatformWalletError::IdentityIndexNotSet(..)
            | PlatformWalletError::IdentityDiscoveryIncomplete { .. }
            | PlatformWalletError::ContactRequestNotFound(..)
            | PlatformWalletError::ContactSyncUnreachable { .. }
            | PlatformWalletError::DashpayReceivingAccountAlreadyExists { .. }
            | PlatformWalletError::DashpayExternalAccountAlreadyExists { .. }
            | PlatformWalletError::DashpayAccountBuild { .. }
            // Core transactions, asset locks and SPV.
            | PlatformWalletError::TransactionBuild(..)
            | PlatformWalletError::ChangeBelowMinimumOutput { .. }
            | PlatformWalletError::AssetLockTransaction(..)
            | PlatformWalletError::AssetLockProofWait(..)
            | PlatformWalletError::AssetLockExpired(..)
            | PlatformWalletError::FinalityTimeout(..)
            | PlatformWalletError::FinalityWaitCancelled(..)
            | PlatformWalletError::SpvAlreadyRunning
            | PlatformWalletError::SpvError(..)
            | PlatformWalletError::QuorumHistoryNotCovered(_)
            | PlatformWalletError::QuorumNotVerified { .. }
            // Platform addresses.
            | PlatformWalletError::AddressSync(..)
            | PlatformWalletError::AddressOperation(..)
            | PlatformWalletError::AddressNotFound(..)
            // Tokens and shielded pools.
            | PlatformWalletError::TokenError(..)
            | PlatformWalletError::TokenConfigurationUnavailable { .. }
            | PlatformWalletError::TokenMintToPoolNotPermitted { .. }
            | PlatformWalletError::TokenBurnFromPoolNotPermitted { .. }
            | PlatformWalletError::TokenShieldedPoolDisabled { .. }
            | PlatformWalletError::TokenShieldedInsufficientBalance { .. }
            | PlatformWalletError::TokenShieldedPoolSpendPending { .. }
            | PlatformWalletError::ShieldedNoUnspentNotes
            | PlatformWalletError::ShieldedInsufficientBalance { .. }
            | PlatformWalletError::ShieldedBuildError(..)
            | PlatformWalletError::ShieldedSpendNotExecuted { .. }
            | PlatformWalletError::ShieldedDispatchRefused { .. }
            | PlatformWalletError::ShieldedKeysetMismatch { .. }
            | PlatformWalletError::ShieldedSyncFailed(..)
            | PlatformWalletError::ShieldedTreeUpdateFailed(..)
            | PlatformWalletError::ShieldedStoreError(..)
            | PlatformWalletError::ShieldedKeyDerivation(..)
            | PlatformWalletError::ShieldedNotBound
            | PlatformWalletError::ShieldedTooManyNotes { .. }
            | PlatformWalletError::ShieldedProtocolVersionMismatch { .. }
            // Key exchange refusals no host is given a way to lift, or that
            // no export raises: a signing key registered from another
            // source, a failure to seal, and a kept secret that does not
            // reopen (only `IdentityWallet::key_exchange_secret` and the
            // version 2 contact request sync raise those). The class and
            // the message carry them.
            | PlatformWalletError::KeyExchangeSigningKeyNotHeld { .. }
            | PlatformWalletError::KeyExchangeNotSealed(..)
            | PlatformWalletError::KeyExchangeSecretNotReopened { .. }
            | PlatformWalletError::KeyExchangeSecretNotYetReopened { .. }
            | PlatformWalletError::KeyExchangeNotKept { .. } => {
                PlatformWalletFFIResultCode::ErrorUnknown
            }
            // Key exchanges (`platform_wallet_manager_send_key_exchange`):
            // one code for each thing a host does differently about a
            // refusal. Every one was refused before anything was paid.
            PlatformWalletError::KeyExchangeNoShieldedFunds { .. } => {
                PlatformWalletFFIResultCode::ErrorKeyExchangeNoShieldedFunds
            }
            PlatformWalletError::KeyExchangeShieldedBalanceNotKnown { .. } => {
                PlatformWalletFFIResultCode::ErrorKeyExchangeShieldedBalanceNotKnown
            }
            PlatformWalletError::KeyExchangeSigningKeyMissing { .. } => {
                PlatformWalletFFIResultCode::ErrorKeyExchangeSigningKeyMissing
            }
            PlatformWalletError::KeyExchangeRecipientKeyMissing { .. }
            | PlatformWalletError::KeyExchangeRecipientNotFound { .. } => {
                PlatformWalletFFIResultCode::ErrorKeyExchangeRecipientUnavailable
            }
            PlatformWalletError::KeyExchangePending { .. } => {
                PlatformWalletFFIResultCode::ErrorKeyExchangePending
            }
            PlatformWalletError::KeyExchangeAlreadyEstablished { .. } => {
                PlatformWalletFFIResultCode::ErrorKeyExchangeAlreadyEstablished
            }
            PlatformWalletError::KeyExchangeScanBehind { .. }
            | PlatformWalletError::KeyExchangeProofStale { .. }
            | PlatformWalletError::KeyExchangeSigningCutOffStale { .. }
            | PlatformWalletError::KeyExchangeSigningCutOffRefreshFailed { .. }
            | PlatformWalletError::KeyExchangeKeyNoLongerInForce { .. }
            | PlatformWalletError::KeyExchangeRecipientKeysUnsettled { .. } => {
                PlatformWalletFFIResultCode::ErrorKeyExchangeReadNotSettled
            }
            PlatformWalletError::KeyExchangeSigningTurnedOff { .. } => {
                PlatformWalletFFIResultCode::ErrorKeyExchangeSigningTurnedOff
            }
            PlatformWalletError::KeyExchangeRequestsUsedUp { .. } => {
                PlatformWalletFFIResultCode::ErrorKeyExchangeRequestsUsedUp
            }
            PlatformWalletError::ShieldedBalanceHeld { .. } => {
                PlatformWalletFFIResultCode::ErrorShieldedBalanceHeld
            }
            PlatformWalletError::ContactInfoNotFullyReadable { .. } => {
                PlatformWalletFFIResultCode::ErrorContactInfoNotFullyReadable
            }
            // An exchange from an identity to itself: the host's argument.
            PlatformWalletError::KeyExchangeSameIdentity => {
                PlatformWalletFFIResultCode::ErrorInvalidParameter
            }
            PlatformWalletError::EarlierOperationUnattributed { .. } => {
                PlatformWalletFFIResultCode::ErrorEarlierOperationUnattributed
            }
            // Never reach this match: the two payment-class wrappers are
            // unwrapped at the top of this function, and `error_json_detail`
            // returns the code of the rest before it.
            PlatformWalletError::PaymentAlreadyDispatched { .. }
            | PlatformWalletError::RefusedBeforeDispatch { .. }
            | PlatformWalletError::DocumentPriceChanged { .. }
            | PlatformWalletError::InsufficientIdentityCredits { .. }
            | PlatformWalletError::ContestedNameNotTradable { .. }
            | PlatformWalletError::InvitationKeysAlreadyRegistered { .. }
            | PlatformWalletError::InvitationClaimedByThisWallet { .. }
            | PlatformWalletError::InvitationVoucherTooSmall { .. }
            | PlatformWalletError::IdentityFundingBelowMinimum { .. }
            | PlatformWalletError::PendingOperationInProgress { .. }
            | PlatformWalletError::EarlierOperationExecuted { .. }
            | PlatformWalletError::NewIdentityClassicalDashPayKeys { .. }
            | PlatformWalletError::IdentityUpdateKeysAlreadyHeld { .. } => {
                PlatformWalletFFIResultCode::ErrorUnknown
            }
            // Never reach this match either (`error_json_detail` returns them
            // first); listed with their own codes.
            PlatformWalletError::AssetLockRegistrationSlotMismatch { .. } => {
                PlatformWalletFFIResultCode::ErrorAssetLockRegistrationSlotMismatch
            }
            PlatformWalletError::IdentityKeysNotDerivedAtSlot { .. } => {
                PlatformWalletFFIResultCode::ErrorIdentityKeysNotDerivedAtSlot
            }
            PlatformWalletError::UnfinishedAssetLocks { .. } => {
                PlatformWalletFFIResultCode::ErrorUnfinishedAssetLocks
            }
        };
        PlatformWalletFFIResult::err(code, error.to_string()).with_consensus_of(&error)
    }
}

impl From<dashcore::consensus::encode::Error> for PlatformWalletFFIResult {
    fn from(error: dashcore::consensus::encode::Error) -> Self {
        PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorDeserialization,
            error.to_string(),
        )
    }
}

/// The BIP-39 passphrase a host passes as a C string, null for none, if it
/// can be the passphrase of a wallet that derives through a mnemonic
/// resolver ([`check_resolver_passphrase`]). Wallet creation and the
/// wallet-id lookup both read theirs through this, so they accept the same
/// passphrases the resolver does.
///
/// # Safety
/// `passphrase` must be null or point to a valid NUL-terminated C string that
/// outlives the returned borrow.
pub(crate) unsafe fn resolver_passphrase_from_c_str<'a>(
    passphrase: *const c_char,
) -> Result<&'a str, PlatformWalletFFIResult> {
    if passphrase.is_null() {
        return Ok("");
    }
    let passphrase = CStr::from_ptr(passphrase).to_str()?;
    check_resolver_passphrase(passphrase).map_err(|_| {
        PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!(
                "BIP-39 passphrase must be shorter than \
                 {PASSPHRASE_RESOLVER_BUFFER_CAPACITY} bytes"
            ),
        )
    })?;
    Ok(passphrase)
}

impl From<MnemonicResolveError> for PlatformWalletFFIResult {
    fn from(error: MnemonicResolveError) -> Self {
        let code = match error {
            MnemonicResolveError::InvalidMnemonicUtf8
            | MnemonicResolveError::InvalidPassphraseUtf8 => {
                PlatformWalletFFIResultCode::ErrorUtf8Conversion
            }
            MnemonicResolveError::MnemonicNotFound
            | MnemonicResolveError::MnemonicBufferTooSmall
            | MnemonicResolveError::MnemonicResolverFailed(_)
            | MnemonicResolveError::InvalidMnemonicLength(_)
            | MnemonicResolveError::PassphraseBufferTooSmall
            | MnemonicResolveError::PassphraseResolverFailed(_)
            | MnemonicResolveError::InvalidPassphraseLength(_)
            | MnemonicResolveError::PassphraseContainsNul => {
                PlatformWalletFFIResultCode::ErrorWalletOperation
            }
        };
        Self::err(code, error.to_string())
    }
}

impl From<std::ffi::NulError> for PlatformWalletFFIResult {
    fn from(e: std::ffi::NulError) -> Self {
        Self::err(
            PlatformWalletFFIResultCode::ErrorUtf8Conversion,
            format!("string contained an interior NUL byte: {e}"),
        )
    }
}

impl From<std::str::Utf8Error> for PlatformWalletFFIResult {
    fn from(e: std::str::Utf8Error) -> Self {
        Self::err(
            PlatformWalletFFIResultCode::ErrorUtf8Conversion,
            format!("invalid UTF-8: {e}"),
        )
    }
}

impl From<std::string::FromUtf8Error> for PlatformWalletFFIResult {
    fn from(e: std::string::FromUtf8Error) -> Self {
        Self::err(
            PlatformWalletFFIResultCode::ErrorUtf8Conversion,
            format!("invalid UTF-8: {e}"),
        )
    }
}

impl From<bs58::decode::Error> for PlatformWalletFFIResult {
    fn from(e: bs58::decode::Error) -> Self {
        Self::err(
            PlatformWalletFFIResultCode::ErrorInvalidIdentifier,
            format!("base58 decode failed: {e}"),
        )
    }
}

impl From<hex::FromHexError> for PlatformWalletFFIResult {
    fn from(e: hex::FromHexError) -> Self {
        Self::err(
            PlatformWalletFFIResultCode::ErrorInvalidIdentifier,
            format!("hex decode failed: {e}"),
        )
    }
}

impl From<serde_json::Error> for PlatformWalletFFIResult {
    fn from(e: serde_json::Error) -> Self {
        let code = if e.is_data() || e.is_syntax() {
            PlatformWalletFFIResultCode::ErrorDeserialization
        } else {
            PlatformWalletFFIResultCode::ErrorSerialization
        };
        Self::err(code, format!("JSON error: {e}"))
    }
}

impl From<bincode::error::EncodeError> for PlatformWalletFFIResult {
    fn from(e: bincode::error::EncodeError) -> Self {
        Self::err(
            PlatformWalletFFIResultCode::ErrorSerialization,
            format!("bincode encode failed: {e}"),
        )
    }
}

impl From<bincode::error::DecodeError> for PlatformWalletFFIResult {
    fn from(e: bincode::error::DecodeError) -> Self {
        Self::err(
            PlatformWalletFFIResultCode::ErrorDeserialization,
            format!("bincode decode failed: {e}"),
        )
    }
}

impl From<dpp::ProtocolError> for PlatformWalletFFIResult {
    fn from(e: dpp::ProtocolError) -> Self {
        let msg = e.to_string();
        // The signer's typed SigningKeyUnavailable completion rides the
        // stable machine prefix at the START of the `ProtocolError::Generic`
        // payload (dashpay/platform#4060 finding 7) — restore the typed code
        // FIRST, before any of the loose keyword sniffs below can misroute
        // it. Match the Generic payload STRUCTURALLY and require the marker at
        // position 0: a foreign signer that only mentions the token somewhere
        // in a human-readable message (`contains`), or that nests it in
        // another variant's Display, must NOT be reclassified as the typed
        // key-unavailable code (dashpay/platform#4183 review).
        let is_key_unavailable = matches!(
            &e,
            dpp::ProtocolError::Generic(s)
                if s.starts_with(rs_sdk_ffi::DASH_SDK_SIGNER_ERR_KEY_UNAVAILABLE_PREFIX)
        );
        let code = if is_key_unavailable {
            PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable
        } else if msg.contains("identifier") {
            PlatformWalletFFIResultCode::ErrorInvalidIdentifier
        } else if msg.contains("deserialization") || msg.contains("decode") {
            PlatformWalletFFIResultCode::ErrorDeserialization
        } else if msg.contains("serialization") || msg.contains("encode") {
            PlatformWalletFFIResultCode::ErrorSerialization
        } else {
            PlatformWalletFFIResultCode::ErrorWalletOperation
        };
        Self::err(code, format!("DPP protocol error: {msg}"))
    }
}

impl From<&str> for PlatformWalletFFIResult {
    fn from(e: &str) -> Self {
        Self::err(PlatformWalletFFIResultCode::ErrorInvalidParameter, e)
    }
}

impl From<String> for PlatformWalletFFIResult {
    fn from(e: String) -> Self {
        Self::err(PlatformWalletFFIResultCode::ErrorInvalidParameter, e)
    }
}

impl From<key_wallet::bip32::Error> for PlatformWalletFFIResult {
    fn from(e: key_wallet::bip32::Error) -> Self {
        Self::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            format!("bip32 derivation failed: {e}"),
        )
    }
}

impl From<key_wallet::Error> for PlatformWalletFFIResult {
    fn from(e: key_wallet::Error) -> Self {
        Self::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            format!("key-wallet error: {e}"),
        )
    }
}

impl From<dashcore::address::Error> for PlatformWalletFFIResult {
    fn from(e: dashcore::address::Error) -> Self {
        Self::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("address parse failed: {e}"),
        )
    }
}

impl From<dashcore::key::Error> for PlatformWalletFFIResult {
    fn from(e: dashcore::key::Error) -> Self {
        Self::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("dashcore key error: {e}"),
        )
    }
}

impl From<dpp::platform_value::Error> for PlatformWalletFFIResult {
    fn from(e: dpp::platform_value::Error) -> Self {
        Self::err(
            PlatformWalletFFIResultCode::ErrorSerialization,
            format!("platform_value error: {e}"),
        )
    }
}

impl From<platform_wallet::changeset::PersistenceError> for PlatformWalletFFIResult {
    fn from(e: platform_wallet::changeset::PersistenceError) -> Self {
        Self::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            format!("persistence error: {e}"),
        )
    }
}

impl From<Box<dyn std::error::Error + Send + Sync>> for PlatformWalletFFIResult {
    fn from(e: Box<dyn std::error::Error + Send + Sync>) -> Self {
        Self::err(
            PlatformWalletFFIResultCode::ErrorUnknown,
            format!("unclassified error: {e}"),
        )
    }
}

impl From<anyhow::Error> for PlatformWalletFFIResult {
    fn from(e: anyhow::Error) -> Self {
        Self::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            e.to_string(),
        )
    }
}

/// Render a caught panic payload as a human-readable string.
fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<non-string panic payload>".to_string()
    }
}

/// Run an FFI export body under [`std::panic::catch_unwind`], converting a panic into the
/// operation's contract-appropriate result `code` (with `guidance` appended to the message)
/// instead of letting it reach the `extern "C"` frame.
///
/// A Rust panic cannot unwind through a C ABI boundary: it aborts the process. The JNI layer
/// wraps its calls in `support::guard` (which catches panics and raises a Java exception), but
/// that guard sits on the FAR side of this `extern "C"` export, so it never sees the unwind — the
/// process is already gone. `block_on_worker` makes this reachable rather than theoretical: it
/// `.expect`s on the tokio `JoinError`, so any panic inside the proving future (Halo 2 synthesis,
/// note bookkeeping, the SDK) re-panics right here inside the export.
///
/// The `code` must be chosen per operation to preserve that operation's result contract — a
/// panic can strike after side effects (note reservation, a broadcast) have happened, so the
/// outcome is genuinely ambiguous and the code must never promise a definitive failure. See
/// `shielded_send::catch_spend_panic` and the per-export call sites.
///
/// `payment` is the payment class the panic result carries, chosen the same way: a payment
/// export passes `Some((PaymentDelivery::MaybeSent, false))`, because its panic may come after
/// a reservation or a broadcast; a read or another export that sends nothing passes `None` and
/// keeps the [`PlatformWalletFFIPaymentDelivery::Unknown`] of [`PlatformWalletFFIResult::err`].
///
/// NOTE: this guard is only effective where panics unwind. The Android (`*-android`) and
/// host/test profiles build with `panic = "unwind"`, so it works there; the iOS profiles
/// (`dev-ios` / `release-ios`) build with `panic = "abort"` as part of their staticlib size
/// tuning (see the workspace `Cargo.toml` profile comments), so on iOS a panic still aborts the
/// process before this guard can see it.
pub(crate) fn catch_panic_to_code(
    operation: &str,
    code: PlatformWalletFFIResultCode,
    payment: Option<(PaymentDelivery, bool)>,
    guidance: &str,
    body: impl FnOnce() -> PlatformWalletFFIResult,
) -> PlatformWalletFFIResult {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        Ok(result) => result,
        Err(payload) => {
            let result = PlatformWalletFFIResult::err(
                code,
                format!(
                    "{operation} panicked: {}. {guidance}",
                    panic_payload_message(payload.as_ref())
                ),
            );
            match payment {
                Some(class) => result.with_payment_class(class),
                None => result,
            }
        }
    }
}

/// Post-panic guidance for the asset-lock funding exports. Paired with
/// `ErrorTransactionBroadcastUnconfirmed` in [`catch_funding_panic`].
pub(crate) const FUNDING_PANIC_GUIDANCE: &str =
    "The asset lock may or may not have been broadcast — do \
     NOT retry. Reconcile the original transaction, and resume a tracked lock via the resume \
     entry point, before submitting a replacement; a reservation that has expired proves nothing \
     about the outcome.";

/// [`catch_panic_to_code`] specialized for the asset-lock funding exports: every export that
/// builds, broadcasts, resumes or consumes an asset lock (identity registration and top-up,
/// platform-address and shielded funding, the seed pool, the invitation voucher, the bare
/// funded-proof build and the resume).
///
/// The panic is mapped to
/// [`PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed`], NOT to a definitive
/// failure code: a panic can strike after the asset-lock transaction reached the wire (broadcast
/// precedes the ChainLock wait, the Platform submit, and the bookkeeping), so the outcome
/// is genuinely ambiguous. That code's contract is exactly the conservative one this needs — the
/// host must not auto-retry, the funding UTXOs' reservation is still held (`ReservationToken` is
/// a plain id, not a drop-release guard, so the unwind does not free it and an immediate retry
/// fails at input selection instead of double-spending). That reservation expires without
/// telling the outcome, so the host reconciles the original transaction before a replacement;
/// a tracked lock is resumable through the flow's resume entry point. The result's payment class is the wallet's
/// [`platform_wallet::panicked_payment_class`]; this guard only marshals it. The report is
/// [`WritePanic::funding`], the one a funding on the shared write guard gives.
pub(crate) fn catch_funding_panic(
    operation: &str,
    body: impl FnOnce() -> PlatformWalletFFIResult,
) -> PlatformWalletFFIResult {
    let WritePanic {
        code,
        payment,
        guidance,
    } = WritePanic::funding();
    catch_panic_to_code(operation, code, Some(payment), guidance, body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dash_sdk::error::StateTransitionBroadcastError;
    use dpp::consensus::state::document::document_action_not_permitted_error::{
        DocumentActionNotPermittedError, DocumentActionRefusal,
    };
    use dpp::consensus::state::identity::IdentityInsufficientBalanceError;
    use dpp::consensus::state::state_error::StateError;

    use platform_wallet::spv::MasternodeListNotCurrentError::{
        BehindTip, Disabled, NotRunning, Syncing, TipStale,
    };
    use platform_wallet::wallet::identity::network::KeyDisableRefusal;
    use std::ffi::CStr;

    #[test]
    fn should_name_the_reason_in_the_masternode_list_unavailable_message() {
        for reason in [
            Disabled,
            NotRunning,
            Syncing,
            BehindTip {
                list_height: 1,
                header_tip: 9,
            },
            TipStale { tip_time: 42 },
        ] {
            let mut result = PlatformWalletFFIResult::from(
                PlatformWalletError::MasternodeListUnavailable(reason),
            );
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorMasternodeListUnavailable
            );
            assert_eq!(result.code as i32, 46);
            assert!(!result.message.is_null());
            let message = unsafe { CStr::from_ptr(result.message) }
                .to_string_lossy()
                .into_owned();
            unsafe { platform_wallet_ffi_result_free(&mut result) };
            assert!(message.contains(&reason.to_string()), "{message}");
        }
    }

    /// A failure a host detects after a reported success crosses back with
    /// the class Rust gives its own handback failures, under the host's code
    /// and message: the host never picks the class.
    /// The output of a paid call that cannot be handed back carries the
    /// handback class under the caller's code, whether encoding it failed or
    /// its text holds a NUL.
    #[test]
    fn should_class_a_paid_output_that_cannot_be_handed_back_as_a_handback_failure() {
        let expected = PlatformWalletFFIResult::handback_failure(
            PlatformWalletFFIResultCode::ErrorSerialization,
            "",
        );
        let encoded: Result<(), PlatformWalletFFIResult> = paid_output(
            Err::<(), _>("no encoding"),
            PlatformWalletFFIResultCode::ErrorSerialization,
            "the outcome",
        );
        let encoded = encoded.expect_err("a failed encoding");
        assert_eq!(
            encoded.code,
            PlatformWalletFFIResultCode::ErrorSerialization
        );
        assert_eq!(encoded.payment_delivery, expected.payment_delivery);
        assert_eq!(encoded.retryable, expected.retryable);

        let with_nul =
            paid_output_c_string("a\0b".to_string(), "the outcome").expect_err("an interior NUL");
        assert_eq!(
            with_nul.code,
            PlatformWalletFFIResultCode::ErrorUtf8Conversion
        );
        assert_eq!(with_nul.payment_delivery, expected.payment_delivery);
        assert_eq!(with_nul.retryable, expected.retryable);

        let written = paid_output_c_string("ok".to_string(), "the outcome").expect("no NUL");
        let written = unsafe { CString::from_raw(written) };
        assert_eq!(written.to_str().unwrap(), "ok");
    }

    #[test]
    fn should_give_a_host_detected_handback_failure_the_wallets_class_under_a_fixed_failure_code() {
        let message = CString::new("output could not be decoded").unwrap();
        let mut from_host = unsafe { platform_wallet_ffi_handback_failure(message.as_ptr()) };
        let from_rust = PlatformWalletFFIResult::handback_failure(
            PlatformWalletFFIResultCode::ErrorDeserialization,
            "output could not be decoded",
        );
        // The host cannot choose the code, so it can never be `Success`.
        assert_eq!(
            from_host.code,
            PlatformWalletFFIResultCode::ErrorDeserialization
        );
        assert_eq!(from_host.payment_delivery, from_rust.payment_delivery);
        assert_eq!(from_host.retryable, from_rust.retryable);
        assert_eq!(
            from_host.held_asset_lock.txid,
            from_rust.held_asset_lock.txid
        );
        assert_eq!(
            unsafe { CStr::from_ptr(from_host.message) }
                .to_str()
                .unwrap(),
            "output could not be decoded"
        );
        unsafe { platform_wallet_ffi_result_free(&mut from_host) };

        let mut without_message = unsafe { platform_wallet_ffi_handback_failure(std::ptr::null()) };
        assert_eq!(
            without_message.code,
            PlatformWalletFFIResultCode::ErrorDeserialization
        );
        assert_eq!(without_message.payment_delivery, from_rust.payment_delivery);
        assert_eq!(
            unsafe { CStr::from_ptr(without_message.message) }
                .to_str()
                .unwrap(),
            ""
        );
        unsafe { platform_wallet_ffi_result_free(&mut without_message) };
    }
    use dash_sdk::Error as SdkError;
    use dpp::address_funds::PlatformAddress;
    use dpp::consensus::basic::{BasicError, UnsupportedVersionError};
    use dpp::consensus::state::address_funds::AddressInvalidNonceError;
    use dpp::consensus::state::token::TokenOncePerIdentityDistributionAlreadyClaimedError;
    use dpp::prelude::Identifier;
    use dpp::ProtocolError;
    use key_wallet::account::StandardAccountType;
    use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
    use std::time::Duration;

    fn document_refusal(seed: u8, reason: DocumentActionRefusal) -> ConsensusError {
        DocumentActionNotPermittedError::new(
            Identifier::new([seed; 32]),
            "page".into(),
            "replace".into(),
            Identifier::new([seed + 1; 32]),
            reason,
        )
        .into()
    }

    #[test]
    fn should_carry_the_detail_of_a_refused_document_write() {
        let verdict = document_refusal(0, DocumentActionRefusal::FieldsNotGranted);
        let source = || PlatformWalletError::Sdk(broadcast_rejection(verdict.clone()));
        let expected = source().to_string();
        for error in [
            source(),
            PlatformWalletError::PaymentAlreadyDispatched {
                held_lock: None,
                source: Box::new(source()),
            },
        ] {
            let result: PlatformWalletFFIResult = error.into();
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorUnknown);
            assert_eq!(result.consensus_code, 40156);
            assert_eq!(message_of(&result), expected);
            assert_eq!(
                result.consensus_detail(),
                consensus_error_detail_c_string(&verdict).as_deref()
            );
        }
    }

    #[test]
    fn should_give_no_detail_for_other_failures() {
        let refusal = broadcast_rejection(document_refusal(0, DocumentActionRefusal::NotPermitted));
        let unconfirmed = PlatformWalletError::Sdk(SdkError::StateTransitionResultUnconfirmed(
            Box::new(refusal),
        ));
        for (result, code) in [
            (PlatformWalletFFIResult::ok(), 0),
            (PlatformWalletFFIResult::success_with_message("ok"), 0),
            (
                PlatformWalletFFIResult::err(PlatformWalletFFIResultCode::ErrorUnknown, "other"),
                0,
            ),
            (
                PlatformWalletError::Sdk(broadcast_rejection(already_claimed())).into(),
                40722,
            ),
            (unconfirmed.into(), 0),
        ] {
            assert_eq!(result.consensus_code, code);
            assert!(result.consensus_detail().is_none());
        }
    }

    mod consensus_detail_ownership {
        use super::*;

        #[test]
        fn should_free_the_detail_once() {
            let verdict = document_refusal(0, DocumentActionRefusal::NotPermitted);
            let mut result =
                PlatformWalletFFIResult::err(PlatformWalletFFIResultCode::ErrorUnknown, "refused")
                    .with_consensus_error(&verdict);
            assert!(result.consensus_detail().is_some());
            for _ in 0..2 {
                unsafe { platform_wallet_ffi_result_free(&mut result) };
                assert!(result.message.is_null());
                assert!(result.consensus_detail.is_null());
            }
        }

        #[test]
        fn should_replace_the_detail_when_a_result_is_stamped_again() {
            let a = document_refusal(0, DocumentActionRefusal::FieldsNotGranted);
            let b = document_refusal(2, DocumentActionRefusal::NotPermitted);
            let other = already_claimed();
            let steps = [
                (&a, 40156, Some(&a)),
                (&b, 40156, Some(&b)),
                (&other, 40722, None),
                (&a, 40156, Some(&a)),
                (&b, 40156, Some(&b)),
                (&ConsensusError::DefaultError, 40156, Some(&b)),
            ];
            for explicit_free in [false, true] {
                for end in 1..=steps.len() {
                    let mut result = PlatformWalletFFIResult::err(
                        PlatformWalletFFIResultCode::ErrorUnknown,
                        "refused",
                    );
                    for &(verdict, code, expected) in &steps[..end] {
                        result = result.with_consensus_error(verdict);
                        assert_eq!(result.consensus_code, code);
                        assert_eq!(
                            result.consensus_detail(),
                            expected
                                .and_then(consensus_error_detail_c_string)
                                .as_deref()
                        );
                    }
                    if explicit_free {
                        unsafe { platform_wallet_ffi_result_free(&mut result) };
                    }
                }
            }
        }
    }

    /// A refusal that followed a dispatch keeps its source's code and
    /// message (here the key-unavailable code 31 the host routes to key
    /// repair) and carries the held lock of its own class.
    #[test]
    fn should_keep_the_source_code_of_a_refusal_after_dispatch() {
        let out_point = dashcore::OutPoint::new(dashcore::Txid::from_byte_array([9; 32]), 2);
        let source = || {
            PlatformWalletError::Sdk(SdkError::Protocol(ProtocolError::Generic(format!(
                "{}no private key",
                platform_wallet::error::SIGNER_KEY_UNAVAILABLE_PREFIX
            ))))
        };
        let mut result: PlatformWalletFFIResult = PlatformWalletError::PaymentAlreadyDispatched {
            held_lock: Some(out_point),
            source: Box::new(source()),
        }
        .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::LockHeld
        );
        assert_eq!(result.held_asset_lock.vout, 2);
        assert!(!result.retryable);
        unsafe { platform_wallet_ffi_result_free(&mut result) };
    }

    /// A panic in a read or another export that sends nothing keeps the
    /// unclassified result of `err`: no wallet error decided its class.
    #[test]
    fn catch_panic_to_code_without_a_class_reports_unknown() {
        let result = catch_panic_to_code(
            "read",
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            None,
            "Nothing was sent.",
            || panic!("read panicked"),
        );

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::Unknown
        );
        assert!(!result.retryable);
    }

    /// A panic in a payment export carries the class its caller chose.
    #[test]
    fn catch_panic_to_code_with_a_class_stamps_it() {
        let result = catch_panic_to_code(
            "payment",
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
            Some((PaymentDelivery::MaybeSent, false)),
            "Do not retry.",
            || panic!("payment panicked"),
        );

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::MaybeSent
        );
        assert!(!result.retryable);
        assert_eq!(result.held_asset_lock.txid, [0; 32]);
        assert_eq!(result.held_asset_lock.vout, 0);
    }

    #[test]
    fn should_keep_no_usable_signing_key_on_its_former_code_with_the_context_in_the_message() {
        let identity_id = Identifier::from([7; 32]);
        let mut result = PlatformWalletFFIResult::from(PlatformWalletError::NoUsableSigningKey {
            identity_id,
            purposes: vec![dpp::identity::Purpose::AUTHENTICATION],
            security_levels: vec![dpp::identity::SecurityLevel::CRITICAL],
            key_types: vec![dpp::identity::KeyType::ECDSA_SECP256K1],
            transition: "an identity update".to_string(),
        });
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorUnknown);
        let message = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        let identity = format!("{identity_id}");
        for part in [
            identity.as_str(),
            "AUTHENTICATION",
            "CRITICAL",
            "ECDSA_SECP256K1",
            "an identity update",
        ] {
            assert!(message.contains(part), "{message}");
        }
    }

    #[test]
    fn ok_has_null_message() {
        let r = PlatformWalletFFIResult::ok();
        assert_eq!(r.code, PlatformWalletFFIResultCode::Success);
        assert!(r.message.is_null());
    }

    #[test]
    fn err_carries_message() {
        let mut r =
            PlatformWalletFFIResult::err(PlatformWalletFFIResultCode::ErrorDeserialization, "boom");
        assert_ne!(r.code, PlatformWalletFFIResultCode::Success);
        assert!(!r.message.is_null());
        unsafe { platform_wallet_ffi_result_free(&mut r) };
        assert!(r.message.is_null());
    }

    #[test]
    fn free_is_idempotent() {
        let mut r = PlatformWalletFFIResult::err(PlatformWalletFFIResultCode::ErrorUnknown, "x");
        unsafe {
            platform_wallet_ffi_result_free(&mut r);
            platform_wallet_ffi_result_free(&mut r);
        }
        assert!(r.message.is_null());
    }

    #[test]
    fn nul_in_message_is_replaced() {
        let r = PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorUnknown,
            "before\0after",
        );
        assert!(!r.message.is_null());
    }

    /// The three "can't-select-inputs" wallet variants (`NoSpendableInputs`,
    /// `OnlyOutputAddressesFunded`, `OnlyDustInputs`) all map to the dedicated
    /// `ErrorNoSelectableInputs` FFI code rather than flattening to
    /// `ErrorUnknown`, and the typed Display rendering survives across the
    /// boundary so callers can distinguish the underlying cause from the
    /// message string.
    #[test]
    fn no_selectable_inputs_maps_to_dedicated_code() {
        use dpp::address_funds::PlatformAddress;

        let cases: Vec<PlatformWalletError> = vec![
            PlatformWalletError::NoSpendableInputs {
                account_type: StandardAccountType::BIP44Account,
                account_index: 0,
                context: "wallet empty in test".to_string(),
            },
            PlatformWalletError::OnlyOutputAddressesFunded {
                funded_outputs: Vec::<PlatformAddress>::new(),
                sub_min_count: 0,
                sub_min_aggregate: 0,
                min_input_amount: 1_000,
            },
            PlatformWalletError::OnlyDustInputs {
                sub_min_count: 3,
                sub_min_aggregate: 500,
                min_input_amount: 1_000,
            },
        ];

        for err in cases {
            let rendered = err.to_string();
            let result: PlatformWalletFFIResult = err.into();
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorNoSelectableInputs,
                "variant should map to ErrorNoSelectableInputs (rendered: {rendered})"
            );
            assert!(!result.message.is_null());
            let msg = unsafe { std::ffi::CStr::from_ptr(result.message) }
                .to_string_lossy()
                .into_owned();
            assert_eq!(
                msg, rendered,
                "Display payload must survive the FFI boundary verbatim"
            );
        }
    }

    #[test]
    fn atomic_core_insufficient_funds_maps_to_dedicated_code() {
        for account_type in [
            AccountTypePreference::BIP44,
            AccountTypePreference::BIP32,
            AccountTypePreference::CoinJoin,
        ] {
            let result: PlatformWalletFFIResult = PlatformWalletError::CoreInsufficientFunds {
                account_type,
                account_index: 0,
                available: Some(0),
                required: None,
            }
            .into();
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorCoreInsufficientFunds
            );
        }
    }

    /// A pooled shortfall is the same thing to a host as a single-account one —
    /// "this wallet cannot cover the payment" — so it deliberately rides the
    /// SAME code rather than making every host learn a second value. Pin that,
    /// since splitting it later would silently reclassify the most common send
    /// failure on the pooled (default) path.
    #[test]
    fn pooled_insufficient_funds_shares_the_single_account_code() {
        let result: PlatformWalletFFIResult = PlatformWalletError::CorePooledInsufficientFunds {
            sources: vec![
                AccountTypePreference::BIP44,
                AccountTypePreference::BIP32,
                AccountTypePreference::AllDashpayReceivingFunds,
            ],
            available: Some(1_000),
            required: Some(2_000),
        }
        .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorCoreInsufficientFunds
        );
    }

    /// Core funds awaiting finality have no code of their own yet and cross as
    /// the insufficient-funds one. The message is what tells a host to wait,
    /// so it must cross verbatim with the waiting duffs in it.
    #[test]
    fn funds_awaiting_finality_share_the_core_insufficient_funds_code() {
        let error = PlatformWalletError::CoreFundsAwaitingFinality { waiting: 900_000 };
        let rendered = error.to_string();
        assert!(
            rendered.contains("awaiting finality") && rendered.contains("900000"),
            "the message must say the funds are waiting and how much: {rendered}"
        );

        let result: PlatformWalletFFIResult = error.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorCoreInsufficientFunds
        );
        let message = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(message, rendered);
    }

    /// A caller-argument rejection raised BELOW the FFI boundary must reach the
    /// host as the same parameter error the boundary itself returns — not as a
    /// not-found, and not through the `ErrorUnknown` catch-all.
    #[test]
    fn invalid_parameter_maps_to_the_parameter_code() {
        let result: PlatformWalletFFIResult =
            PlatformWalletError::InvalidParameter("names a set of accounts".to_string()).into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
    }

    #[test]
    fn asset_lock_recovery_failures_map_to_stable_codes() {
        use dashcore::OutPoint;
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

        let out_point = OutPoint::null();
        let cases = [
            (
                PlatformWalletError::AssetLockNotTracked(out_point),
                PlatformWalletFFIResultCode::ErrorAssetLockNotTracked,
            ),
            (
                PlatformWalletError::UnfinishedAssetLockNotNamed(out_point),
                PlatformWalletFFIResultCode::ErrorAssetLockNotTracked,
            ),
            (
                PlatformWalletError::AssetLockAlreadyConsumed(out_point),
                PlatformWalletFFIResultCode::ErrorAssetLockAlreadyConsumed,
            ),
            (
                PlatformWalletError::EarlierAssetLocksUsed {
                    out_points: vec![out_point],
                },
                PlatformWalletFFIResultCode::ErrorAssetLockAlreadyConsumed,
            ),
            (
                PlatformWalletError::AssetLockConsumptionUnknown(out_point),
                PlatformWalletFFIResultCode::ErrorAssetLockConsumptionUnknown,
            ),
            (
                PlatformWalletError::AssetLockFundingMismatch {
                    out_point,
                    expected_funding_type: AssetLockFundingType::IdentityRegistration,
                    expected_identity_index: 1,
                    actual_funding_type: AssetLockFundingType::IdentityTopUp,
                    actual_identity_index: 1,
                },
                PlatformWalletFFIResultCode::ErrorAssetLockFundingMismatch,
            ),
        ];
        for (error, expected) in cases {
            let result: PlatformWalletFFIResult = error.into();
            assert_eq!(result.code, expected);
        }
    }

    /// The asset-lock coin-selection shortfall must cross the FFI boundary as
    /// the dedicated `ErrorAssetLockInsufficientFunds` (29) code — NOT
    /// `ErrorUnknown` (99) as it did before this arm existed
    /// (dashpay/platform#4073) — and its structured `available`/`required`
    /// duffs must survive verbatim in the message so hosts can parse the
    /// amounts.
    #[test]
    fn asset_lock_insufficient_funds_maps_to_dedicated_code() {
        let err = PlatformWalletError::AssetLockInsufficientFunds {
            available: 18_000_000,
            required: 100_000_000,
        };
        let rendered = err.to_string();
        // Guard the exact text hosts (dash-wallet) substring-match on.
        assert!(
            rendered.contains("asset lock coin selection is short"),
            "shortfall Display text changed — coordinate dash-wallet's matcher \
             (rendered: {rendered})"
        );
        let result: PlatformWalletFFIResult = err.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAssetLockInsufficientFunds,
            "must not flatten to ErrorUnknown(99) (rendered: {rendered})"
        );
        assert_ne!(
            result.code as i32,
            PlatformWalletFFIResultCode::ErrorUnknown as i32
        );
        assert!(!result.message.is_null());
        let msg = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            msg, rendered,
            "structured available/required duffs must survive the FFI boundary verbatim"
        );

        let result: PlatformWalletFFIResult =
            PlatformWalletError::AssetLockFundsAwaitingFinality { waiting: 600 }.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAssetLockInsufficientFunds,
            "funds awaiting finality share the shortfall code"
        );
    }

    /// A fee above the ceiling crosses with its own code and the fee and the
    /// ceiling as a JSON detail object, and as not sent. Code 94 is ABI,
    /// mirrored by hand in the Swift host enum.
    #[test]
    fn asset_lock_fee_above_ceiling_carries_the_fee_as_json() {
        let result: PlatformWalletFFIResult = PlatformWalletError::AssetLockFeeAboveCeiling {
            fee_duffs: 37_400,
            max_fee_duffs: 22_600,
        }
        .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAssetLockFeeAboveCeiling
        );
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorAssetLockFeeAboveCeiling as i32,
            94
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        let message = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        let detail: serde_json::Value = serde_json::from_str(&message).expect("JSON detail");
        assert_eq!(
            detail,
            serde_json::json!({"feeDuffs": 37_400, "maxFeeDuffs": 22_600})
        );
    }

    /// A fee above the limit of a transfer or withdrawal crosses with its own
    /// code and the fee and the limit as a JSON detail object, and as not
    /// sent. Code 116 is ABI, mirrored by hand in the Swift host enum.
    #[test]
    fn address_fee_above_limit_carries_the_fee_as_json() {
        let result: PlatformWalletFFIResult = PlatformWalletError::AddressFeeAboveLimit {
            fee_credits: 54_180_000,
            max_fee_credits: 17_946_000,
        }
        .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAddressFeeAboveLimit
        );
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorAddressFeeAboveLimit as i32,
            116
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert!(!result.retryable);
        let message = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        let detail: serde_json::Value = serde_json::from_str(&message).expect("JSON detail");
        assert_eq!(
            detail,
            serde_json::json!({"feeCredits": 54_180_000, "maxFeeCredits": 17_946_000})
        );
    }

    /// A host that does not store `P2pqkh` addresses reads its own code, as not sent and not
    /// retryable. Code 107 is ABI, mirrored by hand in the Swift result enum.
    #[test]
    fn should_report_missing_p2pqkh_address_storage_by_its_own_code() {
        let result: PlatformWalletFFIResult =
            PlatformWalletError::P2pqkhAddressStorageUnsupported.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorP2pqkhAddressStorageUnsupported
        );
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorP2pqkhAddressStorageUnsupported as i32,
            107
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert!(!result.retryable);
    }

    /// A funding amount below what a new identity's keys need crosses with its own code, the
    /// amount and the minimum as a JSON detail object, as not sent and not retryable. Code 100
    /// is ABI, mirrored by hand in the host enums.
    #[test]
    fn should_carry_an_identity_funding_below_its_minimum_as_json() {
        let result: PlatformWalletFFIResult = PlatformWalletError::IdentityFundingBelowMinimum {
            funding_duffs: 250_000,
            minimum_duffs: 366_789,
        }
        .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorIdentityFundingBelowMinimum
        );
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorIdentityFundingBelowMinimum as i32,
            100
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert!(!result.retryable);
        let message = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        let detail: serde_json::Value = serde_json::from_str(&message).expect("JSON detail");
        assert_eq!(
            detail,
            serde_json::json!({"fundingDuffs": 250_000, "minimumDuffs": 366_789})
        );
    }

    /// The two refusals a pending operation causes cross with their own codes and the id of
    /// the earlier operation as a JSON detail object, as not sent and not retryable. Codes
    /// 101 and 102 are ABI, mirrored by hand in the host enums.
    #[test]
    fn should_carry_the_id_of_the_earlier_operation_as_json() {
        let id = "000102030405060708090a0b0c0d0e0f".to_string();
        for (error, code, number) in [
            (
                PlatformWalletError::PendingOperationInProgress {
                    operation: id.clone(),
                },
                PlatformWalletFFIResultCode::ErrorPendingOperationInProgress,
                101,
            ),
            (
                PlatformWalletError::EarlierOperationExecuted {
                    operation: id.clone(),
                },
                PlatformWalletFFIResultCode::ErrorEarlierOperationExecuted,
                102,
            ),
        ] {
            let mut result: PlatformWalletFFIResult = error.into();
            assert_eq!(result.code, code);
            assert_eq!(code as i32, number);
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::NotSent
            );
            assert!(!result.retryable);
            let message = unsafe { std::ffi::CStr::from_ptr(result.message) }
                .to_string_lossy()
                .into_owned();
            let detail: serde_json::Value = serde_json::from_str(&message).expect("JSON detail");
            assert_eq!(detail, serde_json::json!({ "operationId": id }));
            unsafe { platform_wallet_ffi_result_free(&mut result) };
        }
    }

    /// An earlier request that was closed with nothing to show whether it executed crosses with
    /// the wallet's message as it is, not a JSON detail: a host that does not know the code shows
    /// that message, which says what to check.
    #[test]
    fn should_carry_an_unattributed_earlier_operation_under_its_own_code_with_its_message() {
        let id = "000102030405060708090a0b0c0d0e0f".to_string();
        let error = PlatformWalletError::EarlierOperationUnattributed {
            operation: id.clone(),
        };
        let expected = error.to_string();

        let mut result: PlatformWalletFFIResult = error.into();

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorEarlierOperationUnattributed
        );
        assert_eq!(result.code as i32, 134);
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert!(!result.retryable);
        let message = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        assert_eq!(message, expected);
        for part in [id.as_str(), "may have executed", "Check the balance"] {
            assert!(message.contains(part), "{message}");
        }
        assert!(serde_json::from_str::<serde_json::Value>(&message).is_err());
    }

    /// A store of pending operations that cannot be used, and an operation that was not
    /// given up on, cross with their own codes (103, 104) as not sent and not retryable.
    #[test]
    fn should_map_the_pending_operation_store_and_abandon_refusals_to_their_codes() {
        for (error, code, number) in [
            (
                PlatformWalletError::PendingOperationStore("unavailable".to_string()),
                PlatformWalletFFIResultCode::ErrorPendingOperationStore,
                103,
            ),
            (
                PlatformWalletError::PendingOperationNotAbandoned {
                    operation: "00".to_string(),
                    reason: "not acknowledged".to_string(),
                },
                PlatformWalletFFIResultCode::ErrorPendingOperationNotAbandoned,
                104,
            ),
        ] {
            let mut result: PlatformWalletFFIResult = error.into();
            assert_eq!(result.code, code);
            assert_eq!(code as i32, number);
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::NotSent
            );
            assert!(!result.retryable);
            unsafe { platform_wallet_ffi_result_free(&mut result) };
        }
    }

    /// A tracked lock and the string its outpoint crosses as in the JSON details of codes 114
    /// and 115: `OutPoint`'s `Display`, `txid:vout` with the txid in display order (its bytes
    /// reversed), so the first txid byte is written last.
    fn registration_lock_out_point() -> (dashcore::OutPoint, String) {
        let mut txid = [0; 32];
        txid[0] = 0xab;
        let out_point = dashcore::OutPoint::new(dashcore::Txid::from_byte_array(txid), 3);
        (out_point, format!("{}ab:3", "0".repeat(62)))
    }

    /// The JSON detail a result carries as its message.
    fn json_detail(result: &PlatformWalletFFIResult) -> serde_json::Value {
        let message = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        serde_json::from_str(&message).expect("JSON detail")
    }

    /// A registration lock resumed for another slot than the one it was built for crosses with
    /// its own code, the lock's outpoint and both slots as a JSON detail object, as not sent and
    /// not retryable. Code 114 is ABI, mirrored by hand in the host enums.
    #[test]
    fn should_carry_a_registration_lock_resumed_for_another_slot_as_json() {
        let (out_point, rendered_out_point) = registration_lock_out_point();
        assert_eq!(out_point.to_string(), rendered_out_point);
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorAssetLockRegistrationSlotMismatch as i32,
            114
        );
        let mut result: PlatformWalletFFIResult =
            PlatformWalletError::AssetLockRegistrationSlotMismatch {
                out_point,
                recorded_identity_index: 2,
                requested_identity_index: 5,
            }
            .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAssetLockRegistrationSlotMismatch
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert!(!result.retryable);
        assert_eq!(result.held_asset_lock.txid, [0; 32]);
        assert_eq!(result.held_asset_lock.vout, 0);
        assert_eq!(
            json_detail(&result),
            serde_json::json!({
                "outPoint": rendered_out_point,
                "recordedIdentityIndex": 2,
                "requestedIdentityIndex": 5,
            })
        );
        unsafe { platform_wallet_ffi_result_free(&mut result) };
    }

    /// Keys of a resumed registration that are not the keys the wallet derives at the lock's
    /// slot cross with their own code, the lock's outpoint, the slot and the key ids as a JSON
    /// detail object, and never as retryable. The wallet names the lock as held while a resume
    /// can take it on (`LockHeld`, the lock carried on the result); unwrapped, the refusal is
    /// not sent. Code 115 is ABI, mirrored by hand in the host enums.
    #[test]
    fn should_carry_keys_not_derived_at_the_lock_slot_as_json_with_the_lock_held() {
        let (out_point, rendered_out_point) = registration_lock_out_point();
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorIdentityKeysNotDerivedAtSlot as i32,
            115
        );
        let refusal = || PlatformWalletError::IdentityKeysNotDerivedAtSlot {
            out_point,
            identity_index: 2,
            key_ids: vec![0, 3],
        };
        let expected_detail = serde_json::json!({
            "outPoint": rendered_out_point,
            "identityIndex": 2,
            "keyIds": [0, 3],
        });

        let mut held: PlatformWalletFFIResult = PlatformWalletError::PaymentAlreadyDispatched {
            held_lock: Some(out_point),
            source: Box::new(refusal()),
        }
        .into();
        assert_eq!(
            held.code,
            PlatformWalletFFIResultCode::ErrorIdentityKeysNotDerivedAtSlot
        );
        assert_eq!(
            held.payment_delivery,
            PlatformWalletFFIPaymentDelivery::LockHeld
        );
        assert_eq!(held.held_asset_lock.txid, out_point.txid.to_byte_array());
        assert_eq!(held.held_asset_lock.vout, 3);
        assert!(!held.retryable);
        assert_eq!(json_detail(&held), expected_detail);
        unsafe { platform_wallet_ffi_result_free(&mut held) };

        let mut not_sent: PlatformWalletFFIResult = refusal().into();
        assert_eq!(
            not_sent.code,
            PlatformWalletFFIResultCode::ErrorIdentityKeysNotDerivedAtSlot
        );
        assert_eq!(
            not_sent.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert!(!not_sent.retryable);
        assert_eq!(not_sent.held_asset_lock.txid, [0; 32]);
        assert_eq!(json_detail(&not_sent), expected_detail);
        unsafe { platform_wallet_ffi_result_free(&mut not_sent) };
    }

    /// A payment refused beside unfinished locks crosses with its own code and every one of them
    /// as a JSON detail object. The top-up lock a resume pays with is held; with none the refusal is
    /// not sent. Never retryable. Code 132 is ABI, mirrored by hand in the host enums.
    #[test]
    fn should_carry_every_unfinished_lock_as_json_and_hold_the_top_up_to_resume() {
        let (out_point, rendered_out_point) = registration_lock_out_point();
        let mut first = out_point;
        first.vout = 1;
        let rendered_first = first.to_string();
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorUnfinishedAssetLocks as i32,
            132
        );
        for (top_up_to_resume, delivery, held) in [
            (
                Some(out_point),
                PlatformWalletFFIPaymentDelivery::LockHeld,
                (out_point.txid.to_byte_array(), 3),
            ),
            (
                None,
                PlatformWalletFFIPaymentDelivery::NotSent,
                ([0; 32], 0),
            ),
        ] {
            let mut result: PlatformWalletFFIResult = PlatformWalletError::UnfinishedAssetLocks {
                out_points: vec![first, out_point],
                top_up_to_resume,
            }
            .into();
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorUnfinishedAssetLocks
            );
            assert_eq!(result.payment_delivery, delivery);
            assert_eq!(
                (result.held_asset_lock.txid, result.held_asset_lock.vout),
                held
            );
            assert!(!result.retryable);
            assert_eq!(
                json_detail(&result),
                serde_json::json!({ "outPoints": [rendered_first, rendered_out_point] })
            );
            unsafe { platform_wallet_ffi_result_free(&mut result) };
        }
    }

    /// Keys the network admits that the SDK's pinned version cannot build cross as the SDK's
    /// own pinned refusal (75); a wallet removed while a new identity's keys were stored as the
    /// lifecycle refusal (`NotFound`); the classical DashPay pair a new identity no longer
    /// registers as its own code (105), and an update adding a key the identity holds as its
    /// own (106), each with its JSON detail. All as not sent.
    #[test]
    fn should_map_the_new_identity_key_refusals_to_their_codes() {
        for (error, code) in [
            (
                PlatformWalletError::NewIdentityClassicalDashPayKeys {
                    key_ids: vec![4, 5],
                    network_version: 16,
                },
                PlatformWalletFFIResultCode::ErrorNewIdentityClassicalDashPayKeys,
            ),
            (
                PlatformWalletError::IdentityUpdateKeysAlreadyHeld {
                    identity_id: dpp::prelude::Identifier::from([7; 32]),
                    key_ids: vec![3],
                },
                PlatformWalletFFIResultCode::ErrorIdentityUpdateKeysAlreadyHeld,
            ),
            (
                PlatformWalletError::IdentityKeysNeedNewerSdkVersion {
                    sdk_version: 15,
                    network_version: 16,
                    active_from: 16,
                },
                PlatformWalletFFIResultCode::ErrorSdkPinnedBelowProtocolVersion,
            ),
            (
                PlatformWalletError::NewIdentityKeysRefused("refused".into()),
                PlatformWalletFFIResultCode::ErrorNewIdentityKeysRefused,
            ),
            (
                PlatformWalletError::DocumentTypeClosedToNewDocuments {
                    contract_id: Identifier::from([7; 32]),
                    document_type_name: "contactRequest".into(),
                },
                PlatformWalletFFIResultCode::ErrorDocumentTypeClosedToNewDocuments,
            ),
            (
                PlatformWalletError::IdentityKeysUpdateRefused("refused".into()),
                PlatformWalletFFIResultCode::ErrorIdentityKeysUpdateRefused,
            ),
            (
                KeyDisableRefusal::LastTransferKey { key_id: 3 }.into(),
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
            ),
            (
                PlatformWalletError::WalletRemovedBeforeKeysStored("w".into()),
                PlatformWalletFFIResultCode::NotFound,
            ),
        ] {
            let result: PlatformWalletFFIResult = error.into();
            assert_eq!(result.code, code);
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::NotSent
            );
        }
    }

    /// The classical DashPay pair a new identity no longer registers (105) and an update
    /// adding a key the identity holds (106) cross with their own codes, pinned as the hosts
    /// mirror the numbers, each with its stable JSON detail, not sent and not retryable as is.
    #[test]
    fn should_carry_the_new_identity_key_refusals_as_json_under_their_codes() {
        let detail = |result: &PlatformWalletFFIResult| -> serde_json::Value {
            let message = unsafe { std::ffi::CStr::from_ptr(result.message) }
                .to_string_lossy()
                .into_owned();
            serde_json::from_str(&message).expect("JSON detail")
        };
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorNewIdentityClassicalDashPayKeys as i32,
            105
        );
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorIdentityUpdateKeysAlreadyHeld as i32,
            106
        );

        let result: PlatformWalletFFIResult =
            PlatformWalletError::NewIdentityClassicalDashPayKeys {
                key_ids: vec![4, 5],
                network_version: 16,
            }
            .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorNewIdentityClassicalDashPayKeys
        );
        assert!(!result.retryable);
        assert_eq!(
            detail(&result),
            serde_json::json!({"keyIds": [4, 5], "networkVersion": 16})
        );

        let identity_id = dpp::prelude::Identifier::from([7; 32]);
        let result: PlatformWalletFFIResult = PlatformWalletError::IdentityUpdateKeysAlreadyHeld {
            identity_id,
            key_ids: vec![3],
        }
        .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorIdentityUpdateKeysAlreadyHeld
        );
        assert!(!result.retryable);
        assert_eq!(
            detail(&result),
            serde_json::json!({
                "identityId": identity_id.to_string(Encoding::Base58),
                "keyIds": [3],
            })
        );
    }

    /// The numeric value of `ErrorAssetLockInsufficientFunds` is ABI, mirrored
    /// by hand in the Swift and Kotlin host enums. Pin it so a future
    /// renumbering of the surrounding block cannot silently re-point a host's
    /// shortfall branch at some other error.
    #[test]
    fn asset_lock_insufficient_funds_code_is_pinned_at_29() {
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorAssetLockInsufficientFunds as i32,
            29,
            "code 29 is the asset-lock shortfall; hosts mirror the number, not the name"
        );
    }

    /// `WalletAlreadyExists` maps to the dedicated
    /// `ErrorWalletAlreadyExists` FFI code rather than flattening to
    /// `ErrorUnknown`, so multi-network wallet create/enable callers can
    /// branch on the typed code instead of substring-matching the Display
    /// text. The typed Display rendering still survives as the message.
    #[test]
    fn wallet_already_exists_maps_to_dedicated_code() {
        let err = PlatformWalletError::WalletAlreadyExists("wallet 0xdeadbeef".to_string());
        let rendered = err.to_string();
        let result: PlatformWalletFFIResult = err.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletAlreadyExists,
            "WalletAlreadyExists should map to ErrorWalletAlreadyExists (rendered: {rendered})"
        );
        assert!(!result.message.is_null());
        let msg = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            msg, rendered,
            "Display payload must survive the FFI boundary verbatim"
        );
    }

    /// The two shielded broadcast/wait variants map to their dedicated FFI
    /// codes through the blanket `From` impl rather than flattening to
    /// `ErrorUnknown`. The dedicated `shielded_send.rs` match owns the live
    /// path (it also writes `out_identity_id` on the unconfirmed code), but
    /// any future entry point propagating these via `?` / `.into()` must keep
    /// the typed code — these arms guarantee that. The typed Display rendering
    /// still survives as the message.
    #[test]
    fn shielded_broadcast_variants_map_to_dedicated_codes() {
        let failed = PlatformWalletError::ShieldedBroadcastFailed("relay rejected".to_string());
        let rendered = failed.to_string();
        let result: PlatformWalletFFIResult = failed.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedBroadcastFailed,
            "ShieldedBroadcastFailed should map to ErrorShieldedBroadcastFailed (rendered: {rendered})"
        );
        let msg = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(msg, rendered, "Display payload must survive verbatim");

        let unconfirmed = PlatformWalletError::ShieldedBroadcastUnconfirmed {
            identity_id: dpp::prelude::Identifier::from([7u8; 32]),
            reason: "result proof fetch failed".to_string(),
            refusal: None,
        };
        let rendered = unconfirmed.to_string();
        let result: PlatformWalletFFIResult = unconfirmed.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedBroadcastUnconfirmed,
            "ShieldedBroadcastUnconfirmed should map to ErrorShieldedBroadcastUnconfirmed (rendered: {rendered})"
        );
        let msg = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(msg, rendered, "Display payload must survive verbatim");

        let spend_unconfirmed = PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: "unshield",
            reason: "wait timed out".to_string(),
            refusal: None,
        };
        let rendered = spend_unconfirmed.to_string();
        let result: PlatformWalletFFIResult = spend_unconfirmed.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed,
            "ShieldedSpendUnconfirmed should map to ErrorShieldedSpendUnconfirmed (rendered: {rendered})"
        );
        let msg = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(msg, rendered, "Display payload must survive verbatim");
    }

    /// A failed CheckTx is one node's word: a signed write keeps the SDK error instead of
    /// folding it into text, so the host gets code 20 and must not submit again.
    #[test]
    fn should_report_a_failed_check_tx_as_unconfirmed_through_wallet_ffi() {
        use dash_sdk::dapi_client::transport::TransportError;
        use dash_sdk::dapi_client::DapiClientError;
        use dash_sdk::dapi_grpc::tonic::metadata::MetadataValue;
        use dash_sdk::dapi_grpc::tonic::Status;
        use dpp::platform_value::string_encoding::{encode, Encoding};
        use dpp::platform_value::{platform_value, Value};

        let cbor = |value: Value| value.to_cbor_buffer().expect("encode CBOR");
        let info = encode(
            &cbor(platform_value!({ "message": "storage: identity: drive failed" })),
            Encoding::Base64,
        );
        let mut status = Status::internal("drive failed");
        status
            .metadata_mut()
            .insert("code", "13".parse().expect("header value"));
        status.metadata_mut().insert_bin(
            "drive-error-data-bin",
            MetadataValue::from_bytes(&cbor(platform_value!({ "code": 13, "message": info }))),
        );
        let source = SdkError::from(DapiClientError::Transport(TransportError::Grpc(status)));

        let error = platform_wallet::error::preserve_signer_key_unavailable_or(source, |e| {
            PlatformWalletError::InvalidIdentityData(format!("Failed to transfer credits: {e}"))
        });
        let mut result = PlatformWalletFFIResult::from(error);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::MaybeSent
        );
        assert!(!result.retryable);
        assert!(
            message_of(&result).ends_with("Drive internal error: storage: identity: drive failed")
        );
        unsafe { platform_wallet_ffi_result_free(&mut result) };
    }

    #[test]
    fn should_preserve_unconfirmed_sdk_submission_through_wallet_ffi() {
        for token_wrapper in [false, true] {
            for depth in 0..=2 {
                for diagnostic in [
                    SdkError::TimeoutReached(Duration::from_secs(1), "wait".into()),
                    SdkError::InvalidProvedResponse("invalid result proof".into()),
                    SdkError::Protocol(ProtocolError::ConsensusError(Box::new(
                        AddressInvalidNonceError::new(PlatformAddress::P2pkh([7; 20]), 1, 2).into(),
                    ))),
                ] {
                    let mut source =
                        SdkError::StateTransitionResultUnconfirmed(Box::new(diagnostic));
                    for _ in 0..depth {
                        source = SdkError::NoAvailableAddressesToRetry(Box::new(source));
                    }
                    let error = if token_wrapper {
                        PlatformWalletError::TokenOperationFailed {
                            operation: "transfer",
                            source,
                        }
                    } else {
                        PlatformWalletError::Sdk(source)
                    };
                    let expected = error.to_string();
                    let mut result = PlatformWalletFFIResult::from(error);
                    assert_eq!(
                        result.code,
                        PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
                    );
                    assert_eq!(result.code as i32, 20);
                    assert_eq!(result.consensus_code, 0);
                    assert_eq!(
                        result.consensus_kind,
                        PlatformWalletFFIConsensusErrorKind::None
                    );
                    let copied = message_of(&result);
                    unsafe { platform_wallet_ffi_result_free(&mut result) };
                    assert!(result.message.is_null());
                    assert_eq!(copied, expected);
                }
            }
        }
    }

    /// A refusal the SDK settled with a proved receipt (returned as Platform's refusal, not
    /// unconfirmed) reaches the host with its consensus code and is not code 20, whether a token
    /// operation, a DPNS registration or a signed write ends with it. It paid its fee, so its
    /// delivery stays `MaybeSent`.
    #[test]
    fn should_stamp_the_consensus_code_of_a_settled_refusal_and_not_report_it_unconfirmed() {
        use dpp::consensus::state::token::NewTokensDestinationIdentityDoesNotExistError;

        let cause: dpp::consensus::ConsensusError =
            NewTokensDestinationIdentityDoesNotExistError::new(dpp::prelude::Identifier::from(
                [7; 32],
            ))
            .into();
        let refusal = || {
            SdkError::StateTransitionBroadcastError(StateTransitionBroadcastError {
                code: 40706,
                message: cause.to_string(),
                cause: Some(cause.clone()),
                receipt: None,
                state_around_block: None,
            })
        };
        for error in [
            PlatformWalletError::TokenOperationFailed {
                operation: "config update",
                source: refusal(),
            },
            PlatformWalletError::Sdk(refusal()),
        ] {
            let result = PlatformWalletFFIResult::from(error);

            assert_ne!(
                result.code,
                PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
            );
            assert_eq!(result.consensus_code, 40706);
            assert_eq!(
                result.consensus_kind,
                PlatformWalletFFIConsensusErrorKind::State
            );
            // Platform charged its fee: settled, but not "not sent".
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::MaybeSent
            );
            assert!(
                result.platform_refusal,
                "a settled refusal is Platform's refusal"
            );
        }
    }

    /// `platform_refusal` reaches the C boundary as the wallet decided it: set for a possibly sent
    /// payment Platform's rules refused, clear for an unsettled outcome (code 20), for a refusal
    /// before anything was sent and for a failure with no verdict.
    #[test]
    fn should_carry_the_wallet_s_platform_refusal_marker() {
        use dash_sdk::error::StateTransitionBroadcastError;
        use dpp::consensus::state::token::NewTokensDestinationIdentityDoesNotExistError;

        let cause: dpp::consensus::ConsensusError =
            NewTokensDestinationIdentityDoesNotExistError::new(dpp::prelude::Identifier::from(
                [7; 32],
            ))
            .into();
        let refused_by_node =
            || SdkError::Protocol(ProtocolError::ConsensusError(Box::new(cause.clone())));
        let refused_in_block = || {
            SdkError::StateTransitionBroadcastError(StateTransitionBroadcastError {
                code: 40706,
                message: cause.to_string(),
                cause: Some(cause.clone()),
                receipt: None,
                state_around_block: None,
            })
        };
        let cases = [
            (PlatformWalletError::Sdk(refused_by_node()), true),
            (
                PlatformWalletError::TokenOperationFailed {
                    operation: "config update",
                    source: refused_in_block(),
                },
                true,
            ),
            (
                PlatformWalletError::Sdk(SdkError::StateTransitionResultUnconfirmed(Box::new(
                    refused_in_block(),
                ))),
                false,
            ),
            (
                PlatformWalletError::RefusedBeforeDispatch {
                    source: Box::new(PlatformWalletError::Sdk(refused_by_node())),
                },
                false,
            ),
            (
                PlatformWalletError::Sdk(SdkError::Generic("no node answered".into())),
                false,
            ),
        ];

        for (error, marked) in cases {
            let expected = error.is_platform_refusal();
            let rendered = format!("{error:?}");
            let result = PlatformWalletFFIResult::from(error);

            assert_eq!(result.platform_refusal, marked, "{rendered}");
            assert_eq!(result.platform_refusal, expected, "{rendered}");
        }
        assert!(!PlatformWalletFFIResult::ok().platform_refusal);
    }

    /// The marker follows the wallet's rule whichever stamp comes last: a consensus verdict
    /// stamped after the payment class (as a shielded spend's refusal is) marks a possibly
    /// sent result, and never a result sent nothing.
    #[test]
    fn should_mark_a_refusal_whose_verdict_is_stamped_after_its_class() {
        use dpp::consensus::state::token::NewTokensDestinationIdentityDoesNotExistError;

        let cause: dpp::consensus::ConsensusError =
            NewTokensDestinationIdentityDoesNotExistError::new(dpp::prelude::Identifier::from(
                [7; 32],
            ))
            .into();
        let maybe_sent = PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed,
            "refused",
        )
        .with_payment_class((PaymentDelivery::MaybeSent, false));
        assert!(!maybe_sent.platform_refusal);
        assert!(maybe_sent.with_consensus_error(&cause).platform_refusal);

        let not_sent = PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            "refused",
        )
        .with_payment_class((PaymentDelivery::NotSent, false))
        .with_consensus_error(&cause);
        assert!(!not_sent.platform_refusal);

        let unclassified = PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            "refused",
        )
        .with_consensus_error(&cause);
        assert!(!unclassified.platform_refusal);
    }

    /// A wallet error folded into a code of the caller's choosing keeps its consensus verdict
    /// and, with it, the Platform refusal marker.
    #[test]
    fn should_keep_the_verdict_and_marker_of_a_folded_wallet_error() {
        use dpp::consensus::state::token::NewTokensDestinationIdentityDoesNotExistError;

        let cause: dpp::consensus::ConsensusError =
            NewTokensDestinationIdentityDoesNotExistError::new(dpp::prelude::Identifier::from(
                [7; 32],
            ))
            .into();
        let error = PlatformWalletError::Sdk(SdkError::Protocol(ProtocolError::ConsensusError(
            Box::new(cause),
        )));
        let result = PlatformWalletFFIResult::err_from_wallet_error(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            "folded",
            &error,
        );

        assert_eq!(result.consensus_code, 40706);
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::MaybeSent
        );
        assert!(result.platform_refusal);
    }

    #[test]
    fn should_preserve_shielded_identity_debit_pending_code_and_message() {
        let error = PlatformWalletError::ShieldedIdentityDebitPending {
            identity_id: [7; 32],
        };
        let rendered = error.to_string();
        let result: PlatformWalletFFIResult = error.into();

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedIdentityDebitPending
        );
        assert_eq!(result.code as i32, 55, "the host ABI code must stay stable");
        assert_eq!(message_of(&result), rendered);
    }

    #[test]
    fn platform_shield_capacity_maps_to_dedicated_code_without_claiming_note_shortfalls() {
        let error = PlatformWalletError::PlatformShieldCapacityExceeded {
            available: 3_623_849_220,
            required: 3_623_849_221,
        };
        let rendered = error.to_string();
        let result: PlatformWalletFFIResult = error.into();

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedInsufficientBalance
        );
        let message = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(message, rendered);

        let note_shortfall: PlatformWalletFFIResult =
            PlatformWalletError::ShieldedInsufficientBalance {
                available: 100,
                required: 200,
            }
            .into();
        assert_eq!(
            note_shortfall.code,
            PlatformWalletFFIResultCode::ErrorUnknown,
            "shielded-note selection must not claim the Platform funding code"
        );
    }

    /// The ambiguous core-broadcast outcome keeps its typed code across the
    /// boundary — flattening it to `ErrorUnknown` would erase the
    /// do-not-retry signal the variant exists to carry.
    #[test]
    fn transaction_broadcast_unconfirmed_maps_to_dedicated_code() {
        let unconfirmed = PlatformWalletError::TransactionBroadcastUnconfirmed(
            "gRPC deadline exceeded after delivery".to_string(),
        );
        let rendered = unconfirmed.to_string();
        let result: PlatformWalletFFIResult = unconfirmed.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
            "TransactionBroadcastUnconfirmed should map to its dedicated code (rendered: {rendered})"
        );
        let msg = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(msg, rendered, "Display payload must survive verbatim");
    }

    #[test]
    fn transaction_broadcast_rejected_maps_to_dedicated_code() {
        let rejected = PlatformWalletError::TransactionBroadcast(
            "mandatory-script-verify-flag-failed".to_string(),
        );
        let rendered = rejected.to_string();
        let result: PlatformWalletFFIResult = rejected.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastRejected,
            "TransactionBroadcast should map to its dedicated rejection code"
        );
        let msg = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(msg, rendered, "Display payload must survive verbatim");
    }

    #[test]
    fn should_report_a_superseded_transaction_as_not_sent_and_name_the_winner() {
        let winner = dashcore::Txid::from_byte_array([7; 32]);
        let superseded = PlatformWalletError::TransactionSuperseded {
            txid: dashcore::Txid::from_byte_array([8; 32]),
            by: winner,
        };
        let result: PlatformWalletFFIResult = superseded.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastRejected
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        let message = unsafe { std::ffi::CStr::from_ptr(result.message) }.to_string_lossy();
        assert!(message.contains(&winner.to_string()));
    }

    /// A prepared payment refused because its address was taken carries the
    /// same "prepare again" contract as a stale one, so it shares code 34.
    #[test]
    fn should_map_a_taken_prepared_payment_address_to_the_stale_reservation_code() {
        let result: PlatformWalletFFIResult =
            PlatformWalletError::PreparedPaymentAddressTaken("taken".to_string()).into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorStaleReservationToken
        );
    }

    /// The finalized-transaction handle age guard
    /// (`core_wallet_broadcast_signed_transaction` → `broadcast_finalized_transaction`)
    /// surfaces `PlatformWalletError::StaleReservation` through the blanket
    /// `From` impl, which must reuse the deferred registry-token path's
    /// `ErrorStaleReservationToken` (34) code rather than flattening to
    /// `ErrorUnknown` — the two surfaces share the "reservation may have been
    /// swept; rebuild" meaning and this one code. The typed Display rendering
    /// survives across the boundary as the message.
    #[test]
    fn stale_reservation_maps_to_shared_stale_reservation_code() {
        let err = PlatformWalletError::StaleReservation;
        let rendered = err.to_string();
        let result: PlatformWalletFFIResult = err.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorStaleReservationToken,
            "StaleReservation must reuse the registry-token stale code (rendered: {rendered})"
        );
        assert!(!result.message.is_null());
        let msg = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            msg, rendered,
            "Display payload must survive the FFI boundary verbatim"
        );
    }

    /// Code 26 is a promise about cleanup, not about the broadcaster's
    /// verdict: the row was untracked and the funding reservation released,
    /// so a rebuild is safe. An asset-lock build whose rejection raced a
    /// concurrent resume keeps both — a guard retains the row, either
    /// because the resume already advanced it or because the resume holds
    /// its dispatch window, and the release is skipped — and reports the
    /// unknown outcome instead. The two must never collapse to one code
    /// across the boundary: a host that read 26 there would rebuild from
    /// other UTXOs and create a second asset lock beside a transaction that
    /// has either reached the network already or is about to.
    #[test]
    fn a_retained_asset_lock_row_reports_the_unknown_outcome_not_the_rejection() {
        let retained: PlatformWalletFFIResult =
            PlatformWalletError::TransactionBroadcastUnconfirmed(
                "asset lock 0000..:0 stays tracked and reserved: the broadcast was \
                 rejected, but a concurrent resume is driving the same row, so the \
                 transaction may be on the network or about to reach it"
                    .to_string(),
            )
            .into();
        assert_eq!(
            retained.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
            "a rejection that released nothing must reach the host as code 20"
        );

        let cleaned_up: PlatformWalletFFIResult =
            PlatformWalletError::TransactionBroadcast("bad-txns-inputs-missingorspent".to_string())
                .into();
        assert_eq!(
            cleaned_up.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastRejected,
            "the untracked-and-released path keeps the safe-to-retry code 26"
        );
        assert_ne!(
            retained.code, cleaned_up.code,
            "the retained-row and released-reservation outcomes must stay \
             distinguishable at the FFI boundary — code 26 licenses the rebuild \
             that the retained row makes unsafe"
        );
    }

    /// `AddressNonceMismatch` maps to the dedicated `ErrorAddressNonceMismatch`
    /// FFI code through the blanket `From` impl (the path identity
    /// `top_up_from_addresses` takes via `?`/`.into()`) rather than flattening
    /// to `ErrorUnknown`. The typed Display rendering — carrying the submitted
    /// and expected nonce values — survives across the boundary as the message.
    #[test]
    fn address_nonce_mismatch_maps_to_dedicated_code() {
        let err = PlatformWalletError::AddressNonceMismatch {
            address: dpp::address_funds::PlatformAddress::P2pkh([7u8; 20]),
            provided_nonce: 1,
            expected_nonce: 2,
        };
        let rendered = err.to_string();
        let result: PlatformWalletFFIResult = err.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAddressNonceMismatch,
            "AddressNonceMismatch should map to ErrorAddressNonceMismatch (rendered: {rendered})"
        );
        let msg = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            msg, rendered,
            "Display payload must survive the FFI boundary verbatim"
        );
        // Pin the EXACT rendered substrings, not bare digits, so a
        // provided/expected transposition would fail the test.
        assert!(
            msg.contains("submitted nonce 1"),
            "submitted (provided) nonce must render exactly: {msg}"
        );
        assert!(
            msg.contains("Platform expected 2"),
            "expected nonce must render exactly: {msg}"
        );
    }

    /// Other wallet-error variants without a dedicated FFI arm still
    /// fall through to `ErrorUnknown` while carrying the typed
    /// Display rendering as the message. Pin this so the catch-all
    /// stays the only `ErrorUnknown` source.
    #[test]
    fn should_report_a_withdrawal_amount_out_of_range_by_its_own_code() {
        let err = PlatformWalletError::WithdrawalAmountOutOfRange {
            requested: 5,
            min: 10,
            max: 20,
        };
        let result: PlatformWalletFFIResult = err.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWithdrawalAmountOutOfRange
        );
        assert_eq!(result.code as i32, 92);
    }

    #[test]
    fn unmapped_variants_fall_through_to_unknown() {
        let err = PlatformWalletError::AddressOperation("explicit fallthrough".to_string());
        let result: PlatformWalletFFIResult = err.into();
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorUnknown);
    }

    /// The typed SigningKeyUnavailable signer completion rides the stable
    /// machine prefix through `ProtocolError::Generic`; the conversion must
    /// restore code 31 (dashpay/platform#4060 finding 7) — and must do so
    /// BEFORE the loose keyword sniffs (the human message may well contain
    /// "identifier" or similar).
    #[test]
    fn signer_key_unavailable_prefix_maps_to_code_31() {
        let e = dpp::ProtocolError::Generic(format!(
            "{}no private key stored for identifier 02abcd",
            rs_sdk_ffi::DASH_SDK_SIGNER_ERR_KEY_UNAVAILABLE_PREFIX
        ));
        let result: PlatformWalletFFIResult = e.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable
        );
    }

    /// The same prefix arriving wrapped in the SDK-error path (the blanket
    /// `From<PlatformWalletError>` catch-all) restores code 31 too — but
    /// only on the catch-all; typed variants keep their codes.
    #[test]
    fn signer_key_unavailable_prefix_maps_on_the_sdk_catch_all() {
        let err = PlatformWalletError::Sdk(dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(
            format!(
                "{}no private key stored for 02abcd",
                rs_sdk_ffi::DASH_SDK_SIGNER_ERR_KEY_UNAVAILABLE_PREFIX
            ),
        )));
        let result: PlatformWalletFFIResult = err.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable
        );
    }

    /// A second producer of code 31, reached with no marker inspection at
    /// this layer: message signing concluded no key can sign for the address
    /// (no signable account owns it, or the signer reported the key missing
    /// and `sign_message` promoted the position-0 marker to this typed
    /// variant). Hosts branch on it to correct the address or repair the key,
    /// so it must not flatten to ErrorUnknown.
    #[test]
    fn message_signing_key_unavailable_maps_to_code_31() {
        let err = PlatformWalletError::MessageSigningKeyUnavailable {
            address: "yRd4FhXfVGHXpsuZXPNkMrfD9GVj46pnjt".to_string(),
        };
        let result: PlatformWalletFFIResult = err.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable
        );
    }

    /// A generic protocol error without the prefix keeps the historical
    /// mapping — no message sniffing beyond the machine prefix.
    #[test]
    fn generic_protocol_error_without_prefix_is_unchanged() {
        let e = dpp::ProtocolError::Generic("no private key stored for 02abcd".to_string());
        let result: PlatformWalletFFIResult = e.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
    }

    /// A foreign generic (code-0) signer error that merely MENTIONS the
    /// reserved marker somewhere after position 0 must NOT be reclassified as
    /// the typed key-unavailable code — only a marker at the payload start
    /// counts (dashpay/platform#4183 review).
    #[test]
    fn generic_error_with_prefix_as_substring_is_not_code_31() {
        let e = dpp::ProtocolError::Generic(format!(
            "remote signer reported: {}oops",
            rs_sdk_ffi::DASH_SDK_SIGNER_ERR_KEY_UNAVAILABLE_PREFIX
        ));
        let result: PlatformWalletFFIResult = e.into();
        assert_ne!(
            result.code,
            PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable
        );
    }

    /// Same guard on the SDK-error catch-all path: the marker mid-message
    /// (not at position 0) must not restore code 31.
    #[test]
    fn sdk_catch_all_with_prefix_as_substring_is_not_code_31() {
        let err = PlatformWalletError::Sdk(dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(
            format!(
                "remote signer reported: {}oops",
                rs_sdk_ffi::DASH_SDK_SIGNER_ERR_KEY_UNAVAILABLE_PREFIX
            ),
        )));
        let result: PlatformWalletFFIResult = err.into();
        assert_ne!(
            result.code,
            PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable
        );
    }

    /// Malformed MESSAGE bytes are caller input just like a malformed address,
    /// so they map to the same ErrorInvalidParameter — not ErrorUnknown, which
    /// would report an internal failure for an argument the caller can fix.
    /// Only reachable across the FFI, where the message arrives as raw bytes.
    #[test]
    fn message_signing_message_invalid_maps_to_invalid_parameter() {
        let err = PlatformWalletError::MessageSigningMessageInvalid {
            address: "yRd4FhXfVGHXpsuZXPNkMrfD9GVj46pnjt".to_string(),
            reason: "invalid utf-8 sequence of 1 bytes from index 2".to_string(),
        };
        let result: PlatformWalletFFIResult = err.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        // The rendering must blame the message, not the address.
        let msg = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        assert!(
            msg.contains("message to sign") && !msg.contains("address is not valid"),
            "the Display must name the message as the malformed argument: {msg}"
        );
    }

    /// A bad message-signing address is caller input, so it maps to the
    /// already-mirrored ErrorInvalidParameter rather than ErrorUnknown.
    #[test]
    fn message_signing_address_invalid_maps_to_invalid_parameter() {
        let err = PlatformWalletError::MessageSigningAddressInvalid {
            address: "not-an-address".to_string(),
            reason: "not a valid Dash address".to_string(),
        };
        let result: PlatformWalletFFIResult = err.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
    }

    /// The four DPNS-marketplace trade rejections each map to their own
    /// dedicated code rather than flattening to `ErrorUnknown`, and the
    /// not-found case rides the existing `NotFound`. Hosts branch on these
    /// to distinguish "re-confirm the price" from "top up credits" from
    /// "wait for the contest".
    #[test]
    fn dpns_marketplace_errors_map_to_dedicated_codes() {
        let document_id = dpp::prelude::Identifier::from([9u8; 32]);
        let identity_id = dpp::prelude::Identifier::from([8u8; 32]);
        let cases: Vec<(PlatformWalletError, PlatformWalletFFIResultCode)> = vec![
            (
                PlatformWalletError::DocumentNotForSale { document_id },
                PlatformWalletFFIResultCode::ErrorDocumentNotForSale,
            ),
            (
                PlatformWalletError::DocumentPriceChanged {
                    document_id,
                    expected: 1_000,
                    actual: 2_000,
                },
                PlatformWalletFFIResultCode::ErrorDocumentPriceChanged,
            ),
            (
                PlatformWalletError::InsufficientIdentityCredits {
                    identity_id,
                    required: 100_001_000,
                    available: 7,
                },
                PlatformWalletFFIResultCode::ErrorInsufficientIdentityCredits,
            ),
            (
                PlatformWalletError::ContestedNameNotTradable {
                    label: "alice".to_string(),
                    ends_at_ms: 1_800_000_000_000,
                },
                PlatformWalletFFIResultCode::ErrorContestedNameNotTradable,
            ),
            (
                PlatformWalletError::DpnsNameNotFound {
                    name: "nobody".to_string(),
                },
                PlatformWalletFFIResultCode::NotFound,
            ),
        ];
        for (error, expected_code) in cases {
            let rendered = error.to_string();
            let result: PlatformWalletFFIResult = error.into();
            assert_eq!(
                result.code, expected_code,
                "variant should map to {expected_code:?} (rendered: {rendered})"
            );
        }
    }

    /// Code 37 keeps the typed `Display` rendering as its message — it
    /// carries no value the caller doesn't already have, so it is NOT in
    /// the JSON-detail set.
    #[test]
    fn document_not_for_sale_message_is_the_display_rendering() {
        let err = PlatformWalletError::DocumentNotForSale {
            document_id: dpp::prelude::Identifier::from([9u8; 32]),
        };
        let rendered = err.to_string();
        let result: PlatformWalletFFIResult = err.into();
        assert_eq!(message_of(&result), rendered);
    }

    /// Codes 38/39/40 put a STABLE JSON detail object in the message so
    /// the Swift mirror can rebuild typed cases. Pin the exact keys and
    /// values — a rename or a transposed pair silently degrades every host
    /// to `.unknown`, which no compiler catches across the ABI.
    #[test]
    fn price_changed_message_is_the_documented_json_detail() {
        let document_id = dpp::prelude::Identifier::from([9u8; 32]);
        let result: PlatformWalletFFIResult = PlatformWalletError::DocumentPriceChanged {
            document_id,
            expected: 1_000,
            actual: 2_000,
        }
        .into();
        let parsed: serde_json::Value =
            serde_json::from_str(&message_of(&result)).expect("code 38 message must parse as JSON");
        assert_eq!(
            parsed["documentId"],
            document_id.to_string(Encoding::Base58)
        );
        assert_eq!(parsed["expected"], 1_000u64);
        assert_eq!(parsed["actual"], 2_000u64);
    }

    #[test]
    fn insufficient_credits_message_is_the_documented_json_detail() {
        let identity_id = dpp::prelude::Identifier::from([8u8; 32]);
        let result: PlatformWalletFFIResult = PlatformWalletError::InsufficientIdentityCredits {
            identity_id,
            required: 100_001_000,
            available: 7,
        }
        .into();
        let parsed: serde_json::Value =
            serde_json::from_str(&message_of(&result)).expect("code 39 message must parse as JSON");
        assert_eq!(
            parsed["identityId"],
            identity_id.to_string(Encoding::Base58)
        );
        assert_eq!(parsed["required"], 100_001_000u64);
        assert_eq!(parsed["available"], 7u64);
    }

    #[test]
    fn contested_name_message_is_the_documented_json_detail() {
        let result: PlatformWalletFFIResult = PlatformWalletError::ContestedNameNotTradable {
            label: "alice".to_string(),
            ends_at_ms: 1_800_000_000_000,
        }
        .into();
        let parsed: serde_json::Value =
            serde_json::from_str(&message_of(&result)).expect("code 40 message must parse as JSON");
        assert_eq!(parsed["label"], "alice");
        assert_eq!(parsed["endsAtMs"], 1_800_000_000_000u64);
    }

    /// The numeric values are the ABI contract with the Swift/Kotlin
    /// mirrors (there is no compile-time check across the boundary), so
    /// pin them explicitly rather than trusting declaration order.
    #[test]
    fn dpns_marketplace_codes_are_pinned_at_37_through_40() {
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorDocumentNotForSale as i32,
            37
        );
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorDocumentPriceChanged as i32,
            38
        );
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorInsufficientIdentityCredits as i32,
            39
        );
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorContestedNameNotTradable as i32,
            40
        );
    }

    /// Hosts tell "stop again" (27) from "restart the process" (59) by code
    /// alone, so neither SPV teardown error may flatten to `ErrorUnknown`.
    #[test]
    fn spv_teardown_errors_keep_distinct_pinned_codes() {
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorSpvProcessRestartRequired as i32,
            59
        );

        let restart: PlatformWalletFFIResult =
            PlatformWalletError::SpvProcessRestartRequired("teardown task 1 panicked".into())
                .into();
        assert_eq!(
            restart.code,
            PlatformWalletFFIResultCode::ErrorSpvProcessRestartRequired
        );

        let retry: PlatformWalletFFIResult =
            PlatformWalletError::ShutdownIncomplete("SPV teardown timed out".into()).into();
        assert_eq!(
            retry.code,
            PlatformWalletFFIResultCode::ErrorShutdownIncomplete
        );
    }

    /// The invitation claim's outcomes keep their own pinned codes, so a
    /// host can tell "this wallet already has an identity" (63) and "an
    /// identity this wallet records" (64) from "claimed, whose is unknown"
    /// (24), and the
    /// two retry signals (65, 66) from an unknown failure.
    #[test]
    fn should_keep_distinct_pinned_codes_for_invitation_claim_outcomes() {
        use dpp::prelude::Identifier;

        let id = Identifier::from([7u8; 32]);
        let cases: [(PlatformWalletError, PlatformWalletFFIResultCode, i32); 6] = [
            (
                PlatformWalletError::InvitationKeysAlreadyRegistered {
                    identity_id: Some(id),
                    rejection: None,
                },
                PlatformWalletFFIResultCode::ErrorInvitationKeysAlreadyRegistered,
                63,
            ),
            (
                PlatformWalletError::InvitationClaimedByThisWallet { identity_id: id },
                PlatformWalletFFIResultCode::ErrorInvitationClaimedByThisWallet,
                64,
            ),
            (
                PlatformWalletError::InvitationNotReady(dash_sdk::Error::Generic(
                    "quorum".to_string(),
                )),
                PlatformWalletFFIResultCode::ErrorInvitationNotReady,
                65,
            ),
            (
                PlatformWalletError::AssetLockNotChainLocked {
                    message: "later".to_string(),
                    after_broadcast: false,
                },
                PlatformWalletFFIResultCode::ErrorAssetLockNotChainLocked,
                66,
            ),
            (
                PlatformWalletError::InvitationAlreadyClaimed { identity_id: id },
                PlatformWalletFFIResultCode::ErrorAssetLockAlreadyConsumed,
                24,
            ),
            (
                PlatformWalletError::AssetLockAlreadyConsumed(dashcore::OutPoint::default()),
                PlatformWalletFFIResultCode::ErrorAssetLockAlreadyConsumed,
                24,
            ),
        ];
        for (error, expected, raw) in cases {
            let rendered = error.to_string();
            let result: PlatformWalletFFIResult = error.into();
            assert_eq!(result.code, expected, "{rendered}");
            assert_eq!(result.code as i32, raw, "{rendered}");
        }
    }

    /// Code 66 keeps one code for both phases; the class tells them apart:
    /// nothing sent and retryable before the claim went out, possibly sent
    /// and not retryable once Platform refused it.
    #[test]
    fn should_class_a_not_chain_locked_lock_by_when_it_happened() {
        for (after_broadcast, delivery, retryable) in [
            (false, PlatformWalletFFIPaymentDelivery::NotSent, true),
            (true, PlatformWalletFFIPaymentDelivery::MaybeSent, false),
        ] {
            let result: PlatformWalletFFIResult = PlatformWalletError::AssetLockNotChainLocked {
                message: "later".to_string(),
                after_broadcast,
            }
            .into();
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorAssetLockNotChainLocked
            );
            assert_eq!(result.payment_delivery, delivery, "{after_broadcast}");
            assert_eq!(result.retryable, retryable, "{after_broadcast}");
        }
    }

    #[test]
    fn should_distinguish_invitation_reclaim_refusals_from_a_possibly_sent_top_up() {
        use PlatformWalletFFIPaymentDelivery::{MaybeSent, NotSent};
        let identity_id = Identifier::new([5; 32]);
        let refused = |source| PlatformWalletError::RefusedBeforeDispatch {
            source: Box::new(source),
        };
        for (error, code, delivery, retryable) in [
            (
                refused(PlatformWalletError::InvitationAlreadyClaimed { identity_id }),
                24,
                NotSent,
                false,
            ),
            (
                refused(PlatformWalletError::InvitationClaimedByThisWallet { identity_id }),
                64,
                NotSent,
                false,
            ),
            (
                PlatformWalletError::IdentityLookupFailed {
                    identity_id,
                    source: SdkError::Generic("lookup failed".into()),
                },
                80,
                NotSent,
                true,
            ),
            (
                PlatformWalletError::InvitationNotReady(SdkError::Generic("syncing".into())),
                65,
                NotSent,
                true,
            ),
            (
                PlatformWalletError::AssetLockAlreadyConsumed(dashcore::OutPoint::default()),
                24,
                MaybeSent,
                false,
            ),
        ] {
            let result: PlatformWalletFFIResult = error.into();
            assert_eq!(result.code as i32, code);
            assert_eq!(result.payment_delivery, delivery);
            assert_eq!(result.retryable, retryable);
            assert_eq!(result.consensus_code, 0);
        }
    }

    /// A claimed invitation the preflight found keeps its code (24 for an
    /// unrecorded owner, 64 with its JSON detail for this wallet's) and is
    /// `NotSent`, not retryable; found after Platform refused the claim it is
    /// `MaybeSent`.
    #[test]
    fn should_class_a_claimed_invitation_by_when_it_was_found() {
        use dash_sdk::platform::dashpay::InvitationError;
        use dpp::prelude::Identifier;

        let id = Identifier::new([5; 32]);
        for (after_broadcast, delivery) in [
            (false, PlatformWalletFFIPaymentDelivery::NotSent),
            (true, PlatformWalletFFIPaymentDelivery::MaybeSent),
        ] {
            let result: PlatformWalletFFIResult =
                PlatformWalletError::from(InvitationError::AlreadyClaimed {
                    identity_id: id,
                    after_broadcast,
                })
                .into();
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorAssetLockAlreadyConsumed
            );
            assert_eq!(result.payment_delivery, delivery, "{after_broadcast}");
            assert!(!result.retryable, "{after_broadcast}");
        }

        // The wallet's preflight refusal of its own claim, as `claim_refusal`
        // builds it.
        let result: PlatformWalletFFIResult = PlatformWalletError::RefusedBeforeDispatch {
            source: Box::new(PlatformWalletError::InvitationClaimedByThisWallet {
                identity_id: id,
            }),
        }
        .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvitationClaimedByThisWallet
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert!(!result.retryable);
    }

    /// Codes 63/64 carry the identity they name as a STABLE JSON detail,
    /// `null` when Platform refused the broadcast and named no owner.
    /// Code 24 for an invitation carries the rescan hint to the host
    /// verbatim: the apps show this text for a claim whose owner is unknown.
    #[test]
    fn should_pass_the_rescan_hint_of_an_unrecorded_claim_through() {
        use dpp::prelude::Identifier;

        let err = PlatformWalletError::InvitationAlreadyClaimed {
            identity_id: Identifier::new([5; 32]),
        };
        let rendered = err.to_string();
        let result: PlatformWalletFFIResult = err.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAssetLockAlreadyConsumed
        );
        let msg = message_of(&result);
        assert_eq!(msg, rendered);
        assert!(msg.contains("rescan its identities"), "{msg}");
    }

    #[test]
    fn should_carry_the_documented_json_detail_for_invitation_identity_outcomes() {
        use dpp::prelude::Identifier;

        let id = Identifier::from([7u8; 32]);
        let detail = |error: PlatformWalletError| -> serde_json::Value {
            let result: PlatformWalletFFIResult = error.into();
            serde_json::from_str(&message_of(&result)).expect("the message must parse as JSON")
        };
        assert_eq!(
            detail(PlatformWalletError::InvitationKeysAlreadyRegistered {
                identity_id: Some(id),
                rejection: None,
            })["identityId"],
            id.to_string(Encoding::Base58)
        );
        assert!(
            detail(PlatformWalletError::InvitationKeysAlreadyRegistered {
                identity_id: None,
                rejection: None,
            })["identityId"]
                .is_null()
        );
        assert_eq!(
            detail(PlatformWalletError::InvitationClaimedByThisWallet { identity_id: id })
                ["identityId"],
            id.to_string(Encoding::Base58)
        );
    }

    #[test]
    fn shielded_insufficient_balance_code_is_pinned_at_41() {
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorShieldedInsufficientBalance as i32,
            41
        );
    }

    /// The terminal double-spend verdict is RESERVED — no wallet path
    /// constructs it today — but its slot stays pinned, so this builds the
    /// error directly and checks both halves of the contract: the number
    /// the Swift/Kotlin mirrors decode, and the conversion that keeps it
    /// from flattening to `ErrorUnknown` if a future ancestry predicate
    /// starts emitting it. The message must carry the typed `Display` —
    /// including the spender's finality — since that is the only detail
    /// channel the frozen `{ code, message }` ABI has.
    /// The recipient-mismatch refusal a shielded resume raises, pinned so the
    /// Swift/Kotlin mirrors decode it, together with the conversion that keeps
    /// it from flattening to `ErrorUnknown`.
    #[test]
    fn asset_lock_recipient_mismatch_code_is_pinned_at_61() {
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorAssetLockRecipientMismatch as i32,
            61
        );
        let recorded = [1u8; 43];
        let requested = [2u8; 43];
        let result: PlatformWalletFFIResult = PlatformWalletError::AssetLockRecipientMismatch {
            out_point: dashcore::OutPoint::null(),
            recorded,
            requested,
        }
        .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAssetLockRecipientMismatch
        );
        let message = message_of(&result);
        assert!(
            message.contains("cannot be resumed to"),
            "the typed Display must survive the conversion: {message}"
        );
        assert!(message.contains(&hex::encode(recorded)));
    }

    #[test]
    fn should_map_an_unbound_top_up_resumed_to_another_identity_to_61() {
        let recorded = dpp::prelude::Identifier::from([1u8; 32]);
        let result: PlatformWalletFFIResult =
            PlatformWalletError::AssetLockIdentityRecipientMismatch {
                out_point: dashcore::OutPoint::null(),
                recorded,
                requested: dpp::prelude::Identifier::from([2u8; 32]),
            }
            .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAssetLockRecipientMismatch
        );
        assert!(message_of(&result).contains(&format!("{recorded}")));
    }

    #[test]
    fn should_map_an_external_address_funding_resumed_elsewhere_to_61() {
        use dpp::address_funds::PlatformAddress;
        let recorded = platform_wallet::changeset::PlatformAddressRecipients::new(
            [(PlatformAddress::P2pkh([3u8; 20]), None)].into(),
        )
        .expect("one remainder");
        let result: PlatformWalletFFIResult =
            PlatformWalletError::AssetLockPlatformAddressRecipientMismatch {
                out_point: dashcore::OutPoint::null(),
                recorded: Box::new(recorded),
            }
            .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAssetLockRecipientMismatch
        );
        assert!(message_of(&result).contains("recorded Platform addresses"));
    }

    /// A bound top-up lock whose identity the wallet has not loaded yet
    /// crosses as "identity not found": nothing was submitted.
    #[test]
    fn should_report_a_bound_lock_without_its_identity_as_identity_not_found() {
        let result: PlatformWalletFFIResult = PlatformWalletError::AssetLockIdentityNotLoaded {
            out_point: dashcore::OutPoint::null(),
            identity_index: 3,
        }
        .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorIdentityNotFound
        );
        assert!(message_of(&result).contains("index 3"));
    }

    #[test]
    fn should_pin_the_unassigned_unbound_top_up_code_at_89() {
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorAssetLockRecipientUnknown as i32,
            89
        );
        let result: PlatformWalletFFIResult =
            PlatformWalletError::AssetLockRecipientUnknown(dashcore::OutPoint::null()).into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAssetLockRecipientUnknown
        );
        assert!(message_of(&result).contains("assign a recipient"));
    }

    #[test]
    fn should_pin_the_consumption_unknown_code_at_90() {
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorAssetLockConsumptionUnknown as i32,
            90
        );
        let result: PlatformWalletFFIResult =
            PlatformWalletError::AssetLockConsumptionUnknown(dashcore::OutPoint::null()).into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAssetLockConsumptionUnknown
        );
    }

    #[test]
    fn should_pin_the_abandoned_before_send_code_at_93() {
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorAssetLockAbandonedBeforeSend as i32,
            93
        );
        let result: PlatformWalletFFIResult = PlatformWalletError::AssetLockAbandonedBeforeSend {
            out_point: dashcore::OutPoint::null(),
            reason: "row not durable".into(),
            retryable: false,
        }
        .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAssetLockAbandonedBeforeSend
        );
    }

    #[test]
    fn asset_lock_input_conflict_code_is_pinned_at_47() {
        use dashcore::OutPoint;

        assert_eq!(
            PlatformWalletFFIResultCode::ErrorAssetLockInputConflict as i32,
            47
        );

        let out_point = OutPoint::null();
        let result: PlatformWalletFFIResult = PlatformWalletError::AssetLockInputConflict {
            out_point,
            input: OutPoint {
                txid: out_point.txid,
                vout: 3,
            },
            spent_by: out_point.txid,
            height: Some(1_234),
        }
        .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorAssetLockInputConflict
        );
        let message = message_of(&result);
        assert!(
            message.contains("can never confirm"),
            "the typed Display must survive the conversion: {message}"
        );
        assert!(
            message.contains("chainlocked: true"),
            "the spender's finality must reach the host: {message}"
        );
    }

    /// `MessageSigningFailed` is intentionally unmapped: its causes are
    /// internal invariant breaks, which should read as a bug rather than as a
    /// key-repair prompt, so it falls through to ErrorUnknown carrying the
    /// signer's own rendering. Pinned so a future arm cannot silently claim it.
    ///
    /// Note this variant no longer carries malformed-message-bytes, which used
    /// to land here and therefore on ErrorUnknown; they now have their own
    /// `MessageSigningMessageInvalid` mapping to ErrorInvalidParameter. What
    /// remains here is genuinely internal.
    ///
    /// A signer-reported key-unavailable failure never lands on this variant:
    /// `sign_message` checks the reserved marker at position 0 of the signer's
    /// UNWRAPPED rendering and returns the typed
    /// `MessageSigningKeyUnavailable` before composing `reason` as
    /// "signer rejected the digest at {path}: {e}". Once a reason exists, any
    /// marker in it sits mid-string, and matching it there would be the
    /// substring sniff #4183's review rejected. See the NOTE on the mapping
    /// arm.
    #[test]
    fn message_signing_failed_falls_through_to_unknown() {
        let internal = PlatformWalletError::MessageSigningFailed {
            address: "yRd4FhXfVGHXpsuZXPNkMrfD9GVj46pnjt".to_string(),
            reason: "no recovery id in 0..=3 recovers the signing public key".to_string(),
        };
        let result: PlatformWalletFFIResult = internal.into();
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorUnknown);
    }

    /// A `PersistenceError` of a chosen kind, as a backend would report it.
    fn persistence_error(
        kind: PersistenceErrorKind,
    ) -> platform_wallet::changeset::PersistenceError {
        platform_wallet::changeset::PersistenceError::backend_with_kind(kind, "database is locked")
    }

    /// The one persister outcome a host may retry unchanged.
    #[test]
    fn persister_load_transient_maps_to_code_49() {
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorPersisterLoadTransient as i32,
            49
        );

        let result: PlatformWalletFFIResult = PlatformWalletError::from_load_failure(
            persistence_error(PersistenceErrorKind::Transient),
        )
        .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorPersisterLoadTransient
        );
        assert!(
            message_of(&result).contains("database is locked"),
            "the typed Display must survive the conversion: {}",
            message_of(&result)
        );
    }

    /// None is retryable, and a read cannot violate a constraint.
    #[test]
    fn persister_load_non_transient_kinds_fold_onto_code_50() {
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorPersisterLoadFatal as i32,
            50
        );

        for error in [
            persistence_error(PersistenceErrorKind::Fatal),
            persistence_error(PersistenceErrorKind::Constraint),
            platform_wallet::changeset::PersistenceError::LockPoisoned,
        ] {
            let rendered = error.to_string();
            let result: PlatformWalletFFIResult =
                PlatformWalletError::from_load_failure(error).into();
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorPersisterLoadFatal,
                "every non-transient load failure folds onto 50: {rendered}"
            );
        }
    }

    /// The busy-database registration case (`dashpay/platform#4365`): the
    /// registration is not retried, the host learns it may be.
    #[test]
    fn persister_store_transient_maps_to_code_51() {
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorPersisterStoreTransient as i32,
            51
        );

        let result: PlatformWalletFFIResult = PlatformWalletError::from_store_failure(
            persistence_error(PersistenceErrorKind::Transient),
        )
        .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorPersisterStoreTransient
        );
    }

    /// A failed commit may be issued again, so it reads as retryable, not as a
    /// refusal for good.
    #[test]
    fn should_report_an_unsettled_store_as_retryable() {
        let error = PlatformWalletError::from_store_failure(persistence_error(
            PersistenceErrorKind::Unsettled,
        ));
        assert!(error.is_retryable());

        let result: PlatformWalletFFIResult = error.into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorPersisterStoreTransient
        );
    }

    /// Permanent writes, plus the lock-poisoned case that has no kind.
    #[test]
    fn persister_store_fatal_maps_to_code_52() {
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorPersisterStoreFatal as i32,
            52
        );

        for error in [
            persistence_error(PersistenceErrorKind::Fatal),
            platform_wallet::changeset::PersistenceError::LockPoisoned,
        ] {
            let result: PlatformWalletFFIResult =
                PlatformWalletError::from_store_failure(error).into();
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorPersisterStoreFatal
            );
        }
    }

    /// "Your data is wrong" must not arrive as "the storage engine is unhappy".
    #[test]
    fn persister_store_constraint_maps_to_code_53() {
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorPersisterStoreConstraint as i32,
            53
        );

        let result: PlatformWalletFFIResult = PlatformWalletError::from_store_failure(
            persistence_error(PersistenceErrorKind::Constraint),
        )
        .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorPersisterStoreConstraint
        );
        assert_ne!(
            result.code,
            PlatformWalletFFIResultCode::ErrorPersisterStoreFatal
        );
    }

    /// One code, and the wrapped error's rendering still reaches the host.
    #[test]
    fn persister_restore_maps_to_code_54() {
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorPersisterRestore as i32,
            54
        );

        let result: PlatformWalletFFIResult = PlatformWalletError::from_restore_failure(
            PlatformWalletError::WalletCreation("no address pool".to_string()),
        )
        .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorPersisterRestore
        );
        assert!(
            message_of(&result).contains("no address pool"),
            "the wrapped error's Display is the only detail channel: {}",
            message_of(&result)
        );
    }

    /// A host pins these integers, so a collision with an already-allocated
    /// code silently re-labels a shipped meaning.
    #[test]
    fn persister_codes_occupy_their_own_slots() {
        let persister = [
            PlatformWalletFFIResultCode::ErrorPersisterLoadTransient as i32,
            PlatformWalletFFIResultCode::ErrorPersisterLoadFatal as i32,
            PlatformWalletFFIResultCode::ErrorPersisterStoreTransient as i32,
            PlatformWalletFFIResultCode::ErrorPersisterStoreFatal as i32,
            PlatformWalletFFIResultCode::ErrorPersisterStoreConstraint as i32,
            PlatformWalletFFIResultCode::ErrorPersisterRestore as i32,
        ];
        assert_eq!(persister, [49, 50, 51, 52, 53, 54]);

        // The highest code allocated before this block, plus the terminal
        // sentinels.
        for taken in [
            PlatformWalletFFIResultCode::ErrorAssetLockInputContested as i32,
            PlatformWalletFFIResultCode::NotFound as i32,
            PlatformWalletFFIResultCode::ErrorUnknown as i32,
        ] {
            assert!(
                !persister.contains(&taken),
                "persister codes must not collide with {taken}"
            );
        }
    }

    /// The once-per-identity claim rejection, the state error this whole
    /// consensus channel exists for: Drive charges for the second claim and
    /// the host must recognize it to stop offering the kind.
    fn already_claimed() -> ConsensusError {
        ConsensusError::from(TokenOncePerIdentityDistributionAlreadyClaimedError::new(
            Identifier::from([1u8; 32]),
            Identifier::from([2u8; 32]),
            1_758_140_722_000,
        ))
    }

    /// Platform's refusal of a claim whose keys are taken keeps code 63 and
    /// its JSON detail, and carries the refusal's consensus code beside them.
    #[test]
    fn should_carry_the_consensus_code_of_a_taken_keys_refusal() {
        use dpp::consensus::state::identity::duplicated_identity_public_key_id_state_error::DuplicatedIdentityPublicKeyIdStateError;
        use dpp::consensus::state::state_error::StateError;

        let refusal =
            ConsensusError::StateError(StateError::DuplicatedIdentityPublicKeyIdStateError(
                DuplicatedIdentityPublicKeyIdStateError::new(vec![0]),
            ));
        let result: PlatformWalletFFIResult =
            PlatformWalletError::InvitationKeysAlreadyRegistered {
                identity_id: None,
                rejection: Some(broadcast_rejection(refusal)),
            }
            .into();

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvitationKeysAlreadyRegistered
        );
        assert_eq!(message_of(&result), r#"{"identityId":null}"#);
        assert_eq!(result.consensus_code, 40207);
        assert_eq!(
            result.consensus_kind,
            PlatformWalletFFIConsensusErrorKind::State
        );
    }

    /// Platform's refusal of a claim whose voucher is too small has its own code, 109 (ABI,
    /// mirrored by hand in the host enums), with both amounts as JSON and the refusal's
    /// consensus code beside them.
    #[test]
    fn should_carry_both_amounts_of_a_voucher_too_small_to_claim() {
        let refusal = ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(
            IdentityInsufficientBalanceError::new(
                Identifier::from([1u8; 32]),
                300_000_000,
                465_676_660,
            ),
        ));
        let consensus_code = refusal.code();
        let result: PlatformWalletFFIResult = PlatformWalletError::InvitationVoucherTooSmall {
            amount_duffs: 300_000,
            required_duffs: 465_677,
            rejection: broadcast_rejection(refusal),
        }
        .into();

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvitationVoucherTooSmall
        );
        assert_eq!(result.code as i32, 109);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&message_of(&result)).expect("JSON detail"),
            serde_json::json!({"amountDuffs": 300_000, "requiredDuffs": 465_677})
        );
        assert_eq!(result.consensus_code, consensus_code);
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::MaybeSent
        );
        assert!(!result.retryable);
    }

    /// The wait-stream shape a state rejection arrives in: accepted by
    /// CheckTx, rejected at block execution.
    fn broadcast_rejection(cause: ConsensusError) -> dash_sdk::Error {
        dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
            code: cause.code(),
            message: cause.to_string(),
            cause: Some(cause),
            receipt: None,
            state_around_block: None,
        })
    }

    /// A rejected token operation keeps the catch-all result code it has
    /// always had, and the consensus verdict travels beside it. Both halves
    /// matter: the code is what existing hosts branch on, and the verdict is
    /// what a host needs to stop matching rendered text.
    #[test]
    fn should_carry_the_consensus_code_of_a_rejected_token_operation() {
        let error = PlatformWalletError::token_operation_failed(
            "claim",
            broadcast_rejection(already_claimed()),
        );
        let rendered = error.to_string();
        let result: PlatformWalletFFIResult = error.into();

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorUnknown,
            "the host-visible result code must not move for a token failure"
        );
        assert_eq!(result.consensus_code, 40722);
        assert_eq!(
            result.consensus_kind,
            PlatformWalletFFIConsensusErrorKind::State
        );
        assert_eq!(
            message_of(&result),
            rendered,
            "the Display rendering hosts already log must survive verbatim"
        );
    }

    /// The kind comes from the rejection's own family, not from the digits of
    /// its code: a basic rejection must not arrive labelled as a state one.
    #[test]
    fn should_report_the_family_of_a_basic_rejection() {
        let basic = ConsensusError::BasicError(BasicError::UnsupportedVersionError(
            UnsupportedVersionError::new(9, 1, 8),
        ));
        let expected_code = basic.code();
        let result: PlatformWalletFFIResult =
            PlatformWalletError::token_operation_failed("mint", broadcast_rejection(basic)).into();

        assert_eq!(
            result.consensus_kind,
            PlatformWalletFFIConsensusErrorKind::Basic
        );
        assert_eq!(result.consensus_code, expected_code);
    }

    /// Everything that is not a consensus rejection reports 0 / None, so a
    /// host can read `consensus_code == 0` as "nothing to branch on" without
    /// a second check.
    #[test]
    fn should_report_no_consensus_error_for_non_rejections() {
        let ok = PlatformWalletFFIResult::ok();
        assert_eq!(ok.consensus_code, 0);
        assert_eq!(ok.consensus_kind, PlatformWalletFFIConsensusErrorKind::None);

        let err = PlatformWalletFFIResult::err(PlatformWalletFFIResultCode::ErrorUnknown, "boom");
        assert_eq!(err.consensus_code, 0);
        assert_eq!(
            err.consensus_kind,
            PlatformWalletFFIConsensusErrorKind::None
        );

        let transport: PlatformWalletFFIResult = PlatformWalletError::token_operation_failed(
            "claim",
            dash_sdk::Error::Generic("boom".to_string()),
        )
        .into();
        assert_eq!(transport.consensus_code, 0);
        assert_eq!(
            transport.consensus_kind,
            PlatformWalletFFIConsensusErrorKind::None
        );

        // A rejection that was rendered into a string before it got here is
        // gone, however much its text looks like one.
        let stringified: PlatformWalletFFIResult =
            PlatformWalletError::TokenError(already_claimed().to_string()).into();
        assert_eq!(stringified.code, PlatformWalletFFIResultCode::ErrorUnknown);
        assert_eq!(stringified.consensus_code, 0);
        assert_eq!(
            stringified.consensus_kind,
            PlatformWalletFFIConsensusErrorKind::None
        );
    }

    /// A signer that cannot reach its key is not a Platform rejection, and it
    /// keeps the dedicated code hosts route to key repair.
    #[test]
    fn should_keep_the_signing_key_unavailable_code_for_a_token_operation() {
        let result: PlatformWalletFFIResult = PlatformWalletError::token_operation_failed(
            "claim",
            dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(format!(
                "{}no private key stored for 02abcd",
                rs_sdk_ffi::DASH_SDK_SIGNER_ERR_KEY_UNAVAILABLE_PREFIX
            ))),
        )
        .into();

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable
        );
        assert_eq!(result.consensus_code, 0);
        assert_eq!(
            result.consensus_kind,
            PlatformWalletFFIConsensusErrorKind::None
        );
    }

    /// The kind values are ABI, mirrored by hand in the Swift and Kotlin
    /// hosts, so pin them rather than trusting declaration order.
    #[test]
    fn should_pin_the_consensus_kind_discriminants() {
        assert_eq!(PlatformWalletFFIConsensusErrorKind::None as i32, 0);
        assert_eq!(PlatformWalletFFIConsensusErrorKind::Basic as i32, 1);
        assert_eq!(PlatformWalletFFIConsensusErrorKind::Signature as i32, 2);
        assert_eq!(PlatformWalletFFIConsensusErrorKind::Fee as i32, 3);
        assert_eq!(PlatformWalletFFIConsensusErrorKind::State as i32, 4);
    }

    /// Read a result's message back as an owned `String`. Every
    /// marketplace assertion below inspects the message, and the raw
    /// `CStr::from_ptr` dance is noise at each site.
    fn message_of(result: &PlatformWalletFFIResult) -> String {
        assert!(!result.message.is_null(), "result carries no message");
        unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned()
    }
}

#[cfg(test)]
mod identity_balance_error_tests {
    use super::*;
    #[test]
    fn should_distinguish_unavailable_network_balance_with_a_retryable_read_code() {
        let result = PlatformWalletFFIResult::from(
            PlatformWalletError::IdentityBalanceUnavailable([7; 32].into()),
        );
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorIdentityBalanceUnavailable
        );
        assert_eq!(result.code as u32, 58);
        assert!(!result.message.is_null());
    }
}

#[cfg(test)]
mod shielded_balance_held_tests {
    use super::*;

    /// Code 130 is ABI, mirrored by hand in the host enums.
    #[test]
    fn should_carry_a_held_shielded_balance_by_its_own_code() {
        let result: PlatformWalletFFIResult = PlatformWalletError::ShieldedBalanceHeld {
            available: 12_168_000,
            held: 199_777_000_000,
            required: Some(752_465_900),
        }
        .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedBalanceHeld
        );
        assert_eq!(result.code as i32, 130);
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert!(!result.retryable);
        let message = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_str()
            .unwrap();
        for amount in ["12168000", "199777000000", "752465900"] {
            assert!(message.contains(amount), "{message}");
        }
    }
}

#[cfg(test)]
mod private_contact_request_error_tests {
    use super::*;

    /// A contactInfo save refused over a stored document the wallet cannot read in full
    /// crosses with its own code and the reason in its message, as not sent and not retryable.
    /// Code 129 is ABI, mirrored by hand in the host enums.
    #[test]
    fn should_carry_a_contact_info_not_fully_readable_by_its_own_code() {
        use platform_wallet::wallet::identity::crypto::contact_info::UnreadableContactInfo;

        let result: PlatformWalletFFIResult = PlatformWalletError::ContactInfoNotFullyReadable {
            contact_id: dpp::prelude::Identifier::from([0xB1; 32]),
            reason: UnreadableContactInfo::UnsupportedVersion { major: 1, minor: 0 },
        }
        .into();
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorContactInfoNotFullyReadable
        );
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorContactInfoNotFullyReadable as i32,
            129
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert!(!result.retryable);
    }
    #[cfg(feature = "shielded")]
    use crate::shielded_send::{map_asset_lock_funding_result, map_spend_result};
    use dpp::prelude::Identifier;

    /// A token read the network does not serve yet (the token history
    /// listings before protocol version 14) arrives inside
    /// `TokenOperationFailed` and keeps the codes the bare SDK error has.
    #[test]
    fn should_keep_the_protocol_version_codes_for_a_refused_token_read() {
        let refused = |pinned: bool, cause: Option<Box<dash_sdk::Error>>| {
            PlatformWalletFFIResult::from(PlatformWalletError::token_operation_failed(
                "history read",
                dash_sdk::Error::ProtocolVersionNotActive {
                    method: "get_documents",
                    required: 14,
                    feature: Some("token history listings, newest first"),
                    network: 13,
                    pinned,
                    cause,
                },
            ))
        };
        let no_node = || {
            Some(Box::new(dash_sdk::Error::Generic(
                "no node answered".to_string(),
            )))
        };

        let lasting = refused(false, None);
        assert_eq!(
            lasting.code,
            PlatformWalletFFIResultCode::ErrorProtocolVersionNotActive
        );
        assert_eq!(lasting.code as u32, 70);

        // The version could not be confirmed: the network failing, not an
        // earlier version.
        let transient = refused(false, no_node());
        assert_eq!(transient.code, PlatformWalletFFIResultCode::ErrorUnknown);

        for cause in [None, no_node()] {
            let pinned = refused(true, cause);
            assert_eq!(
                pinned.code,
                PlatformWalletFFIResultCode::ErrorSdkPinnedBelowProtocolVersion
            );
            assert_eq!(pinned.code as u32, 75);
        }
    }

    /// A store the network does not serve yet (DashPay's private contact
    /// requests before protocol version 15) is told apart from a failure, so
    /// a host can stay quiet about it; a refusal that may lift soon, because
    /// the version could not be confirmed, is still the network failing; and
    /// an SDK pinned below the version, which only the host lifts, has its own
    /// code.
    #[test]
    fn should_tell_a_store_the_network_does_not_serve_yet_by_its_own_code() {
        let refused = |cause: Option<Box<dash_sdk::Error>>| {
            PlatformWalletFFIResult::from(PlatformWalletError::Sdk(
                dash_sdk::Error::ProtocolVersionNotActive {
                    method: "get_private_document_entries",
                    required: 15,
                    feature: None,
                    network: 14,
                    pinned: false,
                    cause,
                },
            ))
        };
        let lasting = refused(None);
        assert_eq!(
            lasting.code,
            PlatformWalletFFIResultCode::ErrorProtocolVersionNotActive
        );
        assert_eq!(lasting.code as u32, 70);

        let transient = refused(Some(Box::new(dash_sdk::Error::Generic(
            "no node answered".to_string(),
        ))));
        assert_eq!(transient.code, PlatformWalletFFIResultCode::ErrorUnknown);

        // A pinned SDK refuses whatever its query for the network's version
        // showed, with or without a cause: its own code, which a network
        // upgrade does not lift.
        for cause in [
            None,
            Some(Box::new(dash_sdk::Error::Generic(
                "no node answered".to_string(),
            ))),
        ] {
            let pinned = PlatformWalletFFIResult::from(PlatformWalletError::Sdk(
                dash_sdk::Error::ProtocolVersionNotActive {
                    method: "get_private_document_entries",
                    required: 15,
                    feature: None,
                    network: 14,
                    pinned: true,
                    cause,
                },
            ));
            assert_eq!(
                pinned.code,
                PlatformWalletFFIResultCode::ErrorSdkPinnedBelowProtocolVersion
            );
            assert_eq!(pinned.code as u32, 75);
        }

        // A provider that cannot give quorum keys at all is this SDK's setup,
        // not the network's version: the catch-all too.
        let misconfigured = refused(Some(Box::new(dash_sdk::Error::ContextProviderError(
            dash_sdk::error::ContextProviderError::Config("no quorum source".to_string()),
        ))));
        assert_eq!(
            misconfigured.code,
            PlatformWalletFFIResultCode::ErrorUnknown
        );
    }

    /// Code 131 is ABI, mirrored by hand in the host enums. Nothing was signed or paid, and the
    /// same call is not to be offered as a retry: a private request beside the public one is the
    /// user's choice.
    ///
    /// Both paths that report it carry it so: the blanket conversion, and the shielded spend
    /// contract the private send uses, which gives an error it does not name the generic wallet
    /// operation code.
    #[test]
    fn should_carry_a_delivered_public_request_by_its_own_code() {
        let delivered =
            || PlatformWalletError::PublicContactRequestAlreadyDelivered([7; 32].into());
        let mut results = vec![PlatformWalletFFIResult::from(delivered())];
        #[cfg(feature = "shielded")]
        results.push(map_spend_result(
            Err(delivered()),
            "private contact request",
        ));
        for result in results {
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorPublicContactRequestAlreadyDelivered
            );
            assert_eq!(result.code as i32, 131);
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::NotSent
            );
            assert!(!result.retryable);
            assert!(!result.message.is_null());
        }
    }

    #[test]
    fn should_tell_a_private_request_from_other_accept_failures_by_code() {
        let result = PlatformWalletFFIResult::from(
            PlatformWalletError::PrivateContactRequestNeedsPrivateReply([7; 32].into()),
        );
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorPrivateContactRequestNeedsPrivateReply
        );
        assert_eq!(result.code as u32, 68);
        assert!(!result.message.is_null());
    }

    /// A private request in flight, or paid and not yet read back, is pending
    /// rather than failed, whichever path reports it: the blanket conversion,
    /// and the shielded spend contract the private send and accepts use.
    #[test]
    fn should_report_a_pending_private_request_by_its_own_code() {
        let pending = || PlatformWalletError::PrivateContactRequestPending([7; 32].into());
        let result = PlatformWalletFFIResult::from(pending());
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorPrivateContactRequestPending
        );
        assert_eq!(result.code as u32, 71);
        #[cfg(feature = "shielded")]
        assert_eq!(
            map_spend_result(Err(pending()), "private contact request").code,
            PlatformWalletFFIResultCode::ErrorPrivateContactRequestPending
        );
    }

    /// A public request to a contact whose outcome is unconfirmed holds the
    /// pair by its own code, not as a private request pending, whichever path
    /// reports it: the blanket conversion, and the shielded spend contract the
    /// private send and accepts use.
    #[test]
    fn should_report_an_unconfirmed_public_request_by_its_own_code() {
        let unconfirmed = || PlatformWalletError::PublicContactRequestUnconfirmed([7; 32].into());
        let result = PlatformWalletFFIResult::from(unconfirmed());
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorPublicContactRequestUnconfirmed
        );
        assert_eq!(result.code as u32, 76);
        #[cfg(feature = "shielded")]
        assert_eq!(
            map_spend_result(Err(unconfirmed()), "private contact request").code,
            PlatformWalletFFIResultCode::ErrorPublicContactRequestUnconfirmed
        );
    }

    /// A failed identity lookup, which sent nothing, reaches the host by its
    /// own code rather than as the SDK error it wraps.
    #[test]
    fn should_report_a_failed_identity_lookup_by_its_own_code() {
        let result = PlatformWalletFFIResult::from(PlatformWalletError::IdentityLookupFailed {
            identity_id: [7; 32].into(),
            source: dash_sdk::Error::Generic("unreachable".to_string()),
        });
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorIdentityLookupFailed
        );
        assert_eq!(result.code as u32, 80);
    }

    /// A balance history read that could not reach consistent heights
    /// reaches the host by its own code with its message, not as an unknown
    /// error.
    #[test]
    fn should_report_inconsistent_balance_history_heights_by_their_own_code() {
        let mut result =
            PlatformWalletFFIResult::from(PlatformWalletError::BalanceHistoryInconsistentHeights {
                attempts: 3,
                required_height: 12,
                proved_height: 11,
            });

        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorBalanceHistoryInconsistentHeights
        );
        assert_eq!(result.code as u32, 83);
        let message = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_str()
            .expect("UTF-8 message")
            .to_owned();
        assert!(message.contains("height 11"), "{message}");
        assert!(message.contains("height 12"), "{message}");
        unsafe { platform_wallet_ffi_result_free(&mut result) };
    }

    /// A shielded tip refused while an earlier payment to its recipient is
    /// unresolved reaches the host by its own code, through the blanket
    /// conversion and the spend contract alike, never as unconfirmed.
    #[test]
    fn should_report_a_pending_shielded_tip_by_its_own_code() {
        let mut result = PlatformWalletFFIResult::from(PlatformWalletError::ShieldedTipPending);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedTipPending
        );
        assert_eq!(result.code as u32, 85);
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        #[cfg(feature = "shielded")]
        {
            assert_eq!(
                map_spend_result(Err(PlatformWalletError::ShieldedTipPending), "shielded tip").code
                    as u32,
                85
            );
        }
    }

    /// A payment refused while an earlier shielded transfer of the wallet is
    /// not settled reaches the host by its own code and as not sent, through
    /// the blanket conversion, the spend contract and the asset lock funding
    /// contract alike, also when the wallet wrapped it as refused before or
    /// after a dispatch.
    #[test]
    fn should_report_an_unresolved_shielded_transfer_by_its_own_code() {
        let mut result =
            PlatformWalletFFIResult::from(PlatformWalletError::ShieldedTransferUnresolved);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedTransferUnresolved
        );
        assert_eq!(result.code as u32, 133);
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        #[cfg(feature = "shielded")]
        {
            let mut spend = map_spend_result(
                Err(PlatformWalletError::ShieldedTransferUnresolved),
                "shielded transfer",
            );
            assert_eq!(spend.code as u32, 133);
            assert_eq!(
                spend.payment_delivery,
                PlatformWalletFFIPaymentDelivery::NotSent
            );
            unsafe { platform_wallet_ffi_result_free(&mut spend) };
            let mut funding = map_asset_lock_funding_result(
                Err(PlatformWalletError::ShieldedTransferUnresolved),
                "shielded fund-from-asset-lock",
            );
            assert_eq!(funding.code as u32, 133);
            assert_eq!(
                funding.payment_delivery,
                PlatformWalletFFIPaymentDelivery::NotSent
            );
            unsafe { platform_wallet_ffi_result_free(&mut funding) };
        }
    }

    /// A shielded tip refused because the name belongs to another identity
    /// than the contact it was started from reaches the host by its own
    /// code, naming both identities.
    #[test]
    fn should_report_a_shielded_tip_recipient_mismatch_by_its_own_code() {
        let mut result =
            PlatformWalletFFIResult::from(PlatformWalletError::ShieldedTipRecipientMismatch {
                expected: Identifier::from([1; 32]),
                resolved: Identifier::from([2; 32]),
            });
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedTipRecipientMismatch
        );
        assert_eq!(result.code as u32, 86);
        unsafe { platform_wallet_ffi_result_free(&mut result) };
    }

    /// The tip's typed refusals of a missing name, a missing shielded address
    /// and a recipient that changed since the review keep their own codes
    /// through the blanket conversion, classed not sent and not retryable,
    /// with a message that says the tip was not sent.
    #[test]
    fn should_report_the_tips_typed_recipient_refusals_by_their_own_codes() {
        for (error, code, raw) in [
            (
                PlatformWalletError::ShieldedTipNameNotFound {
                    username: "alice".to_string(),
                },
                PlatformWalletFFIResultCode::ErrorShieldedTipNameNotFound,
                95,
            ),
            (
                PlatformWalletError::ShieldedTipNoShieldedAddress {
                    username: "alice".to_string(),
                },
                PlatformWalletFFIResultCode::ErrorShieldedTipNoShieldedAddress,
                96,
            ),
            (
                PlatformWalletError::ShieldedTipRecipientChanged,
                PlatformWalletFFIResultCode::ErrorShieldedTipRecipientChanged,
                97,
            ),
        ] {
            let mut result = PlatformWalletFFIResult::from(error);
            assert_eq!(result.code, code);
            assert_eq!(result.code as u32, raw);
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::NotSent
            );
            assert!(!result.retryable);
            let message = unsafe { CStr::from_ptr(result.message) }
                .to_str()
                .expect("a UTF-8 message")
                .to_ascii_lowercase();
            assert!(message.contains("this tip was not sent"), "{message}");
            unsafe { platform_wallet_ffi_result_free(&mut result) };
        }
    }

    /// The busy code of a local shielded balance read keeps its raw value:
    /// hosts match on 87 to keep the last state and read again.
    #[test]
    fn should_pin_the_shielded_balance_busy_code() {
        assert_eq!(
            PlatformWalletFFIResultCode::ErrorShieldedBalanceBusy as u32,
            87
        );
        let mut result = PlatformWalletFFIResult::from(PlatformWalletError::ShieldedBalanceBusy);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedBalanceBusy
        );
        unsafe { platform_wallet_ffi_result_free(&mut result) };
    }

    /// Each key exchange refusal a host acts on differently crosses with its own code, pinned
    /// as the hosts mirror the numbers, with the wallet's message, not sent, and retryable as
    /// the wallet classed it. The refusals a host cannot lift keep the catch-all.
    #[test]
    fn should_report_the_key_exchange_refusals_by_what_a_host_does_about_them() {
        use PlatformWalletFFIResultCode as Code;
        let id = dpp::prelude::Identifier::from([7; 32]);
        let cases: Vec<(PlatformWalletError, Code, u32, bool)> = vec![
            (
                PlatformWalletError::KeyExchangeNoShieldedFunds { account: 0 },
                Code::ErrorKeyExchangeNoShieldedFunds,
                120,
                false,
            ),
            (
                PlatformWalletError::KeyExchangeShieldedBalanceNotKnown { account: 0 },
                Code::ErrorKeyExchangeShieldedBalanceNotKnown,
                121,
                true,
            ),
            (
                PlatformWalletError::KeyExchangeSigningKeyMissing { identity: id },
                Code::ErrorKeyExchangeSigningKeyMissing,
                122,
                false,
            ),
            (
                PlatformWalletError::KeyExchangeRecipientKeyMissing { recipient: id },
                Code::ErrorKeyExchangeRecipientUnavailable,
                123,
                false,
            ),
            (
                PlatformWalletError::KeyExchangeRecipientNotFound { recipient: id },
                Code::ErrorKeyExchangeRecipientUnavailable,
                123,
                false,
            ),
            (
                PlatformWalletError::KeyExchangePending { recipient: id },
                Code::ErrorKeyExchangePending,
                124,
                false,
            ),
            (
                PlatformWalletError::KeyExchangeAlreadyEstablished { counterparty: id },
                Code::ErrorKeyExchangeAlreadyEstablished,
                125,
                false,
            ),
            (
                PlatformWalletError::KeyExchangeScanBehind { entries_left: 3 },
                Code::ErrorKeyExchangeReadNotSettled,
                126,
                true,
            ),
            (
                PlatformWalletError::KeyExchangeProofStale {
                    identity: id,
                    proved_at_height: 9,
                },
                Code::ErrorKeyExchangeReadNotSettled,
                126,
                true,
            ),
            (
                PlatformWalletError::KeyExchangeSigningCutOffRefreshFailed {
                    source: dash_sdk::Error::Generic("switch transport failed".into()),
                },
                Code::ErrorKeyExchangeReadNotSettled,
                126,
                true,
            ),
            (
                PlatformWalletError::KeyExchangeSigningCutOffStale {
                    proved_at_height: 9,
                    needed_height: 10,
                },
                Code::ErrorKeyExchangeReadNotSettled,
                126,
                true,
            ),
            (
                PlatformWalletError::KeyExchangeKeyNoLongerInForce {
                    identity: id,
                    key_id: 6,
                },
                Code::ErrorKeyExchangeReadNotSettled,
                126,
                true,
            ),
            (
                PlatformWalletError::KeyExchangeRecipientKeysUnsettled {
                    recipient: id,
                    keys_read: 4,
                    more_keys: false,
                },
                Code::ErrorKeyExchangeReadNotSettled,
                126,
                true,
            ),
            (
                PlatformWalletError::KeyExchangeRecipientKeysUnsettled {
                    recipient: id,
                    keys_read: 4,
                    more_keys: true,
                },
                Code::ErrorKeyExchangeReadNotSettled,
                126,
                false,
            ),
            (
                PlatformWalletError::KeyExchangeSigningTurnedOff { off_since_ms: 5 },
                Code::ErrorKeyExchangeSigningTurnedOff,
                127,
                false,
            ),
            (
                PlatformWalletError::KeyExchangeRequestsUsedUp {
                    sender: id,
                    recipient: id,
                },
                Code::ErrorKeyExchangeRequestsUsedUp,
                128,
                false,
            ),
            (
                PlatformWalletError::KeyExchangeSameIdentity,
                Code::ErrorInvalidParameter,
                2,
                false,
            ),
            (
                PlatformWalletError::KeyExchangeSigningKeyNotHeld { identity: id },
                Code::ErrorUnknown,
                99,
                false,
            ),
            (
                PlatformWalletError::KeyExchangeNotSealed("no".into()),
                Code::ErrorUnknown,
                99,
                false,
            ),
        ];
        for (error, code, number, retryable) in cases {
            let display = error.to_string();
            let mut result = PlatformWalletFFIResult::from(error);
            assert_eq!(result.code, code, "{display}");
            assert_eq!(result.code as u32, number, "{display}");
            assert_eq!(
                unsafe { std::ffi::CStr::from_ptr(result.message) }.to_string_lossy(),
                display
            );
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::NotSent,
                "{display}"
            );
            assert_eq!(result.retryable, retryable, "{display}");
            unsafe { platform_wallet_ffi_result_free(&mut result) };
        }
    }

    /// A note no checkpoint covers yet is refused before the proof and the
    /// broadcast, so it reaches the host by its own retryable code with the
    /// wallet's own diagnostic (no code 19 prefix: for a token pool gap a
    /// retry after the next sync is not enough), never as the catch-all a host
    /// reads as possibly sent.
    #[test]
    fn should_report_an_unavailable_merkle_witness_by_its_own_code() {
        let result = PlatformWalletFFIResult::from(
            PlatformWalletError::ShieldedMerkleWitnessUnavailable("position 7".to_string()),
        );
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedMerkleWitnessUnavailable
        );
        assert_eq!(result.code as u32, 88);
        let message = unsafe { std::ffi::CStr::from_ptr(result.message) }.to_string_lossy();
        assert!(!message.contains("try again shortly"), "{message}");
        assert!(message.contains("position 7"), "{message}");
    }

    /// A shielded identity create proven unable to execute without its
    /// identity reaches the host by its own code, with its message, and no
    /// consensus code: the proof is the reads, not a node's verdict.
    #[test]
    fn should_report_a_consumed_shielded_identity_create_by_its_own_code() {
        let consumed = PlatformWalletError::ShieldedIdentityCreateInputsConsumed {
            identity_id: dpp::prelude::Identifier::from([7u8; 32]),
            consumed_by_height: 12,
            reason: "result wait failed".to_string(),
        };
        let rendered = consumed.to_string();
        let result = PlatformWalletFFIResult::from(consumed);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorShieldedIdentityCreateInputsConsumed
        );
        assert_eq!(result.code as u32, 91);
        assert_eq!(result.consensus_code, 0);
        let msg = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(msg, rendered, "Display payload must survive verbatim");
    }

    /// A public contact request a loaded wallet refuses until its private
    /// payments are restored reaches the host by its own code, not as a
    /// contact's pending request.
    #[test]
    fn should_report_unrestored_private_payments_by_their_own_code() {
        let result =
            PlatformWalletFFIResult::from(PlatformWalletError::PrivateContactPaymentsNotRestored);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorPrivateContactPaymentsNotRestored
        );
        assert_eq!(result.code as u32, 72);
        #[cfg(feature = "shielded")]
        assert_eq!(
            map_spend_result(
                Err(PlatformWalletError::PrivateContactPaymentsNotRestored),
                "private contact request"
            )
            .code,
            PlatformWalletFFIResultCode::ErrorPrivateContactPaymentsNotRestored
        );
    }

    /// A private payment over a persister that cannot keep its recovery marker
    /// reaches the host by its own code, as does a spend whose broadcast may
    /// have been delivered by the broadcast-failed one.
    #[test]
    fn should_report_unsupported_private_recovery_by_its_own_code() {
        let result =
            PlatformWalletFFIResult::from(PlatformWalletError::PrivateContactRecoveryUnsupported);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorPrivateContactRecoveryUnsupported
        );
        assert_eq!(result.code as u32, 73);
        // A broadcast that may have been delivered reads as unconfirmed.
        let delivered = PlatformWalletFFIResult::from(
            PlatformWalletError::ShieldedBroadcastMaybeDelivered("unavailable".to_string()),
        );
        assert_eq!(
            delivered.code,
            PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed
        );
        // The explicit private send and accept report them through the spend
        // contract alike.
        #[cfg(feature = "shielded")]
        {
            assert_eq!(
                map_spend_result(
                    Err(PlatformWalletError::PrivateContactRecoveryUnsupported),
                    "private contact request"
                )
                .code,
                PlatformWalletFFIResultCode::ErrorPrivateContactRecoveryUnsupported
            );
            assert_eq!(
                map_spend_result(
                    Err(PlatformWalletError::ShieldedBroadcastMaybeDelivered(
                        "unavailable".to_string()
                    )),
                    "private contact request"
                )
                .code,
                PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed
            );
        }
    }

    /// The private store read that did not finish before a contact request
    /// was decided reaches the host by its own code, not as a pending request,
    /// through the blanket conversion and the spend contract alike; and so
    /// does a pair whose requests went privately, which the in-kind accept
    /// raises, beside the codes the spend contract already kept.
    #[test]
    fn should_report_an_unfinished_private_store_read_by_its_own_code() {
        let not_read = || PlatformWalletError::PrivateContactStoreNotRead([7; 32].into());
        let result = PlatformWalletFFIResult::from(not_read());
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorPrivateContactStoreNotRead
        );
        assert_eq!(result.code as u32, 74);
        #[cfg(feature = "shielded")]
        {
            let through_spend = |error: PlatformWalletError| {
                map_spend_result(Err(error), "private contact request").code as u32
            };
            assert_eq!(through_spend(not_read()), 74);
            assert_eq!(
                through_spend(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(
                    [7; 32].into()
                )),
                68
            );
            assert_eq!(
                through_spend(PlatformWalletError::PrivateContactRequestPending(
                    [7; 32].into()
                )),
                71
            );
            assert_eq!(
                through_spend(PlatformWalletError::PrivateContactPaymentsNotRestored),
                72
            );
            assert_eq!(
                through_spend(PlatformWalletError::PrivateContactRecoveryUnsupported),
                73
            );
            assert_eq!(
                through_spend(PlatformWalletError::WalletRemovedBeforeSend(
                    "removed".to_string()
                )),
                98
            );
        }
    }

    /// The SDK's unconfirmed outcome keeps its unconfirmed code (20) through
    /// the shielded spend contract, as through the blanket conversion: it may
    /// have executed, so it never reads as a failure a host may retry.
    #[cfg(feature = "shielded")]
    #[test]
    fn should_keep_an_unconfirmed_sdk_outcome_unconfirmed_through_the_spend_contract() {
        let unconfirmed = || {
            PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                dash_sdk::Error::Generic("the acknowledgement was lost".into()),
            )))
        };
        assert_eq!(
            map_spend_result(Err(unconfirmed()), "shielded transfer").code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
        );
        assert_eq!(
            PlatformWalletFFIResult::from(unconfirmed()).code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
        );
    }

    /// An identity the wallet does not hold reaches the host by its own code,
    /// not the catch-all.
    #[test]
    fn should_report_an_identity_the_wallet_does_not_hold_by_its_own_code() {
        let result =
            PlatformWalletFFIResult::from(PlatformWalletError::IdentityNotFound([7; 32].into()));
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorIdentityNotFound
        );
        assert_eq!(result.code as u32, 7);
    }
}

#[cfg(test)]
mod payment_delivery_tests {
    use super::*;
    #[cfg(feature = "shielded")]
    use crate::shielded_send::map_spend_result;
    use dpp::address_funds::PlatformAddress;
    use dpp::prelude::Identifier;

    fn out_point() -> dashcore::OutPoint {
        dashcore::OutPoint::new(dashcore::Txid::from_byte_array([3; 32]), 1)
    }

    /// Wallet errors of every class and every shared code.
    fn errors() -> Vec<PlatformWalletError> {
        vec![
            PlatformWalletError::ShieldedBroadcastFailed("refused".into()),
            PlatformWalletError::ShutdownIncomplete("drain".into()),
            PlatformWalletError::PersisterStore(
                platform_wallet::changeset::PersistenceError::backend_with_kind(
                    PersistenceErrorKind::Transient,
                    std::io::Error::other("busy"),
                ),
            ),
            PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "transfer",
                reason: "timeout".into(),
                refusal: None,
            },
            PlatformWalletError::ShieldedBroadcastMaybeDelivered("transport".into()),
            PlatformWalletError::ShieldedNoRecordedAnchor("mid-block".into()),
            PlatformWalletError::TransactionBroadcast("rejected".into()),
            PlatformWalletError::TransactionBroadcastUnconfirmed("timeout".into()),
            PlatformWalletError::StaleReservation,
            PlatformWalletError::PreparedPaymentAddressTaken("taken".into()),
            PlatformWalletError::WalletRemovedBeforeSend("w".into()),
            PlatformWalletError::InputMidBroadcast {
                outpoint: out_point(),
            },
            PlatformWalletError::InputSumOverflow,
            PlatformWalletError::AssetLockInsufficientFunds {
                available: 1,
                required: 2,
            },
            PlatformWalletError::AssetLockFundsAwaitingFinality { waiting: 1 },
            PlatformWalletError::CoreFundsAwaitingFinality { waiting: 1 },
            PlatformWalletError::AssetLockNotTracked(out_point()),
            PlatformWalletError::AssetLockAlreadyConsumed(out_point()),
            PlatformWalletError::FinalityTimeout(out_point()),
            PlatformWalletError::FinalityWaitCancelled(out_point()),
            PlatformWalletError::AssetLockInputContested {
                out_point: out_point(),
                input: out_point(),
                spent_by: dashcore::Txid::from_byte_array([4; 32]),
                height: None,
            },
            PlatformWalletError::AssetLockRecipientMismatch {
                out_point: out_point(),
                recorded: [1; 43],
                requested: [2; 43],
            },
            PlatformWalletError::AssetLockTransaction("funded".into()),
            PlatformWalletError::AddressNonceMismatch {
                address: PlatformAddress::P2pkh([7; 20]),
                provided_nonce: 1,
                expected_nonce: 2,
            },
            PlatformWalletError::PlatformShieldCapacityExceeded {
                available: 1,
                required: 2,
            },
            PlatformWalletError::MasternodeWithdrawalUnconfirmed {
                identity_id: Identifier::from([1; 32]),
                amount_credits: 5,
                reason: "timeout".into(),
            },
            PlatformWalletError::InvalidParameter("bad".into()),
            PlatformWalletError::IdentityNotFound(Identifier::from([2; 32])),
            PlatformWalletError::TransactionBuild("fee".into()),
            PlatformWalletError::ShieldedBuildError("after".into()),
            PlatformWalletError::WalletNotFound("w".into()),
            PlatformWalletError::Sdk(dash_sdk::Error::Generic("transport".into())),
            PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                dash_sdk::Error::Generic("no proof".into()),
            ))),
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(
                format!(
                    "{}no key",
                    platform_wallet::error::SIGNER_KEY_UNAVAILABLE_PREFIX
                ),
            ))),
            PlatformWalletError::RefusedBeforeDispatch {
                source: Box::new(PlatformWalletError::InsufficientIdentityCredits {
                    identity_id: Identifier::from([3; 32]),
                    required: 2,
                    available: 1,
                }),
            },
            PlatformWalletError::RefusedBeforeDispatch {
                source: Box::new(PlatformWalletError::PublicContactRequestUnconfirmed(
                    Identifier::from([4; 32]),
                )),
            },
        ]
    }

    /// A refusal the wallet proved came before the dispatch keeps its
    /// source's code, through the blanket conversion and the spend mapping,
    /// and is `NotSent` with its source's retry decision.
    #[test]
    fn should_keep_the_source_code_of_a_refusal_before_dispatch() {
        let sources = || {
            [
                (
                    PlatformWalletError::DocumentPriceChanged {
                        document_id: Identifier::from([5; 32]),
                        expected: 1,
                        actual: 2,
                    },
                    PlatformWalletFFIResultCode::ErrorDocumentPriceChanged,
                ),
                (
                    PlatformWalletError::InsufficientIdentityCredits {
                        identity_id: Identifier::from([3; 32]),
                        required: 2,
                        available: 1,
                    },
                    PlatformWalletFFIResultCode::ErrorInsufficientIdentityCredits,
                ),
                (
                    PlatformWalletError::PublicContactRequestUnconfirmed(Identifier::from([4; 32])),
                    PlatformWalletFFIResultCode::ErrorPublicContactRequestUnconfirmed,
                ),
                // A tracked owner-key withdrawal the read owner identity cannot sign.
                (
                    PlatformWalletError::InvalidIdentityData("no enabled owner key".into()),
                    PlatformWalletFFIResultCode::ErrorUnknown,
                ),
            ]
        };
        let refused = |index: usize| {
            let (source, code) = sources().into_iter().nth(index).expect("a source at index");
            let rendered = format!("{source:?}");
            (
                PlatformWalletError::RefusedBeforeDispatch {
                    source: Box::new(source),
                },
                code,
                rendered,
            )
        };
        for index in 0..sources().len() {
            let (error, code, rendered) = refused(index);
            let mut result: PlatformWalletFFIResult = error.into();
            assert_eq!(result.code, code, "{rendered}");
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::NotSent,
                "{rendered}"
            );
            assert!(!result.retryable, "{rendered}");
            unsafe { platform_wallet_ffi_result_free(&mut result) };
            // The spend mapping keeps the codes it maps typed (the marketplace
            // codes and the catch-all are not among them, unwrapped or not).
            #[cfg(feature = "shielded")]
            if !matches!(
                code,
                PlatformWalletFFIResultCode::ErrorDocumentPriceChanged
                    | PlatformWalletFFIResultCode::ErrorUnknown
            ) {
                let mut spent =
                    map_spend_result(Err(refused(index).0), "shielded deposit from identity");
                assert_eq!(spent.code, code, "{rendered}");
                assert_eq!(
                    spent.payment_delivery,
                    PlatformWalletFFIPaymentDelivery::NotSent,
                    "{rendered}"
                );
                unsafe { platform_wallet_ffi_result_free(&mut spent) };
            }
        }
    }

    /// The `held_asset_lock` a result must carry for `error`: its outpoint
    /// under `LockHeld`, all zero otherwise.
    fn expected_held_asset_lock(error: &PlatformWalletError) -> ([u8; 32], u32) {
        match error.held_asset_lock() {
            Some(out_point) => (out_point.txid.to_byte_array(), out_point.vout),
            None => ([0; 32], 0),
        }
    }

    #[test]
    fn should_carry_the_wallet_errors_own_class() {
        for error in errors() {
            let expected: PlatformWalletFFIPaymentDelivery = error.payment_delivery().into();
            let retryable = error.is_retryable();
            let held = expected_held_asset_lock(&error);
            let rendered = format!("{error:?}");
            let result = PlatformWalletFFIResult::from(error);
            assert_eq!(result.payment_delivery, expected, "{rendered}");
            assert_eq!(result.retryable, retryable, "{rendered}");
            assert_eq!(
                (result.held_asset_lock.txid, result.held_asset_lock.vout),
                held,
                "{rendered}"
            );
        }
    }

    #[cfg(feature = "shielded")]
    #[test]
    fn should_keep_the_class_through_the_spend_mapping() {
        for error in errors() {
            let expected: PlatformWalletFFIPaymentDelivery = error.payment_delivery().into();
            let retryable = error.is_retryable();
            let held = expected_held_asset_lock(&error);
            let rendered = format!("{error:?}");
            let result = map_spend_result(Err(error), "shielded transfer");
            assert_eq!(result.payment_delivery, expected, "{rendered}");
            assert_eq!(result.retryable, retryable, "{rendered}");
            assert_eq!(
                (result.held_asset_lock.txid, result.held_asset_lock.vout),
                held,
                "{rendered}"
            );
        }
        // A pre-dispatch failure folded into the shared code stays "not sent".
        let folded = map_spend_result(
            Err(PlatformWalletError::TransactionBuild("fee".into())),
            "shielded transfer",
        );
        assert_eq!(
            folded.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        assert_eq!(
            folded.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert_eq!(
            map_spend_result(Ok(()), "shielded transfer").payment_delivery,
            PlatformWalletFFIPaymentDelivery::None
        );
    }

    /// A result no wallet error is behind carries no class of its own: the
    /// FFI never guesses one from the code, whichever code it is.
    #[test]
    fn should_leave_a_result_built_from_a_code_unclassified() {
        assert_eq!(
            PlatformWalletFFIResult::ok().payment_delivery,
            PlatformWalletFFIPaymentDelivery::None
        );
        for code in [
            PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed,
            PlatformWalletFFIResultCode::ErrorShieldedBroadcastFailed,
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            PlatformWalletFFIResultCode::ErrorUnknown,
            PlatformWalletFFIResultCode::ErrorNullPointer,
        ] {
            let result = PlatformWalletFFIResult::err(code, "x");
            assert_eq!(
                result.payment_delivery,
                PlatformWalletFFIPaymentDelivery::Unknown,
                "{code:?}"
            );
            assert!(!result.retryable, "{code:?}");
            assert_eq!(
                (result.held_asset_lock.txid, result.held_asset_lock.vout),
                ([0; 32], 0),
                "{code:?}"
            );
        }
    }
}
