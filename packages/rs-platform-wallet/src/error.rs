use dash_sdk::error::ContextProviderError;
use dash_sdk::platform::dashpay::InvitationError;
use dash_sdk::platform::private_document_seal::PrivateDocumentSealError;
use dashcore::sml::llmq_entry_verification::LLMQEntryVerificationStatus;
use dpp::address_funds::PlatformAddress;
use dpp::consensus::state::address_funds::AddressInvalidNonceError;
use dpp::consensus::state::identity::invalid_identity_revision_error::InvalidIdentityRevisionError;
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::identity::{KeyType, Purpose, SecurityLevel};
use dpp::prelude::{AddressNonce, CoreBlockHeight};
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::Network;

use crate::changeset::{PersistenceError, PersistenceErrorKind, PlatformWalletPersistence};

pub use dash_sdk::platform::transition::asset_lock_submission::{
    as_asset_lock_proof_cl_height_too_low, as_state_transition_max_size_exceeded,
    is_asset_lock_already_consumed, is_instant_lock_proof_invalid,
};

/// Declaratively defines `PlatformWalletError` together with its exhaustive
/// `payment_delivery()`, `is_retryable()`, and `refuses_asset_lock_resume()`
/// tables so every variant specifies its classification once at its definition.
macro_rules! define_platform_wallet_errors {
    (
        $(
            $(#[$meta:meta])*
            $variant:ident
            $( ( $($tuple_ty:tt)* ) )?
            $( { $($struct_fields:tt)* } )?
            => $class:tt $( { $($custom:tt)* } )? $( [ $flag:ident ] )?
        ),* $(,)?
    ) => {
        /// Errors that can occur in platform wallet operations.
        #[derive(Debug, thiserror::Error)]
        pub enum PlatformWalletError {
            $(
                $(#[$meta])*
                $variant $( ( $($tuple_ty)* ) )? $( { $($struct_fields)* } )?,
            )*
        }

        impl PlatformWalletError {
            /// Whether the payment this error ended may have left the wallet.
            ///
            /// `NotSent` leaves nothing of this attempt to wait for; `MaybeSent`
            /// waits for sync and never offers a second payment; `LockHeld` names
            /// the tracked asset lock to resume instead of funding a new one.
            pub fn payment_delivery(&self) -> PaymentDelivery {
                use PaymentDelivery::{LockHeld, MaybeSent, NotSent};
                match self {
                    $(
                        define_platform_wallet_errors!(@pat $variant $( ( $($tuple_ty)* ) )? $( { $($struct_fields)* } )?) => {
                            define_platform_wallet_errors!(@delivery self, $class $( { $($custom)* } )?)
                        }
                    )*
                }
            }

            /// Whether a host may run the failed operation again.
            ///
            /// Never `true` for `MaybeSent` or `LockHeld` (which goes on by
            /// resuming `held_asset_lock()`). Under `NotSent`, `true` only for
            /// transient failures that retrying the same call can get past.
            pub fn is_retryable(&self) -> bool {
                if !matches!(self.payment_delivery(), PaymentDelivery::NotSent) {
                    return false;
                }
                match self {
                    $(
                        define_platform_wallet_errors!(@pat $variant $( ( $($tuple_ty)* ) )? $( { $($struct_fields)* } )?) => {
                            define_platform_wallet_errors!(@retryable self, $class $( { $($custom)* } )?)
                        }
                    )*
                }
            }

            /// Whether this error (read through payment-class wrappers) refuses
            /// resuming a tracked asset lock.
            pub(crate) fn refuses_asset_lock_resume(&self) -> bool {
                match self.dispatched_source() {
                    $(
                        define_platform_wallet_errors!(@pat $variant $( ( $($tuple_ty)* ) )? $( { $($struct_fields)* } )?) => {
                            define_platform_wallet_errors!(@refuses_resume $( $flag )?)
                        }
                    )*
                }
            }
        }
    };

    (@pat $variant:ident) => { Self::$variant };
    (@pat $variant:ident ( $($t:tt)* )) => { Self::$variant(..) };
    (@pat $variant:ident { $($f:tt)* }) => { Self::$variant { .. } };

    (@delivery $self_val:ident, NotSent) => { PaymentDelivery::NotSent };
    (@delivery $self_val:ident, Retryable) => { PaymentDelivery::NotSent };
    (@delivery $self_val:ident, MaybeSent) => { PaymentDelivery::MaybeSent };
    (@delivery $self_val:ident, Custom { delivery: $d:expr, retryable: $r:expr }) => {
        { let f: fn(&PlatformWalletError) -> PaymentDelivery = $d; f($self_val) }
    };

    (@retryable $self_val:ident, NotSent) => { false };
    (@retryable $self_val:ident, Retryable) => { true };
    (@retryable $self_val:ident, MaybeSent) => { false };
    (@retryable $self_val:ident, Custom { delivery: $d:expr, retryable: $r:expr }) => {
        { let f: fn(&PlatformWalletError) -> bool = $r; f($self_val) }
    };

    (@refuses_resume refuses_resume) => { true };
    (@refuses_resume) => { false };
}

define_platform_wallet_errors! {
    #[error("An erase for this document is already in flight; read history before retrying")]
    DocumentEraseBusy => NotSent,

    #[error("Wallet creation failed: {0}")]
    WalletCreation(String) => NotSent,

    /// The persister failed to load the client start state during rehydration.
    #[error("failed to load persisted client state: {0}")]
    PersisterLoad(#[source] crate::changeset::PersistenceError) => Custom { delivery: |_self| NotSent, retryable: |s| match s { Self::PersisterLoad(src) => src.is_transient(), _ => false } },

    /// A wallet changeset could not be stored. Wallet registration and balance
    /// refresh preserve the typed cause; other best-effort writers may log it.
    #[error("failed to persist wallet changeset: {0}")]
    PersisterStore(#[source] crate::changeset::PersistenceError) => Custom { delivery: |_self| NotSent, retryable: |s| match s { Self::PersisterStore(src) => src.is_transient(), _ => false } },

    /// A persister `flush` failed: the commit of rounds a backend whose
    /// `store` only buffers was still holding. It keeps the flush's own
    /// classification, which means something different from a store's:
    #[error("failed to commit buffered wallet changesets: {0}")]
    PersisterFlush(#[source] crate::changeset::PersistenceError) => NotSent,

    /// Restoring persisted platform-address state into a freshly registered
    /// wallet failed. Boxed to break the recursion; the inner variant and its
    /// `#[source]` chain survive intact.
    #[error("failed to restore persisted platform-address state: {0}")]
    PersisterRestore(#[source] Box<PlatformWalletError>) => NotSent,

    #[error("Wallet not found: {0}")]
    WalletNotFound(String) => MaybeSent,

    /// The wallet lacks an account the operation needs, such as BIP-44
    /// account 0. Distinct from [`Self::WalletNotFound`] because the wallet
    /// itself is still there.
    #[error("Account not found: {0}")]
    AccountNotFound(String) => NotSent,

    /// A payment refused before anything reached the network: its wallet
    /// was removed or re-created after the handle it came through was
    /// taken. A prepared payment refused at send was abandoned; a build
    /// refused at funding reserved nothing. Distinct from
    /// [`Self::WalletNotFound`] so a host can tell the user nothing was sent
    /// without trusting where a lookup failed.
    #[error("wallet {0} was removed or re-created before the payment was sent; nothing was sent")]
    WalletRemovedBeforeSend(String) => NotSent,

    /// A prepared contact payment refused at send because its address is no
    /// longer free: another payment to the contact took it, a payment was
    /// seen at it on-chain, or it left the contact's pool. Nothing was sent
    /// and the inputs were released; preparing the payment again picks a
    /// fresh address.
    #[error("{0}; nothing was sent — prepare the payment again")]
    PreparedPaymentAddressTaken(String) => NotSent,

    #[error("Wallet already exists: {0}")]
    WalletAlreadyExists(String) => NotSent,

    #[error("Identity already exists: {0}")]
    IdentityAlreadyExists(Identifier) => NotSent,

    #[error("Identity not found: {0}")]
    IdentityNotFound(Identifier) => NotSent,

    /// The wallet owns the identity, but the queried Platform node has no
    /// balance yet. This may be transient immediately after registration.
    #[error("Platform balance unavailable for identity {0}; retry against an up-to-date node")]
    IdentityBalanceUnavailable(Identifier) => Retryable,

    #[error("No primary identity set")]
    NoPrimaryIdentity => NotSent,

    #[error("Invalid identity data: {0}")]
    InvalidIdentityData(String) => MaybeSent,

    /// No key of the identity can sign `transition`: none has one of `purposes`, one of
    /// `security_levels` and one of `key_types` while also being enabled, unexpired and inside
    /// its contract bounds.
    #[error(
        "identity {identity_id} has no usable key with purpose in {purposes:?} \
         of type {key_types:?} at security level {security_levels:?} to sign {transition}"
    )]
    NoUsableSigningKey {
        identity_id: Identifier,
        purposes: Vec<Purpose>,
        security_levels: Vec<SecurityLevel>,
        key_types: Vec<KeyType>,
        transition: String,
    } => NotSent,

    /// A DashPay invitation link's voucher key is for the other network (a
    /// testnet link opened in a mainnet wallet, or the reverse). Definitive:
    #[error("invitation is for the {invitation:?} network but this wallet is on {wallet:?}")]
    InvitationNetworkMismatch {
        invitation: Network,
        wallet: Network,
    } => NotSent,

    /// The invitation's identity is this wallet's: the wallet already records
    /// it in one of its registration slots. No key the identity holds decides
    /// this. Nothing was recorded, and nothing was broadcast unless a node
    /// that lagged behind let the claim through; the host loads the identity
    /// the way it loads any of its own. The claim wraps the preflight's in
    /// [`Self::RefusedBeforeDispatch`] (`NotSent`).
    #[error("invitation was already claimed by this wallet as identity {identity_id}")]
    InvitationClaimedByThisWallet { identity_id: Identifier } => MaybeSent,

    /// The invitation is claimed and this wallet does not record its
    /// identity, so whose claim it is is unknown: usually someone else's, or
    /// an earlier claim of this wallet whose result was lost before it was
    /// recorded (a rescan records it). No key the identity holds decides
    /// this. Nothing was broadcast unless a node that lagged behind let the
    /// claim through; the preflight's is wrapped in
    /// [`Self::RefusedBeforeDispatch`] (`NotSent`).
    #[error(
        "invitation was already claimed by identity {identity_id}; if this wallet \
         submitted the claim earlier, rescan its identities to load it"
    )]
    InvitationAlreadyClaimed { identity_id: Identifier } => MaybeSent,

    /// A key of the claim is already registered to another identity, so
    /// Platform would refuse the claim and charge the voucher. `identity_id`
    /// is that identity when the claim's lookup found it, `None` when
    /// Platform refused the broadcast; `rejection` is then that refusal,
    /// kept for its consensus code.
    #[error("{}", match identity_id {
        Some(id) => format!("a key of this invitation claim is already registered to identity {id}"),
        None => "a key of this invitation claim is already registered to another identity".to_string(),
    })]
    InvitationKeysAlreadyRegistered {
        identity_id: Option<Identifier>,
        #[source]
        rejection: Option<dash_sdk::Error>,
    } => Custom { delivery: |s| match s { Self::InvitationKeysAlreadyRegistered { rejection: None, .. } => NotSent, _ => MaybeSent }, retryable: |_| false },

    /// The claim's identity lookups could not be verified yet (the trusted
    /// quorum source is not ready). Nothing was broadcast; retry once synced.
    #[error("cannot verify Platform's answer for the invitation claim yet: {0}")]
    InvitationNotReady(#[source] dash_sdk::Error) => Retryable,

    /// A persister `store(...)` round failed. Returned (not swallowed) by
    /// user-initiated writes whose loss leaves a silent, non-self-healing
    /// broken state — e.g. a reject tombstone that, if not persisted, lets
    /// the rejected contact resurrect on the next launch. The in-memory
    /// mutation has already happened for this session; the error tells the
    /// caller (FFI → UI) to surface the failure and retry rather than
    /// reporting a success that didn't reach disk.
    #[error("Failed to persist state: {0}")]
    Persistence(String) => MaybeSent,

    #[error("Contact request not found: {0}")]
    ContactRequestNotFound(Identifier) => NotSent,

    #[error("Identity index not set for identity {0} — register or discover the identity first")]
    IdentityIndexNotSet(Identifier) => NotSent,

    /// A gap-limit scan ended empty with at least one index left unanswered.
    /// Distinct from an empty success: it means "we do not know", so the
    /// caller must retry rather than record that the seed owns no identity.
    #[error(
        "Identity discovery incomplete: {failed_probes} of {probed} index probe(s) from {start_index} \
         could not reach Platform and no identity was found; last error: {source}"
    )]
    IdentityDiscoveryIncomplete {
        start_index: u32,
        probed: u32,
        failed_probes: u32,
        #[source]
        source: Box<dash_sdk::Error>,
    } => NotSent,

    #[error(
        "DashPay receiving account already exists for identity {identity} with contact {contact} on network {network:?} (account index {account_index})"
    )]
    DashpayReceivingAccountAlreadyExists {
        identity: Identifier,
        contact: Identifier,
        network: Network,
        account_index: u32,
    } => NotSent,

    #[error(
        "DashPay external account already exists for identity {identity} with contact {contact} on network {network:?} (account index {account_index})"
    )]
    DashpayExternalAccountAlreadyExists {
        identity: Identifier,
        contact: Identifier,
        network: Network,
        account_index: u32,
    } => NotSent,

    /// key-wallet could not build the address pools of a DashPay account
    /// from its xpub.
    #[error("Failed to build DashPay account {account_type}: {source}")]
    DashpayAccountBuild {
        account_type: AccountType,
        #[source]
        source: key_wallet::Error,
    } => NotSent,

    #[error("Asset lock transaction failed: {0}")]
    AssetLockTransaction(String) => MaybeSent,

    #[error("Transaction broadcast failed: {0}")]
    TransactionBroadcast(String) => NotSent,

    /// A Core transaction or Platform state transition has an
    /// **ambiguous** outcome. Reconcile it before submitting a replacement.
    #[error(
        "Transaction outcome unknown — it may already have executed; \
         sync and reconcile the original operation before submitting another: {0}"
    )]
    TransactionBroadcastUnconfirmed(String) => MaybeSent,

    /// A finalized transaction handle
    /// (`core_wallet_tx_builder_finalize` → `broadcast_finalized_transaction`)
    /// was held long enough that its funding reservation may already have been
    /// swept and re-selected by key-wallet's TTL: the wallet's
    /// `last_processed_height` advanced at least
    /// `RESERVATION_MAX_AGE_BLOCKS`
    /// blocks past the height the reservation was stamped at
    /// ([`SignedCoreTransaction::reservation_height`](crate::SignedCoreTransaction::reservation_height)).
    #[error("finalized transaction reservation has outlived its lifetime; rebuild the payment")]
    StaleReservation => NotSent,

    #[error("Transaction building failed: {0}")]
    TransactionBuild(String) => NotSent,

    /// Coin selection picked an outpoint that a broadcast dispatch is still
    /// holding — the transaction spending it is in flight, or has reached the
    /// network and has not yet been observed spent by this wallet
    /// ([`WalletGeneration::in_broadcast_conflict`](crate::wallet::core::WalletGeneration::in_broadcast_conflict)).
    #[error(
        "selected input {outpoint} is mid-broadcast by an in-flight dispatch; \
         retry after it completes"
    )]
    InputMidBroadcast { outpoint: dashcore::OutPoint } => NotSent,

    /// The address handed to [`CoreWallet::sign_message`] cannot be a signing
    /// target at all: unparseable, encoded for a different network than the
    /// wallet's, or not P2PKH. A caller-input error — the classic Dash
    /// signed-message format recovers a public key and compares its
    /// `PubkeyHash` payload, so P2SH / SegWit payloads have no defined
    /// verification and are refused rather than signed into something no
    /// verifier accepts. `reason` names which of the three it was.
    #[error("message-signing address {address:?} is unusable: {reason}")]
    MessageSigningAddressInvalid { address: String, reason: String } => NotSent,

    /// The bytes handed to `core_wallet_sign_message` as the message are not
    /// valid UTF-8, so there is no string to sign. Caller input, exactly like
    /// [`Self::MessageSigningAddressInvalid`] — and given its own variant for
    /// the same reason the address case has one: these errors exist to name
    /// *which argument* the caller must fix, and reusing the address variant
    /// for a message problem would render "address … is unusable" over a
    /// perfectly good address.
    #[error("the message to sign for address {address} is not valid UTF-8: {reason}")]
    MessageSigningMessageInvalid { address: String, reason: String } => NotSent,

    /// [`CoreWallet::sign_message`] holds no usable signing key for a
    /// well-formed P2PKH address on the right network. Two producers:
    #[error(
        "no signing key for message-signing address {address}: it belongs to no \
         signable funds account of this wallet"
    )]
    MessageSigningKeyUnavailable { address: String } => NotSent,

    /// [`CoreWallet::sign_message`] resolved a derivation path for the address
    /// but could not produce a signature over it. Four causes, all carried in
    /// `reason`: the signer backend does not advertise
    /// [`SignerMethod::Digest`], so it cannot sign a host-computed digest at
    /// all and is refused before it is ever invoked; the [`Signer`] itself
    /// failed (Keystore/Keychain round-trip); the public key it returned does
    /// not hash to the target address (a path-resolution bug — the guard exists
    /// so a wrong-key signature can never be handed out as if it were the
    /// address owner's); or no recovery id in `0..=3` recovers that public key.
    #[error("message signing failed for address {address}: {reason}")]
    MessageSigningFailed { address: String, reason: String } => NotSent,

    /// Atomic Core finalization could not select enough unreserved funds.
    #[error(
        "insufficient unreserved Core funds on {account_type:?} account {account_index}: \
         available {available:?}, required {required:?}"
    )]
    CoreInsufficientFunds {
        account_type: AccountTypePreference,
        account_index: u32,
        available: Option<u64>,
        required: Option<u64>,
    } => NotSent,

    /// Atomic Core finalization could not select enough unreserved funds for a
    /// POOLED build (more than one funding source offered).
    #[error(
        "insufficient unreserved Core funds across the pooled funding sources \
         {sources:?}: available {available:?}, required {required:?}"
    )]
    CorePooledInsufficientFunds {
        sources: Vec<AccountTypePreference>,
        available: Option<u64>,
        required: Option<u64>,
    } => NotSent,

    /// Only coins that are not final yet would fund the Core build: `waiting`
    /// duffs of them are neither confirmed in a block nor InstantSend-locked.
    #[error(
        "Core funds awaiting finality: {waiting} duffs of coins are neither confirmed nor \
         InstantSend-locked yet"
    )]
    CoreFundsAwaitingFinality { waiting: u64 } => NotSent,

    #[error("no spendable inputs available on {account_type} account {account_index}: {context}")]
    NoSpendableInputs {
        account_type: StandardAccountType,
        account_index: u32,
        context: String,
    } => NotSent,

    #[error("Asset lock proof waiting failed: {0}")]
    AssetLockProofWait(String) => MaybeSent,

    /// The caller supplied an outpoint that this wallet does not own/track.
    /// Kept distinct from proof-wait failures so FFI hosts can classify a
    /// stale or foreign recovery request without parsing text.
    #[error("Asset lock {0} is not tracked by this wallet")]
    AssetLockNotTracked(dashcore::OutPoint) => NotSent [refuses_resume],

    /// A one-shot asset lock outpoint cannot be reused. This can come from a
    /// local `Consumed` tombstone or an unauthenticated Platform consumption
    /// report; callers must not infer completion of the requested operation
    /// from this signal alone.
    #[error("Asset lock {0} cannot be reused; Platform completion is unconfirmed")]
    AssetLockAlreadyConsumed(dashcore::OutPoint) => MaybeSent [refuses_resume],

    /// A tracked outpoint belongs to another funding family or identity
    /// index. Resuming it for the requested destination would spend the
    /// one-shot output on the wrong operation.
    #[error(
        "Asset lock {out_point} is ineligible for {expected_funding_type:?} index \
         {expected_identity_index}: tracked as {actual_funding_type:?} index \
         {actual_identity_index}"
    )]
    AssetLockFundingMismatch {
        out_point: dashcore::OutPoint,
        expected_funding_type: AssetLockFundingType,
        expected_identity_index: u32,
        actual_funding_type: AssetLockFundingType,
        actual_identity_index: u32,
    } => NotSent [refuses_resume],

    /// **RESERVED — the wallet never constructs this variant today.**
    #[error(
        "Asset lock {out_point} can never confirm: it spends {input}, which was \
         already spent by confirmed transaction {spent_by} (block height \
         {height:?}, chainlocked: true) — the lock is a double spend and no \
         peer will relay it"
    )]
    AssetLockInputConflict {
        out_point: dashcore::OutPoint,
        input: dashcore::OutPoint,
        spent_by: dashcore::Txid,
        height: Option<CoreBlockHeight>,
    } => NotSent [refuses_resume],

    /// The tracked asset-lock transaction spends an outpoint a
    /// **different, already-confirmed** transaction of this same wallet
    /// spent first. This is the verdict the double-spend screen always
    /// emits on a hit — [`Self::AssetLockInputConflict`] has no emitter.
    #[error(
        "Asset lock {out_point} cannot currently confirm: it spends {input}, \
         which confirmed transaction {spent_by} (block height {height:?}) has \
         taken — the verdict is provisional (the wallet cannot prove the \
         spender's finality); keep the lock and retry later"
    )]
    AssetLockInputContested {
        out_point: dashcore::OutPoint,
        input: dashcore::OutPoint,
        spent_by: dashcore::Txid,
        height: Option<CoreBlockHeight>,
    } => Custom { delivery: |s| match s { Self::AssetLockInputContested { out_point, .. } => LockHeld(*out_point), _ => unreachable!() }, retryable: |_| false },

    /// Asset-lock coin selection came up short, so a host (and ultimately the
    /// wallet UI) can render a precise shortfall instead of a stringly-typed
    /// "Insufficient funds" message.
    #[error(
        "asset lock coin selection is short: available {available} duffs, \
         required {required} duffs"
    )]
    AssetLockInsufficientFunds { available: u64, required: u64 } => NotSent,

    /// A fixed-amount asset lock built with a fee ceiling
    /// (`AssetLockBuildAmount::ExactWithFeeCeiling`) would pay `fee_duffs`,
    /// above the `max_fee_duffs` the caller allowed. Nothing was sent: the
    /// build is abandoned before it is tracked or broadcast and its inputs
    /// are released. A host shows `fee_duffs` to the user and builds again
    /// with it as the ceiling once they accept it.
    #[error("asset lock fee {fee_duffs} duffs is above the approved {max_fee_duffs} duffs")]
    AssetLockFeeAboveCeiling { fee_duffs: u64, max_fee_duffs: u64 } => NotSent,

    /// Only coins that are not final yet would fund the asset lock: `waiting`
    /// duffs of them are neither confirmed nor InstantSend-locked. Unlike
    /// [`Self::AssetLockInsufficientFunds`], the build can succeed once they
    /// become final. Nothing was built for the wire.
    #[error("asset lock funds awaiting finality: {waiting} duffs of coins not final yet")]
    AssetLockFundsAwaitingFinality { waiting: u64 } => NotSent,

    /// An asset lock, whole-balance or of a fixed amount, needs more inputs
    /// than an asset lock may carry (`max_asset_lock_transaction_inputs`, 100:
    #[error("Asset lock requires {count} inputs, exceeding the limit of {max}")]
    AssetLockTooManyInputs {
        count: usize,
        max: usize,
        resumed: bool,
    } => Custom { delivery: |s| match s { Self::AssetLockTooManyInputs { resumed: false, .. } => NotSent, _ => MaybeSent }, retryable: |_| false } [refuses_resume],

    /// A shielded funding is being resumed to a different Orchard recipient
    /// than the one its tracked asset lock recorded when it was built. The
    /// recorded recipient is the one the user confirmed; the resume pays
    /// nobody. Resume with the recorded recipient instead. Rows tracked
    /// before the recipient was recorded carry none and accept the caller's.
    #[error(
        "Asset lock {out_point} was built to pay shielded recipient {} and cannot be resumed to {}",
        hex::encode(recorded),
        hex::encode(requested)
    )]
    AssetLockRecipientMismatch {
        out_point: dashcore::OutPoint,
        recorded: crate::changeset::ShieldedRecipientRaw,
        requested: crate::changeset::ShieldedRecipientRaw,
    } => Custom { delivery: |s| match s { Self::AssetLockRecipientMismatch { out_point, .. } => LockHeld(*out_point), _ => unreachable!() }, retryable: |_| false },

    /// `source` ended a payment that had already dispatched funds: a Core
    /// asset lock it broadcast or resumed, a DPNS preorder, or seed batches
    /// it committed. The diagnostic stays `source`'s, and so does the FFI
    /// code on every path that reports it: the blanket conversion and the
    /// typed arms of the shielded funding mapper both read
    /// [`Self::dispatched_source`]. Only the payment class changes, so a
    /// refusal that followed the dispatch is never reported as `NotSent`.
    #[error("{source}")]
    PaymentAlreadyDispatched {
        held_lock: Option<dashcore::OutPoint>,
        source: Box<PlatformWalletError>,
    } => Custom { delivery: |s| match s { Self::PaymentAlreadyDispatched { held_lock: Some(op), .. } => LockHeld(*op), _ => MaybeSent }, retryable: |_| false },

    /// `source` refused this payment before its first dispatch: nothing was
    /// broadcast for it, so it is `NotSent`. For the variants that also end
    /// a payment after its dispatch (an SDK error, a marketplace or balance
    /// verdict, a request blocked while another payment for the same pair
    /// settles), where only the emitter knows nothing left. The diagnostic
    /// and the FFI code stay `source`'s. It is never retryable: `source` is a
    /// variant that also ends a dispatched payment, so running the call again
    /// is left to the user, not to an automatic retry. See
    /// [`Self::before_dispatch`].
    #[error("{source}")]
    RefusedBeforeDispatch { source: Box<PlatformWalletError> } => NotSent,

    #[error("SDK error: {0}")]
    Sdk(#[from] dash_sdk::Error) => Custom { delivery: |s| match s { Self::Sdk(src) => sdk_payment_delivery(src), _ => unreachable!() }, retryable: |_| false },

    /// Platform could not be asked for an identity an operation names, so
    /// nothing was signed, reserved or broadcast: the operation never
    /// started and may be retried as it is. Distinct from [`Self::Sdk`],
    /// which a host that treats an unknown error as "may have gone through"
    /// cannot tell from a failure after a dispatch, and from
    /// [`Self::IdentityNotFound`], which is Platform's answer that the
    /// identity does not exist. `source` is the SDK's error.
    #[error("could not look up identity {identity_id} on Platform; nothing was sent: {source}")]
    IdentityLookupFailed {
        identity_id: Identifier,
        #[source]
        source: dash_sdk::Error,
    } => Retryable,

    /// The contact requests with this identity came or went privately
    /// (protocol version 15): a `contactRequest` document to it, in reply or
    /// as a rotation, would publish the relationship, so it is sent privately.
    #[error(
        "the contact requests with {0} came or went privately; reply to or rotate with it privately"
    )]
    PrivateContactRequestNeedsPrivateReply(Identifier) => NotSent,

    /// A private contact request to this identity is being paid for, or was
    /// paid for and is not yet read back from DashPay's store, or a private
    /// payment the shielded store's journal keeps unresolved holds the pair:
    #[error(
        "a private contact request to {0} is in flight or not yet read back from the store; sync \
         private contact requests to settle it"
    )]
    PrivateContactRequestPending(Identifier) => NotSent,

    /// A public contact request to this identity was broadcast and may have
    /// been delivered, and no proof settled its outcome yet: the wallet keeps
    /// its signed transition and sends no other contact request to the
    /// identity, public or private, until a proved read shows the request on
    /// Platform (it is then recorded as sent) or shows the transition can no
    /// longer write it. A public contact request sync settles it, broadcasting
    /// the same transition again while it may still execute and a public
    /// request to the identity would still go out. Unconfirmed, not failed:
    #[error(
        "a public contact request to {0} is being sent or was broadcast, and its outcome is not \
         proved yet; sync contact requests to settle it"
    )]
    PublicContactRequestUnconfirmed(Identifier) => MaybeSent,

    /// DashPay's private contact request store was not read to its end for
    /// this identity with the keys Platform proves it holds, before a contact
    /// request from it, public or private, or an acceptance, was decided: a
    /// request in the store unread could hold the pair. Nothing was reserved,
    /// sealed, paid or broadcast. Calling again goes on with the read from
    /// where it stopped (a node behind the store already seen, or keys that
    /// kept changing, stop it).
    #[error(
        "DashPay's private contact request store was not read to its end for {0}; nothing was \
         sent, and trying again continues the read"
    )]
    PrivateContactStoreNotRead(Identifier) => Retryable,

    /// The wallet's private contact request payments from an earlier process
    /// or wallet generation may hold pairs no reservation shows yet, which
    /// only a restoration from the shielded store's journal shows: in a build
    /// with the `shielded` feature, the wallet was published with no shielded
    /// store configured while its persister keeps the private scan state, it
    /// bound a shielded account before this process started, or its last
    /// restoration failed or waits for a busy store; in every build, the
    /// identity was loaded with its private scan state marking a private
    /// payment that may be unresolved
    /// (`PrivateContactRequestsPosition::private_payments_unresolved`), or was
    /// added to a wallet whose persister kept such a record after an earlier
    /// wallet under the id was removed. No contact request, public or
    /// private, is sent or accepted, nothing signed or broadcast, until they
    /// are restored. Opening the shielded store
    /// (`PlatformWalletManager::configure_shielded`) restores them, with no
    /// keys; so does binding the wallet's shielded account, and a contact
    /// request retries a restoration once. A private sync does not, and a
    /// build without the `shielded` feature never does.
    #[error(
        "this wallet's unconfirmed private contact request payments from an earlier process are \
         not restored yet; configure the shielded store or bind the wallet's shielded account, \
         then try again"
    )]
    PrivateContactPaymentsNotRestored => NotSent,

    /// A private contact request is paid for only with a persister that keeps
    /// its recovery marker durably
    /// (`PrivateContactRequestsPosition::private_payments_unresolved`), which
    /// it declares with
    /// [`PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART`](crate::changeset::PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART),
    /// the scan state and atomic changesets:
    #[error(
        "private contact requests are paid for only with a persister that keeps the private \
         contact request scan state; declare PRIVATE_CONTACT_REQUEST_SCAN_STATE and \
         ATOMIC_CHANGESETS"
    )]
    PrivateContactRecoveryUnsupported => NotSent,

    /// No DPNS `domain` document exists for the requested name (exact
    /// normalized-label lookup came back empty). Distinct from
    /// [`Self::InvalidParameter`]: the input was well-formed, the name
    /// just isn't registered (or is hidden inside an unresolved contest —
    /// see [`Self::ContestedNameNotTradable`] for the pre-checked case).
    #[error("DPNS name not found: {name:?}")]
    DpnsNameNotFound { name: String } => NotSent,

    /// No decision proposal with this id exists on Platform, so there is
    /// nothing to edit. Distinct from [`Self::InvalidParameter`]: the id
    /// was well-formed, the read came back empty.
    #[error("decision proposal {proposal_id} not found")]
    DecisionProposalNotFound { proposal_id: Identifier } => NotSent,

    /// No data contract with this id exists on Platform. Distinct from
    /// [`Self::InvalidParameter`]: the id was well-formed, the read came
    /// back empty.
    #[error("data contract {contract_id} not found")]
    ContractNotFound { contract_id: Identifier } => NotSent,

    /// No document with this id exists on Platform under the named
    /// contract and document type, so there is nothing to act on.
    #[error("document {document_id} of {document_type_name} on contract {contract_id} not found")]
    DocumentNotFound {
        contract_id: Identifier,
        document_type_name: String,
        document_id: Identifier,
    } => NotSent,

    /// The DPNS domain document carries no `$price` — it is not listed
    /// for sale. Raised by the wallet's pre-flight check and by the
    /// consensus downcast of `DocumentNotForSaleError` (DPP code 40108).
    #[error("document {document_id} is not for sale")]
    DocumentNotForSale { document_id: Identifier } => MaybeSent,

    /// The listed price no longer equals the price the user confirmed.
    /// Raised pre-flight (fresh read ≠ confirmed price) and by the
    /// consensus downcast of `DocumentIncorrectPurchasePriceError` (DPP
    /// code 40109) when the listing changed between the pre-flight read
    /// and broadcast — the purchase did NOT execute in either case.
    #[error(
        "document {document_id} price changed: purchase was confirmed at \
         {expected} credits but the listing is now {actual} credits"
    )]
    DocumentPriceChanged {
        document_id: Identifier,
        expected: Credits,
        actual: Credits,
    } => MaybeSent,

    /// The identity's credit balance cannot cover the operation
    /// (principal + fee margin for pre-flight checks; Platform's own
    /// arithmetic for the consensus downcast of
    /// `IdentityInsufficientBalanceError`).
    #[error(
        "identity {identity_id} has insufficient credits: {required} required, \
         {available} available"
    )]
    InsufficientIdentityCredits {
        identity_id: Identifier,
        required: Credits,
        available: Credits,
    } => MaybeSent,

    /// The name is inside an active contested-name vote, so its domain
    /// document is not yet in the documents tree and cannot be listed,
    /// transferred, or purchased. Without this guard the network returns
    /// a bare `DocumentNotFoundError` (40101), which reads as "no such
    /// name" — this typed error says what is actually going on.
    #[error(
        "DPNS name {label:?} is in an active contested-name vote \
         (ends at {ends_at_ms} ms) and cannot be traded until the contest resolves"
    )]
    ContestedNameNotTradable { label: String, ends_at_ms: u64 } => NotSent,

    /// Platform rejected an address-funds transition because a spent address's
    /// provided nonce did not equal its expected next value (DPP consensus code
    /// 40603, `AddressInvalidNonceError`). An endpoint verdict may follow an
    /// earlier dispatch, so the wallet classifies this as
    /// [`PaymentDelivery::MaybeSent`]; reconcile the original operation before
    /// submitting another transition.
    #[error(
        "Address nonce mismatch for {address}: submitted nonce {provided_nonce}, \
         Platform expected {expected_nonce}; reconcile the original operation \
         before submitting another transition"
    )]
    AddressNonceMismatch {
        address: PlatformAddress,
        provided_nonce: AddressNonce,
        expected_nonce: AddressNonce,
    } => MaybeSent,

    #[error("Address sync failed: {0}")]
    AddressSync(String) => MaybeSent,

    #[error("Address operation failed: {0}")]
    AddressOperation(String) => MaybeSent,

    /// The balance history could not read a page of Platform's balance
    /// changes at a consistent height: within the per-page retry bound,
    /// every answer for one page was proved below a height the read had
    /// already used, so it could hide a block (or a compacted range) the
    /// earlier pages relied on. No partial history is returned; retry later.
    #[error(
        "Balance history: all {attempts} attempts to read a page of address balance changes \
         were below the required height {required_height} (last reply proved at height \
         {proved_height}); retry later"
    )]
    BalanceHistoryInconsistentHeights {
        attempts: usize,
        required_height: u64,
        proved_height: u64,
    } => Retryable,

    /// A caller passed an argument this API cannot act on — as opposed to a
    /// lookup that found nothing. Kept distinct from [`WalletNotFound`] so a
    /// host is told to fix its input rather than that the wallet is missing;
    /// FFI maps it to the existing invalid-parameter code, which is what the
    /// FFI boundary already returns for the same class of rejection.
    #[error("Invalid parameter: {0}")]
    InvalidParameter(String) => NotSent,

    /// The SPV masternode list has not been synced yet, so a
    /// masternode-list-dependent action (locating an entry, re-asserting its
    /// service values) cannot proceed. FFI maps it to the same
    /// masternode-list-unavailable code the locator already returns.
    #[error("the masternode list is not available yet")]
    MasternodeListUnavailable => NotSent,

    #[error(
        "no selectable inputs: only funded addresses appear as destinations \
         (funded_outputs={funded_outputs:?}, sub_min_count={sub_min_count}, \
         sub_min_aggregate={sub_min_aggregate}, min_input_amount={min_input_amount}); \
         rotate to a fresh receive address, consolidate funds, or use \
         InputSelection::Explicit"
    )]
    OnlyOutputAddressesFunded {
        funded_outputs: Vec<PlatformAddress>,
        sub_min_count: usize,
        sub_min_aggregate: Credits,
        min_input_amount: Credits,
    } => NotSent,

    #[error(
        "Every funded address holds less than the per-input minimum of \
         {min_input_amount} credits ({sub_min_count} addresses totaling \
         {sub_min_aggregate} credits), so none can fund this operation on \
         its own. Consolidate funds onto fewer addresses, then try again."
    )]
    OnlyDustInputs {
        sub_min_count: usize,
        sub_min_aggregate: Credits,
        min_input_amount: Credits,
    } => NotSent,

    #[error(
        "change output amount {change_amount} is below the protocol per-output \
         minimum {min_output_amount}; raise the input sum or drop the change \
         address so the residual would exceed the minimum"
    )]
    ChangeBelowMinimumOutput {
        change_amount: Credits,
        min_output_amount: Credits,
    } => NotSent,

    #[error("input sum overflow: caller-supplied input balances exceed u64::MAX")]
    InputSumOverflow => NotSent,

    #[error(
        "Cannot withdraw {requested} credits: the amount must be between {min} \
         and {max} credits for this account at the chosen Core fee rate."
    )]
    WithdrawalAmountOutOfRange {
        requested: Credits,
        min: Credits,
        max: Credits,
    } => NotSent,

    #[error("Platform address not found in wallet: {0}")]
    AddressNotFound(String) => NotSent,

    #[error("Key derivation failed: {0}")]
    KeyDerivation(String) => MaybeSent,

    #[error("Wallet is locked — unlock it before performing this operation")]
    WalletLocked => NotSent,

    /// The host signer derives a BIP44 account-0 extended public key that does
    /// not equal this wallet's persisted account xpub — the signer resolves a
    /// different seed than the one that owns the wallet (e.g. a mis-mapped
    /// Keychain slot). The operation is refused so a wrong seed can never sign
    /// for this wallet. Surfaced by [`crate::PlatformWallet::verify_seed_binds`].
    #[error(
        "Signer does not bind to wallet {wallet_id}: it derives a different \
         BIP44 account-0 xpub (refusing to sign with the wrong seed)"
    )]
    SeedMismatch {
        wallet_id: String,
    } => NotSent,

    /// The contact-crypto provider did not return the BIP44 account-0 xpub
    /// before the deadline the caller supplied — a stalled host Keychain /
    /// Keystore, or a budget already spent by the time the gated pass was
    /// reached. Distinct from [`Self::SeedMismatch`], which is a *proven*
    /// wrong seed: this one proves nothing either way, which is why it is
    /// refused just as firmly. The check derives nothing and commits nothing,
    /// so the queue survives for the next signer-present pass.
    #[error(
        "Seed-binding check for wallet {wallet_id} did not answer within the \
         caller's deadline (refusing to derive through a provider that was \
         never checked)"
    )]
    SeedBindingUnanswered {
        wallet_id: String,
    } => NotSent,

    /// A contact-request pass had identities to fetch for and could not read a
    /// single one of them. Distinct from an empty success, which means
    /// "Platform answered, and there is nothing new": this one means we do not
    /// know, so the caller must not record the pass as completed.
    #[error(
        "Contact-request sync reached none of the wallet's {identities} identities \
         (Platform unreachable) — the pass did not complete"
    )]
    ContactSyncUnreachable {
        identities: usize,
    } => NotSent,

    #[error("SPV is already running — stop it before starting again")]
    SpvAlreadyRunning => NotSent,

    #[error("No wallets configured — add a wallet before starting SPV")]
    NoWalletsConfigured => NotSent,

    #[error("SPV error: {0}")]
    SpvError(String) => MaybeSent,

    /// dash-spv holds the quorum but has not verified it (status `Unknown` or
    /// `Skipped`), so its key must not verify Platform proofs yet. Usually
    /// transient: the status settles once the lists the check needs arrive.
    #[error(
        "quorum {quorum_type}:{} is not verified by SPV yet ({status})",
        hex::encode(quorum_hash)
    )]
    QuorumNotVerified {
        quorum_type: u32,
        quorum_hash: [u8; 32],
        status: LLMQEntryVerificationStatus,
    } => MaybeSent,

    /// SPV startup or teardown panicked and may have left background work
    /// running. Not retryable: restart the process.
    #[error(
        "SPV startup or teardown panicked and may have left background work \
         running; restart the process before using SPV again: {0}"
    )]
    SpvProcessRestartRequired(String) => NotSent,

    #[error("Token operation failed: {0}")]
    TokenError(String) => MaybeSent,

    /// A token state transition failed inside the SDK. Unlike
    /// [`Self::TokenError`] it keeps the `dash_sdk::Error` instead of
    /// rendering it, so a consensus rejection stays reachable through
    /// [`Self::consensus_error`] and the FFI boundary can hand hosts its
    /// numeric code rather than leaving them to match the message. The
    /// `Display` text is what `TokenError` rendered for the same failure.
    #[error("Token operation failed: Token {operation} failed: {source}")]
    TokenOperationFailed {
        operation: &'static str,
        #[source]
        source: dash_sdk::Error,
    } => Custom { delivery: |s| match s { Self::TokenOperationFailed { source, .. } => sdk_payment_delivery(source), _ => unreachable!() }, retryable: |_| false },

    /// IS-lock did not propagate within `wait_for_proof`'s deadline.
    /// Carries the outpoint (not just the txid) so the caller can
    /// drive the IS→CL upgrade flow without re-walking the
    /// tracked-asset-lock map by `(funding_type, identity_index)` —
    /// which is BTreeMap-order, non-deterministic when multiple
    /// unproven locks share that key.
    #[error("Timed out waiting for finality proof for outpoint {0}")]
    FinalityTimeout(dashcore::OutPoint) => Custom { delivery: |s| match s { Self::FinalityTimeout(op) => LockHeld(*op), _ => unreachable!() }, retryable: |_| false },

    #[error("Asset lock proof expired (IS proof too old, CL not yet available): {0}")]
    AssetLockExpired(String) => MaybeSent,

    /// The asset lock cannot be used yet: its transaction has not reached the
    /// queried node, or it is not chain-locked and the operation needs a
    /// ChainLock proof. `after_broadcast` is `false` only where no node could
    /// have answered (retry once the lock is usable), `true` when the claim
    /// was submitted with its islock proof and refused (a stale islock, the
    /// input cap, or a size verdict that may be a node's): it may have been
    /// sent, so check the invitation's identity before claiming again.
    #[error("Asset lock transaction not chain-locked, cannot fall back to CL proof: {message}")]
    AssetLockNotChainLocked {
        message: String,
        after_broadcast: bool,
    } => Custom { delivery: |s| match s { Self::AssetLockNotChainLocked { after_broadcast: false, .. } => NotSent, _ => MaybeSent }, retryable: |s| matches!(s, Self::AssetLockNotChainLocked { after_broadcast: false, .. }) },

    #[error("No unspent shielded notes available")]
    ShieldedNoUnspentNotes => NotSent,

    #[error("Insufficient shielded balance: available {available}, required {required}")]
    ShieldedInsufficientBalance { available: u64, required: u64 } => NotSent,

    /// A spend run against a `ShieldedSpendPlan` selected different notes, or a
    /// different fee, than the plan: the wallet's notes changed since it was made (a sync
    /// added or spent one, or another spend reserved one), or the spend is priced at another
    /// protocol version than the plan. Nothing is built or broadcast and no note stays
    /// reserved; plan again and confirm the new fee. `fresh_selection` is the selection the
    /// notes make now, only when the spend actually ran one; `None` when it has none to quote:
    #[error("{}", describe_plan_change(.fresh_selection.as_ref()))]
    ShieldedPlanChanged {
        fresh_selection: Option<ShieldedFreshSelection>,
    } => NotSent,

    /// The notes cover the spend only with more notes than one shielded transition can spend
    /// (`max_shielded_actions_per_transition`). Refused before any note was reserved or anything
    /// built; a smaller amount, or merging notes first, fits.
    #[error("Shielded spend needs {needed} notes, more than the {max} one transition can spend")]
    ShieldedSpendTooManyNotes { needed: usize, max: usize } => NotSent,

    /// A shielded withdrawal's amount (the reserve for Core) is below the protocol minimum for
    /// its Core fee rate or above the maximum. Refused before any note was reserved or anything
    /// built; consensus would reject it after the proof.
    #[error("Shielded withdrawal amount {amount} is outside the allowed range {min} to {max}")]
    ShieldedWithdrawalAmountOutOfRange { amount: u64, min: u64, max: u64 } => NotSent,

    /// The network runs a protocol version this SDK has no tables for, so an operation priced
    /// or built at it (a shielded transfer, unshield, withdrawal or identity top-up from the
    /// pool, or its plan; not a private document create) cannot be. Nothing is built or
    /// broadcast and no note stays reserved: a version verified before the spend refuses it
    /// before any note is reserved or the network asked, and one the spend learns from its
    /// anchor fetch releases its notes. A retry does not lift it: only an SDK that knows the
    /// version does, so a host asks the user to update the app.
    #[error(
        "The network runs protocol version {network}, which this SDK does not support \
         (it supports up to {latest_supported}); update the app"
    )]
    NetworkProtocolVersionUnsupported { network: u32, latest_supported: u32 } => NotSent,

    /// The keys of an identity create, which the network admits at its protocol version, need
    /// a newer protocol version than the one this SDK builds the transition at
    /// (`sdk_version`): an SDK pinned below the version that brought one of their key types.
    #[error(
        "The network runs protocol version {network_version} and admits these identity keys, \
         but they need protocol version {active_from} and this SDK builds at protocol version \
         {sdk_version}; nothing was sent: raise or remove the SDK's version pin"
    )]
    IdentityKeysNeedNewerSdkVersion {
        sdk_version: u32,
        network_version: u32,
        active_from: u32,
    } => NotSent,

    /// An asset-lock-funded identity registration would lock less than its keys need: the
    /// wallet's estimate of the credits the identity create, submitted with its user fee
    /// increase, takes from the lock (`IdentityCreateTransition::estimated_funding_for_keys` at
    /// the network's protocol version), in duffs, rounded up.
    #[error(
        "An identity registering these keys needs a lock of at least {minimum_duffs} duffs; a \
         lock of {funding_duffs} duffs was refused, and nothing was sent"
    )]
    IdentityFundingBelowMinimum {
        funding_duffs: u64,
        minimum_duffs: u64,
    } => NotSent,

    /// The keys of a new identity were being stored by the host when their wallet was removed,
    /// or re-created under its id, after the handle they came through was taken. No key was
    /// handed to the host after that; one handed to it before stays where the host put it.
    #[error(
        "wallet {0} was removed or re-created while the new identity's keys were being stored; \
         no further key was stored"
    )]
    WalletRemovedBeforeKeysStored(String) => NotSent,

    /// A Platform Payment-account shield cannot be represented from the
    /// wallet's deterministic address-input set at the requested amount.
    #[error("Platform shield capacity exceeded: available {available}, required {required}")]
    PlatformShieldCapacityExceeded { available: u64, required: u64 } => NotSent,

    #[error("Shielded build error: {0}")]
    ShieldedBuildError(String) => MaybeSent,

    /// A shielded transition (a shield from Platform addresses, or a spend
    /// that consumes notes) never left the wallet: its broadcast was refused
    /// before anything was sent. It can never execute, so a spend's notes are
    /// released, its saved record retired, and the caller may retry. Once a
    /// dispatch may have reached a node the outcome is
    /// [`Self::ShieldedSpendUnconfirmed`] (or
    /// [`Self::ShieldedBroadcastUnconfirmed`]) instead.
    #[error("Shielded broadcast failed: {0}")]
    ShieldedBroadcastFailed(String) => Retryable,

    /// A shielded spend's broadcast failed in a way that does not prove the
    /// transition was never delivered, so it may still execute. None of this
    /// crate's spends returns it: a note spend that may have been delivered
    /// reports [`Self::ShieldedSpendUnconfirmed`], its notes and redrive record
    /// kept. A payment a caller makes for a private contact request (the `pay`
    /// a private send or accept takes) may return it, and is then handled as
    /// unconfirmed, never as failed: the request stays pending and its pair
    /// held, as for one paid for and not read back, and the FFI reports it as
    /// `ErrorShieldedSpendUnconfirmed` (18), so a host does not pay again.
    #[error("Shielded broadcast failed, but may have been delivered: {0}")]
    ShieldedBroadcastMaybeDelivered(String) => MaybeSent,

    /// The shielded identity-create transition was broadcast and accepted by the relay, or may
    /// have been delivered, but the SDK could not confirm its execution result (a broadcast
    /// attempt that failed in transport, an endpoint's refusal or verdict, a result-proof
    /// fetch/verify failure). The identity with `identity_id` may
    /// already exist on chain, so the caller must NOT treat it as unregistered: the slot stays held
    /// against re-submission and the spent notes' reservations are left in place, with the
    /// recovery record saved before the broadcast (kept until a scan sees them spent or
    /// the spend is proved never to execute). `reason` carries the underlying SDK error for diagnostics.
    #[error(
        "Shielded broadcast succeeded but its execution result could not be confirmed; \
         identity {identity_id} may already exist on chain — do not re-submit \
         (a later sync shows it if it was created): {reason}"
    )]
    ShieldedBroadcastUnconfirmed {
        identity_id: Identifier,
        reason: String,
    } => MaybeSent,

    /// The shielded identity create (Type 20) did not create its identity and can never execute,
    /// as proven reads show: every nullifier it spends is spent at or before
    /// `consumed_by_height`, and the identity `identity_id` is absent at a height at or above it.
    #[error(
        "Shielded identity create {identity_id} did not create its identity and can no longer \
         execute: every nullifier it carries is spent (by height {consumed_by_height}) and the identity does not \
         exist: {reason}"
    )]
    ShieldedIdentityCreateInputsConsumed {
        identity_id: Identifier,
        consumed_by_height: u64,
        reason: String,
    } => MaybeSent,

    /// A previous identity-funded shield is unresolved. This new call did not
    /// build or broadcast a transaction; wait for the original payment's sync.
    #[error("Identity {} has an unresolved shielded debit; this request was not started. Wait for shielded sync", hex::encode(identity_id))]
    ShieldedIdentityDebitPending { identity_id: [u8; 32] } => NotSent,

    /// A shielded tip was refused before anything was built or sent: another
    /// tip from this wallet is being sent, or an earlier shielded payment to
    /// the same recipient may still execute. This call sent nothing.
    #[error(
        "Another shielded tip is being sent, or an earlier shielded payment to this recipient \
         is unresolved; this tip was not sent. Wait for shielded sync, then check whether the \
         earlier payment was made before sending again"
    )]
    ShieldedTipPending => NotSent,

    /// A shielded balance could not be read now. Either a bounded read did
    /// not finish within its wait (the wallet's state or its shielded store
    /// was held, by a scan for instance), or a shielded Clear was admitted
    /// and had not finished, so the ledger read may be the one it wipes.
    #[error(
        "The shielded balance could not be read now: the wallet was busy; nothing was read. \
         Read it again later"
    )]
    ShieldedBalanceBusy => Retryable,

    /// A stored state could not be loaded into the running wallet now: its
    /// platform address state was in use, by a balance sync pass for
    /// instance, which holds it for as long as it talks to the network.
    #[error(
        "The stored platform address state could not be loaded now: the wallet's platform \
         address state was in use, by a balance sync for instance; nothing was loaded. Load \
         it again later"
    )]
    PlatformAddressStateBusy => Retryable,

    /// A shielded tip was reviewed or sent for a username the caller expects
    /// to belong to `expected` (a saved contact's identity), and the name
    /// resolves to `resolved` instead: the name moved to another identity.
    #[error(
        "This username now belongs to identity {resolved}, not to the expected identity \
         {expected}; this tip was not sent"
    )]
    ShieldedTipRecipientMismatch {
        expected: Identifier,
        resolved: Identifier,
    } => NotSent,

    /// Durable recovery data cannot safely identify or reconstruct a payment.
    #[error("shielded recovery record is damaged (account {account_index:?}): {reason}; restore a known-good backup or inspect recovery records before explicitly accepting an unknown payment outcome")]
    ShieldedRecoveryCorrupted {
        account_index: Option<u32>,
        reason: String,
    } => NotSent,

    /// An unresolved payment still needs compatible account viewing keys.
    #[error("shielded account {account_index} is required for payment recovery: {reason}; restore its original viewing keys or inspect the unresolved payment before choosing recovery")]
    ShieldedRecoveryKeysRequired { account_index: u32, reason: String } => NotSent,

    /// A shielded transition (`operation` names it: `"shield"`, `"unshield"`, `"transfer"`,
    /// `"withdraw"`, an identity top-up, a private document create) was broadcast and accepted
    /// by the relay, or may have been delivered, but the SDK could not confirm its execution
    /// result (a broadcast attempt that failed in transport, an endpoint's refusal or consensus
    /// verdict, which no proof backs, a result-proof fetch/verify failure or a timeout). The
    /// operation may already be executed on chain, or may still execute, so re-submitting risks
    /// a double-execution. For the spend-based operations the spent
    /// notes' reservations are intentionally left in place rather than released — releasing them
    /// would invite re-selecting notes whose nullifiers may already be consumed. Their recovery
    /// record is saved before the broadcast, so a restart restores the reservations from it, and
    /// both are kept until a scan sees the notes spent or the spend is proved never to execute. A
    /// shield from an identity keeps its record until its output is seen. A shield from Platform addresses spends no notes and
    /// keeps no record: its activity row stays pending until the scan sees its note. `reason`
    /// carries the underlying SDK error for diagnostics.
    #[error(
        "Shielded {operation} was submitted but its execution result could not be \
         confirmed; it may already be executed on chain — do not re-submit \
         (a sync can confirm it, but not seeing it yet does not prove it failed): {reason}"
    )]
    ShieldedSpendUnconfirmed {
        operation: &'static str,
        reason: String,
    } => MaybeSent,

    /// A shielded spend (`operation` names it: an identity top-up, a private document create)
    /// did not execute and never can, on proof the wallet already held when the spend's result
    /// arrived: the note scan read another transition's action spending one of its notes (a
    /// second device restored from the same seed), or its anchor was proven pruned. These spends
    /// get their result as a snapshot of the state they affect, which shows their nullifiers
    /// spent and not which transition spent them, so such a result does not say the spend
    /// executed. Nothing was paid and the spend's activity row reads failed. The notes it
    /// selected are marked spent, as the snapshot proves each of them spent on chain.
    #[error(
        "Shielded {operation} did not execute: another transaction spent one of its notes \
         first, or it expired before it was included. Nothing was paid"
    )]
    ShieldedSpendNotExecuted { operation: &'static str } => Retryable,

    /// A masternode (evonode) identity credit withdrawal was broadcast and
    /// accepted, or may have been delivered, but its execution result could
    /// not be confirmed (a broadcast attempt that failed in transport, an
    /// endpoint's refusal or consensus verdict, which no proof backs, a
    /// result-proof fetch/verify failure or a timeout). The claim may already
    /// have executed, or may still execute, and the SDK's identity-nonce
    /// cache was bumped for it, so
    /// re-submitting could execute a SECOND withdrawal with the next nonce.
    #[error(
        "Masternode withdrawal of {amount_credits} credits from identity {identity_id} was \
         broadcast but its result could not be confirmed; it may already have executed — do \
         not re-submit until the claimable balance has been re-read: {reason}"
    )]
    MasternodeWithdrawalUnconfirmed {
        identity_id: Identifier,
        amount_credits: u64,
        reason: String,
    } => MaybeSent,

    #[error("Shielded sync failed: {0}")]
    ShieldedSyncFailed(String) => NotSent,

    /// A background sync pass did not drain within its quiesce budget, so
    /// the operation that required a "no more persister stores" barrier
    /// (manager shutdown, `clear_shielded`, a sync-state reset) aborted
    /// fail-closed. The wedged pass may still fire persistence / event
    /// callbacks; the host must keep its callback context alive and must
    /// not commit any wipe it was about to pair with this call.
    #[error("Background sync did not quiesce: {0}")]
    ShutdownIncomplete(String) => Retryable,

    #[error("Shielded commitment tree update failed: {0}")]
    ShieldedTreeUpdateFailed(String) => NotSent,

    #[error("Shielded store error: {0}")]
    ShieldedStoreError(String) => MaybeSent,

    /// No checkpoint of the local commitment tree covers a note selected for a
    /// shielded spend yet: the note's position was appended after the latest
    /// checkpoint (a sync pass that appended and stopped before checkpointing).
    #[error("Shielded Merkle witness unavailable: {0}")]
    ShieldedMerkleWitnessUnavailable(String) => Retryable,

    /// No Platform-recorded anchor covers the notes selected for a shielded
    /// spend, so the wallet cannot build a proof Platform will accept.
    #[error("Shielded spend cannot use a Platform-recorded anchor: {0}")]
    ShieldedNoRecordedAnchor(String) => Retryable,

    #[error("Shielded key derivation failed: {0}")]
    ShieldedKeyDerivation(String) => NotSent,

    #[error("Shielded sub-wallet not bound: call bind_shielded first")]
    ShieldedNotBound => NotSent,

    /// A shielded spend would need more notes than one transition can spend
    /// while it still fits the protocol's size and action limits. Refused
    /// before anything was reserved or proved. Covering the amount takes
    /// fewer, larger notes: a shielded transfer to the wallet itself merges
    /// them.
    #[error(
        "Shielded spend needs {required_notes} notes but one transition spends at most \
         {max_notes}: merge notes with a shielded transfer to this wallet first"
    )]
    ShieldedTooManyNotes {
        required_notes: usize,
        max_notes: usize,
    } => NotSent,

    /// This SDK builds and signs at protocol version `sdk_version`, but a
    /// verified answer shows the network runs `network_version`. A
    /// transition whose signature binds what a protocol version binds (a
    /// token pool transition paying from the credit pool) is refused by the
    /// other, so it was refused before anything was reserved or proved.
    #[error(
        "This SDK builds at protocol version {sdk_version} but the network runs \
         {network_version}; the transition would be refused"
    )]
    ShieldedProtocolVersionMismatch {
        sdk_version: u32,
        network_version: u32,
    } => NotSent,

    /// The token has no shielded pool (`hasShieldedPool` is off in its
    /// configuration, which is fixed at creation), so nothing can be bought
    /// into or moved through one. Refused before anything was reserved.
    #[error("Token {token_id} has no shielded pool")]
    TokenShieldedPoolDisabled { token_id: Identifier } => NotSent,

    /// The token's configuration could not be read: its contract did not
    /// fetch or verify, is not on Platform, or has no token at the position.
    #[error("Configuration of token {token_id} could not be read: {reason}")]
    TokenConfigurationUnavailable {
        token_id: Identifier,
        reason: String,
    } => Retryable,

    /// The token's configuration does not let the identity mint into the
    /// token's shielded pool by itself: its manual minting rule names someone
    /// else or a group, or the token mints to a fixed destination only. Both
    /// are read from the token's verified configuration with the protocol's
    /// own rule, so the identity is not charged for a mint Platform would
    /// refuse. Refused before anything was reserved or proved.
    #[error(
        "Identity {identity_id} cannot mint token {token_id} into its shielded pool: {reason}"
    )]
    TokenMintToPoolNotPermitted {
        token_id: Identifier,
        identity_id: Identifier,
        reason: &'static str,
    } => NotSent,

    /// The account's spendable notes in the token's shielded pool do not
    /// cover the amount, both in the token's smallest unit. Notes a spend in
    /// flight holds are not counted. Refused before anything was reserved.
    #[error(
        "Insufficient shielded balance of token {token_id}: available {available}, required \
         {required}"
    )]
    TokenShieldedInsufficientBalance {
        token_id: Identifier,
        available: u64,
        required: u64,
    } => NotSent,

    /// A token shielded pool cannot be unwatched while a spend that has not
    /// settled holds some of the wallet's notes there: forgetting them would
    /// offer them to another spend once the pool is watched again.
    #[error(
        "Token {token_id}'s shielded pool holds notes of a spend that has not settled; unwatch \
         it once the spend settles"
    )]
    TokenShieldedPoolSpendPending { token_id: Identifier } => NotSent,

    /// A shielded Clear was refused because a shielded operation is admitted
    /// on the coordinator: a bind, an account being added, a payment from a
    /// shielded pool (a credit pool spend, a token pool transfer, unshield or
    /// purchase, the payment for a private contact request or a private
    /// document), a DashPay profile write or a tip address preparation, from
    /// its first step to its result, or another Clear.
    #[error("A shielded operation is in progress; clear the shielded state once it has finished")]
    ShieldedOperationInProgress => Retryable,

    /// A masternode vote was refused because none of this wallet's
    /// `ProviderVotingKeys` has the hash the masternode registered as its
    /// voting key. Raised before anything is signed or sent, so nothing left
    /// the wallet. Not retryable with this wallet: the vote needs the wallet
    /// (or the key) the masternode's voting address belongs to.
    #[error(
        "This wallet does not hold the masternode's voting key (hash160 {}); nothing was signed \
         or sent",
        hex::encode(voting_key_hash)
    )]
    MasternodeVotingKeyNotInWallet { voting_key_hash: [u8; 20] } => NotSent,
}

impl From<InvitationError> for PlatformWalletError {
    fn from(error: InvitationError) -> Self {
        match error {
            InvitationError::Invalid(message) => Self::InvalidIdentityData(message),
            InvitationError::NetworkMismatch { invitation, wallet } => {
                Self::InvitationNetworkMismatch { invitation, wallet }
            }
            InvitationError::NotChainLocked {
                message,
                after_broadcast,
            } => Self::AssetLockNotChainLocked {
                message,
                after_broadcast,
            },
            InvitationError::AlreadyClaimed {
                identity_id,
                after_broadcast,
            } => {
                let refusal = Self::InvitationAlreadyClaimed { identity_id };
                if after_broadcast {
                    refusal
                } else {
                    refusal.before_dispatch()
                }
            }
            InvitationError::KeysAlreadyRegistered {
                identity_id,
                rejection,
            } => Self::InvitationKeysAlreadyRegistered {
                identity_id,
                rejection,
            },
            InvitationError::NotReady(error) => Self::InvitationNotReady(error),
            InvitationError::Sdk(error) => Self::Sdk(error),
        }
    }
}

impl From<PrivateDocumentSealError> for PlatformWalletError {
    fn from(error: PrivateDocumentSealError) -> Self {
        if error.is_refused_request() {
            Self::InvalidParameter(error.to_string())
        } else {
            Self::InvalidIdentityData(error.to_string())
        }
    }
}

impl PlatformWalletError {
    /// A persister `load` failed.
    pub fn from_load_failure(source: PersistenceError) -> Self {
        Self::PersisterLoad(source)
    }

    /// A persister `store` failed. Narrows `Transient` to `Fatal` unless
    /// `persister.store_transient_is_reissuable()`.
    pub fn from_store_failure<P>(persister: &P, source: PersistenceError) -> Self
    where
        P: PlatformWalletPersistence + ?Sized,
    {
        let source = match source.kind() {
            Some(PersistenceErrorKind::Transient) if !persister.store_transient_is_reissuable() => {
                source.with_kind(PersistenceErrorKind::Fatal)
            }
            _ => source,
        };
        Self::PersisterStore(source)
    }

    /// A persister `store_and_commit` refused a changeset before staging.
    pub fn from_unstaged_store_failure(source: PersistenceError) -> Self {
        Self::PersisterStore(source)
    }

    /// A persister `flush` failed (keeps the backend classification as reported).
    pub fn from_flush_failure(source: PersistenceError) -> Self {
        Self::PersisterFlush(source)
    }

    /// Restoring persisted platform-address state failed.
    pub fn from_restore_failure(source: PlatformWalletError) -> Self {
        Self::PersisterRestore(Box::new(source))
    }

    /// A token state transition failed in the SDK, preserving structured
    /// key-unavailable and unconfirmed failures under `Self::Sdk`.
    pub fn token_operation_failed(operation: &'static str, source: dash_sdk::Error) -> Self {
        preserve_signer_key_unavailable_or(source, |source| Self::TokenOperationFailed {
            operation,
            source,
        })
    }

    /// The typed consensus error carried by this error or its delivery wrapper.
    pub fn consensus_error(&self) -> Option<&ConsensusError> {
        match self {
            Self::Sdk(source) | Self::TokenOperationFailed { source, .. } => {
                source.consensus_error()
            }
            Self::PaymentAlreadyDispatched { source, .. }
            | Self::RefusedBeforeDispatch { source } => source.consensus_error(),
            Self::InvitationKeysAlreadyRegistered {
                rejection: Some(source),
                ..
            } => source.consensus_error(),
            _ => None,
        }
    }

    /// Map a quorum lookup failure to `ContextProviderError`.
    pub fn quorum_lookup_context_error(&self) -> ContextProviderError {
        match self {
            Self::QuorumNotVerified { .. } => {
                ContextProviderError::QuorumSourceUnavailable(self.to_string())
            }
            _ => ContextProviderError::Generic(self.to_string()),
        }
    }

    /// Mark an error as proven before the payment's first dispatch (`NotSent`).
    pub(crate) fn before_dispatch(self) -> Self {
        match (&self, self.payment_delivery()) {
            (Self::PaymentAlreadyDispatched { .. }, _)
            | (_, PaymentDelivery::NotSent | PaymentDelivery::LockHeld(_)) => self,
            (_, PaymentDelivery::MaybeSent) => Self::RefusedBeforeDispatch {
                source: Box::new(self),
            },
        }
    }

    /// Mark an error as following a dispatch (never `NotSent`).
    pub(crate) fn after_dispatch(self) -> Self {
        match self.payment_delivery() {
            PaymentDelivery::NotSent => Self::PaymentAlreadyDispatched {
                held_lock: None,
                source: Box::new(self),
            },
            PaymentDelivery::MaybeSent | PaymentDelivery::LockHeld(_) => self,
        }
    }

    /// Downgrade any `LockHeld` classification to `MaybeSent` without a held lock.
    pub(crate) fn without_held_lock(self) -> Self {
        match self {
            Self::PaymentAlreadyDispatched { source, .. } => Self::PaymentAlreadyDispatched {
                held_lock: None,
                source,
            },
            error if matches!(error.payment_delivery(), PaymentDelivery::LockHeld(_)) => {
                Self::PaymentAlreadyDispatched {
                    held_lock: None,
                    source: Box::new(error),
                }
            }
            error => error,
        }
    }

    /// Unwrap `PaymentAlreadyDispatched` / `RefusedBeforeDispatch` to the diagnostic source.
    pub fn dispatched_source(&self) -> &Self {
        match self {
            Self::PaymentAlreadyDispatched { source, .. }
            | Self::RefusedBeforeDispatch { source } => source.dispatched_source(),
            other => other,
        }
    }

    /// The outpoint whose InstantSend-lock wait timed out, reading through wrappers.
    pub fn instant_lock_timeout(&self) -> Option<dashcore::OutPoint> {
        match self.dispatched_source() {
            Self::FinalityTimeout(out_point) => Some(*out_point),
            _ => None,
        }
    }

    /// The tracked asset lock this error leaves held, read from `payment_delivery()`.
    pub fn held_asset_lock(&self) -> Option<dashcore::OutPoint> {
        match self.payment_delivery() {
            PaymentDelivery::LockHeld(out_point) => Some(out_point),
            PaymentDelivery::NotSent | PaymentDelivery::MaybeSent => None,
        }
    }
}

/// Whether a failed payment may have left the wallet; see [`PlatformWalletError::payment_delivery`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaymentDelivery {
    /// Nothing was dispatched, or the payment was proved never to execute and paid nothing.
    NotSent,
    /// The payment may have left the wallet; reconcile it and do not offer a second payment.
    MaybeSent,
    /// The payment holds the tracked asset lock at this outpoint; resume it rather than funding another.
    LockHeld(dashcore::OutPoint),
}

/// Payment class for a payment call that panicked instead of returning.
pub const fn panicked_payment_class() -> (PaymentDelivery, bool) {
    (PaymentDelivery::MaybeSent, false)
}

/// Payment class when the boundary fails to hand back a payment outcome.
pub const fn handback_failure_payment_class() -> (PaymentDelivery, bool) {
    (PaymentDelivery::MaybeSent, false)
}

/// Delivery class of a raw SDK error (exhaustive so new SDK variants must be classified).
pub(crate) fn sdk_payment_delivery(error: &dash_sdk::Error) -> PaymentDelivery {
    match error {
        dash_sdk::Error::ProtocolVersionNotActive { .. } => PaymentDelivery::NotSent,
        dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(s))
            if s.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX) =>
        {
            PaymentDelivery::NotSent
        }
        dash_sdk::Error::Config(_)
        | dash_sdk::Error::InvalidRequest(_)
        | dash_sdk::Error::Drive(_)
        | dash_sdk::Error::DriveProofError(..)
        | dash_sdk::Error::Protocol(_)
        | dash_sdk::Error::Proof(_)
        | dash_sdk::Error::InvalidProvedResponse(_)
        | dash_sdk::Error::ExecutionNotProved(_)
        | dash_sdk::Error::StateTransitionResultUnconfirmed(_)
        | dash_sdk::Error::DapiClientError(_)
        | dash_sdk::Error::DapiMocksError(_)
        | dash_sdk::Error::CoreError(_)
        | dash_sdk::Error::MerkleBlockError(_)
        | dash_sdk::Error::CoreClientError(_)
        | dash_sdk::Error::MissingDependency(..)
        | dash_sdk::Error::TotalCreditsNotFound
        | dash_sdk::Error::EpochNotFound
        | dash_sdk::Error::TimeoutReached(..)
        | dash_sdk::Error::AlreadyExists(_)
        | dash_sdk::Error::InvalidCreditTransfer(_)
        | dash_sdk::Error::NonceOverflow(_)
        | dash_sdk::Error::IdentityNonceNotFound(_)
        | dash_sdk::Error::DriveInternalError(_)
        | dash_sdk::Error::Generic(_)
        | dash_sdk::Error::ContextProviderError(_)
        | dash_sdk::Error::Cancelled(_)
        | dash_sdk::Error::StaleNode(_)
        | dash_sdk::Error::StateTransitionBroadcastError(_)
        | dash_sdk::Error::NoAvailableAddressesToRetry(_)
        | dash_sdk::Error::EncryptedFor(_) => PaymentDelivery::MaybeSent,
    }
}

/// Fresh selection computed when a planned shielded spend no longer matches the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShieldedFreshSelection {
    pub fee: u64,
    pub note_count: usize,
}

fn describe_plan_change(fresh_selection: Option<&ShieldedFreshSelection>) -> String {
    match fresh_selection {
        Some(ShieldedFreshSelection { fee, note_count }) => format!(
            "Shielded spend plan changed: the notes now select {note_count} notes for a fee of              {fee}; plan the spend again"
        ),
        None => "Shielded spend plan changed: the notes, the protocol version or the fee no                  longer match the plan; plan the spend again"
            .to_string(),
    }
}

/// Check whether an SDK error is `InvalidAssetLockProofTransactionHeightError`.
pub fn is_asset_lock_proof_transaction_height_invalid(error: &dash_sdk::Error) -> bool {
    use dpp::consensus::basic::BasicError;
    matches!(
        error.consensus_error(),
        Some(ConsensusError::BasicError(
            BasicError::InvalidAssetLockProofTransactionHeightError(_),
        ))
    )
}

/// Check whether an error represents a Core-side InstantSend lock timeout.
pub fn is_instant_lock_timeout(error: &PlatformWalletError) -> bool {
    error.instant_lock_timeout().is_some()
}

/// Extract `AddressInvalidNonceError` (code 40603) from an SDK error.
pub fn as_address_invalid_nonce(error: &dash_sdk::Error) -> Option<&AddressInvalidNonceError> {
    use dpp::consensus::state::state_error::StateError;
    match error.consensus_error() {
        Some(ConsensusError::StateError(StateError::AddressInvalidNonceError(e))) => Some(e),
        _ => None,
    }
}

/// Extract `InvalidIdentityRevisionError` (code 40203) from an SDK error.
pub fn as_identity_revision_invalid(
    error: &dash_sdk::Error,
) -> Option<&InvalidIdentityRevisionError> {
    use dpp::consensus::state::state_error::StateError;
    match error.consensus_error() {
        Some(ConsensusError::StateError(StateError::InvalidIdentityRevisionError(e))) => Some(e),
        _ => None,
    }
}

/// Promote a nonce-rejection SDK error to `PlatformWalletError::AddressNonceMismatch`.
pub fn promote_address_nonce_error(error: &dash_sdk::Error) -> Option<PlatformWalletError> {
    as_address_invalid_nonce(error).map(|e| PlatformWalletError::AddressNonceMismatch {
        address: *e.address(),
        provided_nonce: e.provided_nonce(),
        expected_nonce: e.expected_nonce(),
    })
}

/// Promote a nonce-rejection SDK error or wrap as `PlatformWalletError::Sdk`.
pub fn promote_address_nonce_error_or_sdk(error: dash_sdk::Error) -> PlatformWalletError {
    promote_address_nonce_error(&error).unwrap_or(PlatformWalletError::Sdk(error))
}

/// Promote a document-trade consensus rejection to its typed `PlatformWalletError`.
pub fn promote_document_trade_error(error: &dash_sdk::Error) -> Option<PlatformWalletError> {
    use dpp::consensus::state::state_error::StateError;
    match error.consensus_error()? {
        ConsensusError::StateError(StateError::DocumentNotForSaleError(e)) => {
            Some(PlatformWalletError::DocumentNotForSale {
                document_id: *e.document_id(),
            })
        }
        ConsensusError::StateError(StateError::DocumentIncorrectPurchasePriceError(e)) => {
            Some(PlatformWalletError::DocumentPriceChanged {
                document_id: *e.document_id(),
                expected: e.trying_to_purchase_at_price(),
                actual: e.actual_price(),
            })
        }
        ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(_)) => {
            promote_identity_insufficient_balance(error)
        }
        _ => None,
    }
}

/// Promote `IdentityInsufficientBalanceError` to `PlatformWalletError::InsufficientIdentityCredits`.
pub fn promote_identity_insufficient_balance(
    error: &dash_sdk::Error,
) -> Option<PlatformWalletError> {
    use dpp::consensus::state::state_error::StateError;
    match error.consensus_error()? {
        ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(e)) => {
            Some(PlatformWalletError::InsufficientIdentityCredits {
                identity_id: *e.identity_id(),
                required: e.required_balance(),
                available: e.balance(),
            })
        }
        _ => None,
    }
}

fn promote_or(
    error: dash_sdk::Error,
    promote: fn(&dash_sdk::Error) -> Option<PlatformWalletError>,
    wrap: impl FnOnce(dash_sdk::Error) -> PlatformWalletError,
) -> PlatformWalletError {
    if let Some(promoted) = promote(&error) {
        return promoted;
    }
    preserve_signer_key_unavailable_or(error, wrap)
}

/// Promote `IdentityInsufficientBalanceError`, else preserve key-unavailable/unconfirmed, else `wrap`.
pub fn promote_identity_insufficient_balance_or(
    error: dash_sdk::Error,
    wrap: impl FnOnce(dash_sdk::Error) -> PlatformWalletError,
) -> PlatformWalletError {
    promote_or(error, promote_identity_insufficient_balance, wrap)
}

/// Promote a document-trade error, else preserve key-unavailable/unconfirmed, else `wrap`.
pub fn promote_document_trade_error_or(
    error: dash_sdk::Error,
    wrap: impl FnOnce(dash_sdk::Error) -> PlatformWalletError,
) -> PlatformWalletError {
    promote_or(error, promote_document_trade_error, wrap)
}

/// Reserved prefix stamped at position 0 of `ProtocolError::Generic` for typed
/// `SigningKeyUnavailable` signer completions. Pinned byte-identical by
/// `platform-wallet-ffi`.
pub const SIGNER_KEY_UNAVAILABLE_PREFIX: &str = "signer_error:key_unavailable: ";

/// Keep structured key-unavailable and unconfirmed SDK failures under
/// `PlatformWalletError::Sdk`; wrap all other failures with `wrap`.
pub fn preserve_signer_key_unavailable_or(
    error: dash_sdk::Error,
    wrap: impl FnOnce(dash_sdk::Error) -> PlatformWalletError,
) -> PlatformWalletError {
    if error.is_state_transition_result_unconfirmed()
        || matches!(
            &error,
            dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(s))
                if s.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)
        )
    {
        PlatformWalletError::Sdk(error)
    } else {
        wrap(error)
    }
}

#[cfg(test)]
mod token_operation_failed_tests {
    use super::*;
    use dash_sdk::error::StateTransitionBroadcastError;
    use dpp::consensus::codes::ErrorWithCode;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::state::token::TokenOncePerIdentityDistributionAlreadyClaimedError;

    fn already_claimed() -> ConsensusError {
        ConsensusError::from(TokenOncePerIdentityDistributionAlreadyClaimedError::new(
            Identifier::from([1u8; 32]),
            Identifier::from([2u8; 32]),
            1_758_140_722_000,
        ))
    }

    /// The wait-stream shape a state rejection arrives in: the claim was
    /// accepted by CheckTx and rejected at block execution.
    fn broadcast_rejection(cause: ConsensusError) -> dash_sdk::Error {
        dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
            code: cause.code(),
            message: cause.to_string(),
            cause: Some(cause),
        })
    }

    #[test]
    fn should_keep_the_consensus_error_of_a_rejected_token_operation() {
        let error = PlatformWalletError::token_operation_failed(
            "claim",
            broadcast_rejection(already_claimed()),
        );

        let consensus_error = error.consensus_error().expect("consensus error kept");
        assert_eq!(consensus_error.code(), 40722);
        assert!(matches!(
            consensus_error,
            ConsensusError::StateError(
                StateError::TokenOncePerIdentityDistributionAlreadyClaimedError(_)
            )
        ));
    }

    #[test]
    fn should_keep_the_consensus_error_through_a_delivery_wrapper() {
        let rejected = || {
            PlatformWalletError::token_operation_failed(
                "claim",
                broadcast_rejection(already_claimed()),
            )
        };
        let after = PlatformWalletError::PaymentAlreadyDispatched {
            held_lock: None,
            source: Box::new(rejected()),
        };
        let before = PlatformWalletError::RefusedBeforeDispatch {
            source: Box::new(rejected()),
        };

        for error in [after, before] {
            assert_eq!(
                error.consensus_error().map(|e| e.code()),
                Some(40722),
                "{error:?}"
            );
        }
    }

    /// The CheckTx shape, and the dapi-client's exhausted-retry envelope
    /// around it.
    #[test]
    fn should_find_the_consensus_error_in_every_sdk_error_shape() {
        let check_tx = dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
            already_claimed(),
        )));
        let enveloped =
            dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(dash_sdk::Error::Protocol(
                dpp::ProtocolError::ConsensusError(Box::new(already_claimed())),
            )));

        for source in [check_tx, enveloped] {
            let error = PlatformWalletError::token_operation_failed("claim", source);
            assert_eq!(error.consensus_error().map(|e| e.code()), Some(40722));
        }
        // An SDK error propagated with `?` carries it too.
        let propagated = PlatformWalletError::from(broadcast_rejection(already_claimed()));
        assert_eq!(propagated.consensus_error().map(|e| e.code()), Some(40722));
    }

    /// Hosts and logs already see this text for a failed token operation, so
    /// keeping the SDK error must not reword it.
    #[test]
    fn should_render_the_text_token_error_rendered() {
        let source = || dash_sdk::Error::Generic("boom".to_string());
        let kept = PlatformWalletError::token_operation_failed("claim", source());
        let stringified =
            PlatformWalletError::TokenError(format!("Token claim failed: {}", source()));

        assert_eq!(kept.to_string(), stringified.to_string());
    }

    #[test]
    fn should_have_no_consensus_error_without_a_consensus_rejection() {
        let transport = PlatformWalletError::token_operation_failed(
            "claim",
            dash_sdk::Error::Generic("boom".to_string()),
        );
        assert!(transport.consensus_error().is_none());

        // A rejection that was rendered into a string is gone for good, however
        // much its text looks like one.
        let stringified = PlatformWalletError::TokenError(already_claimed().to_string());
        assert!(stringified.consensus_error().is_none());
    }

    /// The key-unavailable signer failure keeps its own route to code 31.
    #[test]
    fn should_leave_a_key_unavailable_signer_failure_under_sdk() {
        let error = PlatformWalletError::token_operation_failed(
            "claim",
            dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(format!(
                "{SIGNER_KEY_UNAVAILABLE_PREFIX}no private key stored for 02abcd"
            ))),
        );
        assert!(matches!(error, PlatformWalletError::Sdk(_)));
    }
}

#[cfg(test)]
mod signer_key_unavailable_tests {
    use super::*;

    /// A structured key-unavailable signer completion (the reserved marker at
    /// the start of a `ProtocolError::Generic` payload) is preserved verbatim
    /// under `Sdk` so the FFI boundary can restore code 31 — the operation
    /// wrapper is NOT applied.
    #[test]
    fn preserves_structured_key_unavailable_error() {
        let error = dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(format!(
            "{SIGNER_KEY_UNAVAILABLE_PREFIX}no private key stored for 02abcd"
        )));
        let mapped = preserve_signer_key_unavailable_or(error, |e| {
            PlatformWalletError::TokenError(format!("Token transfer failed: {e}"))
        });
        match mapped {
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(s))) => {
                assert!(s.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX));
            }
            other => panic!("expected preserved Sdk(Protocol(Generic)), got {other:?}"),
        }
    }

    /// An unrelated SDK error is handed to the caller's wrapper unchanged.
    #[test]
    fn wraps_unrelated_error() {
        let error = dash_sdk::Error::Generic("boom".to_string());
        let mapped = preserve_signer_key_unavailable_or(error, |e| {
            PlatformWalletError::TokenError(format!("Token transfer failed: {e}"))
        });
        match mapped {
            PlatformWalletError::TokenError(msg) => {
                assert!(msg.contains("Token transfer failed"));
                assert!(msg.contains("boom"));
            }
            other => panic!("expected wrapped TokenError, got {other:?}"),
        }
    }

    /// The marker only counts at position 0: a generic error that merely
    /// mentions it mid-message is wrapped, never preserved as the typed
    /// key-unavailable shape.
    #[test]
    fn substring_marker_is_not_preserved() {
        let error = dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(format!(
            "remote signer reported: {SIGNER_KEY_UNAVAILABLE_PREFIX}oops"
        )));
        let mapped = preserve_signer_key_unavailable_or(error, |e| {
            PlatformWalletError::InvalidIdentityData(format!("Failed to replace document: {e}"))
        });
        assert!(
            matches!(mapped, PlatformWalletError::InvalidIdentityData(_)),
            "a mid-message marker must be wrapped, not preserved"
        );
    }
}

#[cfg(test)]
mod address_nonce_tests {
    use super::*;
    use dash_sdk::error::StateTransitionBroadcastError;

    const ADDR_BYTES: [u8; 20] = [7u8; 20];

    /// An `AddressInvalidNonceError` wrapped as a `ConsensusError`, plus the
    /// address it names, for asserting round-trip field fidelity.
    fn nonce_consensus_error(
        provided: AddressNonce,
        expected: AddressNonce,
    ) -> (PlatformAddress, dpp::consensus::ConsensusError) {
        let address = PlatformAddress::P2pkh(ADDR_BYTES);
        let err = AddressInvalidNonceError::new(address, provided, expected);
        (address, err.into())
    }

    /// `Protocol(ConsensusError)` — the CheckTx-rejection shape.
    fn protocol_shape(provided: AddressNonce, expected: AddressNonce) -> dash_sdk::Error {
        let (_, cause) = nonce_consensus_error(provided, expected);
        dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(cause)))
    }

    /// `StateTransitionBroadcastError` — the wait-stream-rejection shape.
    fn broadcast_shape(provided: AddressNonce, expected: AddressNonce) -> dash_sdk::Error {
        let (_, cause) = nonce_consensus_error(provided, expected);
        dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
            code: 40603,
            message: "invalid address nonce".to_string(),
            cause: Some(cause),
        })
    }

    #[test]
    fn extracts_nonce_error_from_protocol_shape() {
        let err = protocol_shape(1, 2);
        let got = as_address_invalid_nonce(&err).expect("protocol shape must match");
        assert_eq!(*got.address(), PlatformAddress::P2pkh(ADDR_BYTES));
        assert_eq!(got.provided_nonce(), 1);
        assert_eq!(got.expected_nonce(), 2);
    }

    #[test]
    fn extracts_nonce_error_from_broadcast_shape() {
        let err = broadcast_shape(5, 6);
        let got = as_address_invalid_nonce(&err).expect("broadcast shape must match");
        assert_eq!(*got.address(), PlatformAddress::P2pkh(ADDR_BYTES));
        assert_eq!(got.provided_nonce(), 5);
        assert_eq!(got.expected_nonce(), 6);
    }

    #[test]
    fn ignores_unrelated_and_causeless_errors() {
        // A plainly unrelated SDK error.
        assert!(as_address_invalid_nonce(&dash_sdk::Error::Generic("boom".to_string())).is_none());
        // The DAPI wait-timeout shape: a broadcast error with no consensus
        // cause must NOT be misread as a nonce rejection.
        let causeless =
            dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
                code: 0,
                message: "timeout".to_string(),
                cause: None,
            });
        assert!(as_address_invalid_nonce(&causeless).is_none());
    }

    #[test]
    fn promotes_both_shapes_to_typed_variant() {
        for err in [protocol_shape(1, 2), broadcast_shape(1, 2)] {
            match promote_address_nonce_error(&err) {
                Some(PlatformWalletError::AddressNonceMismatch {
                    address,
                    provided_nonce,
                    expected_nonce,
                }) => {
                    assert_eq!(address, PlatformAddress::P2pkh(ADDR_BYTES));
                    assert_eq!(provided_nonce, 1);
                    assert_eq!(expected_nonce, 2);
                }
                other => panic!("expected AddressNonceMismatch, got {other:?}"),
            }
        }
    }

    #[test]
    fn promotion_leaves_unrelated_errors_for_the_fallback() {
        assert!(
            promote_address_nonce_error(&dash_sdk::Error::Generic("boom".to_string())).is_none()
        );
    }

    #[test]
    fn promote_or_sdk_promotes_a_matching_nonce_error() {
        // The transfer / withdrawal call sites route their SDK error through
        // this helper; a nonce rejection must surface as the typed variant.
        for err in [protocol_shape(3, 4), broadcast_shape(3, 4)] {
            match promote_address_nonce_error_or_sdk(err) {
                PlatformWalletError::AddressNonceMismatch {
                    address,
                    provided_nonce,
                    expected_nonce,
                } => {
                    assert_eq!(address, PlatformAddress::P2pkh(ADDR_BYTES));
                    assert_eq!(provided_nonce, 3);
                    assert_eq!(expected_nonce, 4);
                }
                other => panic!("expected AddressNonceMismatch, got {other:?}"),
            }
        }
    }

    #[test]
    fn promote_or_sdk_falls_back_to_sdk_for_unrelated_errors() {
        // A non-nonce error must be preserved verbatim under `Sdk`, not
        // flattened — this is the fallback the transfer / withdrawal sites keep.
        match promote_address_nonce_error_or_sdk(dash_sdk::Error::Generic("boom".to_string())) {
            PlatformWalletError::Sdk(dash_sdk::Error::Generic(msg)) => assert_eq!(msg, "boom"),
            other => panic!("expected Sdk(Generic), got {other:?}"),
        }
    }

    #[test]
    fn promote_or_sdk_promotes_through_the_retry_envelope() {
        // A nonce rejection wrapped in the dapi-client's retry envelope must
        // still promote (the helper recurses via `as_address_invalid_nonce`).
        let wrapped =
            dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(protocol_shape(11, 12)));
        match promote_address_nonce_error_or_sdk(wrapped) {
            PlatformWalletError::AddressNonceMismatch {
                provided_nonce,
                expected_nonce,
                ..
            } => {
                assert_eq!(provided_nonce, 11);
                assert_eq!(expected_nonce, 12);
            }
            other => panic!("expected AddressNonceMismatch, got {other:?}"),
        }
    }

    #[test]
    fn extracts_nonce_error_wrapped_in_no_available_addresses_to_retry() {
        // The dapi-client wraps the last rejection in `NoAvailableAddressesToRetry`
        // when every address is exhausted mid-retry; the extractor must recurse
        // into it (lockstep with `carries_consensus_rejection`).
        let inner = Box::new(protocol_shape(9, 10));
        let wrapped = dash_sdk::Error::NoAvailableAddressesToRetry(inner);
        let got = as_address_invalid_nonce(&wrapped).expect("must unwrap the retry envelope");
        assert_eq!(got.provided_nonce(), 9);
        assert_eq!(got.expected_nonce(), 10);
    }

    /// The tx-height rejection is still recognised when the dapi-client wraps
    /// it in the exhausted-retry envelope.
    #[test]
    fn transaction_height_rejection_is_recognised_through_the_retry_envelope() {
        use dpp::consensus::basic::identity::InvalidAssetLockProofTransactionHeightError;

        let inner = dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
            dpp::consensus::ConsensusError::from(InvalidAssetLockProofTransactionHeightError::new(
                100, None,
            )),
        )));
        let wrapped = dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(inner));
        assert!(is_asset_lock_proof_transaction_height_invalid(&wrapped));
        assert!(!is_instant_lock_proof_invalid(&wrapped));
    }

    /// The InstantSend-signature rejection is still recognised when the
    /// dapi-client wraps it in the exhausted-retry envelope.
    #[test]
    fn instant_proof_rejection_is_recognised_through_the_retry_envelope() {
        use dpp::consensus::basic::identity::InvalidInstantAssetLockProofSignatureError;

        let inner = dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
            dpp::consensus::ConsensusError::from(InvalidInstantAssetLockProofSignatureError::new()),
        )));
        let wrapped = dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(inner));
        assert!(is_instant_lock_proof_invalid(&wrapped));
        assert!(!is_asset_lock_proof_transaction_height_invalid(&wrapped));
    }
}

#[cfg(test)]
mod identity_insufficient_balance_tests {
    use super::*;
    use dash_sdk::error::StateTransitionBroadcastError;
    use dpp::consensus::codes::ErrorWithCode;
    use dpp::consensus::state::identity::IdentityInsufficientBalanceError;

    const IDENTITY: [u8; 32] = [9u8; 32];

    /// The refusal a Max identity withdrawal met on testnet: the amount plus
    /// the 0.004 DASH minimum withdrawal fee against a balance 0.002 above it.
    fn insufficient_balance() -> ConsensusError {
        IdentityInsufficientBalanceError::new(
            Identifier::from(IDENTITY),
            24_818_360_000,
            25_018_360_000,
        )
        .into()
    }

    fn assert_promoted(error: PlatformWalletError) {
        match error {
            PlatformWalletError::InsufficientIdentityCredits {
                identity_id,
                required,
                available,
            } => {
                assert_eq!(identity_id, Identifier::from(IDENTITY));
                assert_eq!(required, 25_018_360_000);
                assert_eq!(available, 24_818_360_000);
            }
            other => panic!("expected InsufficientIdentityCredits, got {other:?}"),
        }
    }

    #[test]
    fn promotes_the_check_tx_shape() {
        let err = dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
            insufficient_balance(),
        )));
        assert_promoted(promote_identity_insufficient_balance(&err).expect("must promote"));
    }

    #[test]
    fn promotes_the_wait_stream_shape_through_the_or_wrapper() {
        let cause = insufficient_balance();
        let err = dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
            code: cause.code(),
            message: cause.to_string(),
            cause: Some(cause),
        });
        assert_promoted(promote_identity_insufficient_balance_or(err, |_| {
            panic!("a balance refusal must not reach the fallback")
        }));
    }

    #[test]
    fn leaves_other_errors_to_the_fallback() {
        let err = dash_sdk::Error::Generic("boom".to_string());
        assert!(promote_identity_insufficient_balance(&err).is_none());
        let wrapped = promote_identity_insufficient_balance_or(err, |e| {
            PlatformWalletError::InvalidIdentityData(format!("Failed to withdraw credits: {e}"))
        });
        assert!(matches!(
            wrapped,
            PlatformWalletError::InvalidIdentityData(_)
        ));
    }

    /// The withdrawal and transfer-to-addresses call sites reach code 31
    /// through this wrapper, so a key-unavailable signer failure must come
    /// back under `Sdk`, not promoted and not handed to the fallback.
    #[test]
    fn keeps_a_key_unavailable_signer_failure_under_sdk() {
        let err = dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(format!(
            "{SIGNER_KEY_UNAVAILABLE_PREFIX}no private key stored for 02abcd"
        )));
        assert!(promote_identity_insufficient_balance(&err).is_none());
        let mapped = promote_identity_insufficient_balance_or(err, |_| {
            panic!("a key-unavailable signer failure must not reach the fallback")
        });
        match mapped {
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(s))) => {
                assert!(s.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX));
            }
            other => panic!("expected preserved Sdk(Protocol(Generic)), got {other:?}"),
        }
    }
}

#[cfg(test)]
mod invitation_error_mapping_tests {
    use super::*;

    /// The retry-later signal keeps its own wallet variant, apart from a link
    /// that is simply invalid, so hosts can tell "try again" from "reject".
    #[test]
    fn should_map_each_invitation_error_to_its_wallet_variant() {
        assert!(matches!(
            PlatformWalletError::from(InvitationError::Invalid("bad link".to_string())),
            PlatformWalletError::InvalidIdentityData(message) if message == "bad link"
        ));
        assert!(matches!(
            PlatformWalletError::from(InvitationError::NotChainLocked {
                message: "later".to_string(),
                after_broadcast: false,
            }),
            PlatformWalletError::AssetLockNotChainLocked {
                message,
                after_broadcast: false,
            } if message == "later"
        ));
        assert!(matches!(
            PlatformWalletError::from(InvitationError::NotChainLocked {
                message: "refused".to_string(),
                after_broadcast: true,
            }),
            PlatformWalletError::AssetLockNotChainLocked {
                after_broadcast: true,
                ..
            }
        ));
        assert!(matches!(
            PlatformWalletError::from(InvitationError::NetworkMismatch {
                invitation: Network::Testnet,
                wallet: Network::Mainnet,
            }),
            PlatformWalletError::InvitationNetworkMismatch {
                invitation: Network::Testnet,
                wallet: Network::Mainnet,
            }
        ));
        assert!(matches!(
            PlatformWalletError::from(InvitationError::Sdk(dash_sdk::Error::Generic(
                "boom".to_string()
            ))),
            PlatformWalletError::Sdk(dash_sdk::Error::Generic(message)) if message == "boom"
        ));
    }

    /// Code 24 cannot say whose claim it is, so its text tells the invitee
    /// a rescan loads the identity if this wallet's earlier claim landed
    /// unrecorded, and still names the identity.
    #[test]
    fn should_point_an_unrecorded_claim_to_a_rescan() {
        let id = Identifier::new([5; 32]);
        let message = PlatformWalletError::InvitationAlreadyClaimed { identity_id: id }.to_string();
        assert!(message.contains(&format!("{id}")), "{message}");
        assert!(
            message.contains("if this wallet submitted the claim earlier, rescan its identities"),
            "{message}"
        );
    }

    /// The claim's preflight outcomes keep the identity they name.
    #[test]
    fn should_keep_the_identity_a_preflight_outcome_names() {
        let id = Identifier::new([5; 32]);
        // Found by the preflight: proven before the dispatch, same diagnostic.
        let preflight = PlatformWalletError::from(InvitationError::AlreadyClaimed {
            identity_id: id,
            after_broadcast: false,
        });
        assert!(matches!(
            preflight.dispatched_source(),
            PlatformWalletError::InvitationAlreadyClaimed { identity_id } if *identity_id == id
        ));
        assert_eq!(preflight.payment_delivery(), PaymentDelivery::NotSent);
        assert!(!preflight.is_retryable());
        // Found after Platform refused the submitted claim: possibly sent.
        let after = PlatformWalletError::from(InvitationError::AlreadyClaimed {
            identity_id: id,
            after_broadcast: true,
        });
        assert!(matches!(
            after,
            PlatformWalletError::InvitationAlreadyClaimed { identity_id } if identity_id == id
        ));
        assert_eq!(after.payment_delivery(), PaymentDelivery::MaybeSent);
        for owner in [Some(id), None] {
            assert!(matches!(
                PlatformWalletError::from(InvitationError::KeysAlreadyRegistered {
                    identity_id: owner,
                    rejection: None,
                }),
                PlatformWalletError::InvitationKeysAlreadyRegistered { identity_id, .. } if identity_id == owner
            ));
        }
        assert!(matches!(
            PlatformWalletError::from(InvitationError::NotReady(dash_sdk::Error::Generic(
                "later".to_string()
            ))),
            PlatformWalletError::InvitationNotReady(_)
        ));
    }
}

#[cfg(test)]
mod quorum_lookup_context_error_tests {
    use super::*;
    use dashcore::sml::llmq_entry_verification::LLMQEntryVerificationSkipStatus;

    /// An unverified key is the trusted source's gap, not the node's fault,
    /// so it maps to the SDK's non-ban class and keeps its diagnostic text.
    #[test]
    fn should_map_an_unverified_quorum_to_quorum_source_unavailable() {
        let error = PlatformWalletError::QuorumNotVerified {
            quorum_type: 6,
            quorum_hash: [0xab; 32],
            status: LLMQEntryVerificationStatus::Skipped(
                LLMQEntryVerificationSkipStatus::NotMarkedForVerification,
            ),
        };

        match error.quorum_lookup_context_error() {
            ContextProviderError::QuorumSourceUnavailable(reason) => {
                assert_eq!(reason, error.to_string());
                assert!(reason.contains(&hex::encode([0xab; 32])), "{reason}");
                assert!(reason.contains("NotMarkedForVerification"), "{reason}");
            }
            other => panic!("expected QuorumSourceUnavailable, got {other:?}"),
        }
    }

    /// A missing quorum keeps the failed-proof class: the node named a quorum
    /// the trusted source does not hold.
    #[test]
    fn should_map_a_missing_quorum_to_a_generic_error() {
        let error = PlatformWalletError::SpvError("Quorum not found".to_string());

        match error.quorum_lookup_context_error() {
            ContextProviderError::Generic(reason) => assert_eq!(reason, error.to_string()),
            other => panic!("expected Generic, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod unconfirmed_submission_tests {
    use super::*;
    use dpp::consensus::state::document::document_incorrect_purchase_price_error::DocumentIncorrectPurchasePriceError;
    use dpp::consensus::state::identity::IdentityInsufficientBalanceError;

    fn diagnostic(kind: usize) -> dash_sdk::Error {
        let id = Identifier::from([9; 32]);
        let cause: ConsensusError = match kind {
            0 => AddressInvalidNonceError::new(PlatformAddress::P2pkh([7; 20]), 1, 2).into(),
            1 => DocumentIncorrectPurchasePriceError::new(id, 100, 200).into(),
            2 => IdentityInsufficientBalanceError::new(id, 100, 200).into(),
            _ => InvalidIdentityRevisionError::new(id, 5).into(),
        };
        dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(cause)))
    }

    #[test]
    fn should_preserve_unconfirmed_submission_before_recovery_or_stringification() {
        for kind in 0..4 {
            // Definite refusals still reach their existing recovery paths.
            let definite = diagnostic(kind);
            assert!(definite.consensus_error().is_some());
            match kind {
                0 => assert!(promote_address_nonce_error(&definite).is_some()),
                1 => assert!(promote_document_trade_error(&definite).is_some()),
                2 => assert!(promote_identity_insufficient_balance(&definite).is_some()),
                _ => assert!(as_identity_revision_invalid(&definite).is_some()),
            }
            for depth in 0..=2 {
                for boundary in 0..5 {
                    let mut error = dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                        diagnostic(kind),
                    ));
                    for _ in 0..depth {
                        error = dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(error));
                    }
                    let message = error.to_string();
                    assert!(promote_address_nonce_error(&error).is_none());
                    assert!(promote_document_trade_error(&error).is_none());
                    assert!(promote_identity_insufficient_balance(&error).is_none());
                    assert!(as_identity_revision_invalid(&error).is_none());
                    let unexpected_fallback = |_| panic!("unconfirmed result was stringified");
                    let mapped = match boundary {
                        0 => preserve_signer_key_unavailable_or(error, unexpected_fallback),
                        1 => promote_identity_insufficient_balance_or(error, unexpected_fallback),
                        2 => promote_document_trade_error_or(error, unexpected_fallback),
                        3 => promote_address_nonce_error_or_sdk(error),
                        _ => PlatformWalletError::token_operation_failed("transfer", error),
                    };
                    assert!(mapped.consensus_error().is_none());
                    match mapped {
                        PlatformWalletError::Sdk(source) => {
                            assert!(source.is_state_transition_result_unconfirmed());
                            assert_eq!(source.to_string(), message);
                        }
                        other => panic!("expected preserved SDK submission status, got {other:?}"),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod payment_delivery_tests {
    use super::*;
    use dashcore::{OutPoint, Txid};

    fn id() -> Identifier {
        Identifier::from([1u8; 32])
    }

    fn out_point() -> OutPoint {
        OutPoint::new(Txid::from_byte_array([2u8; 32]), 0)
    }

    fn sdk_generic() -> dash_sdk::Error {
        dash_sdk::Error::Generic("sdk".into())
    }

    fn persistence() -> PersistenceError {
        PersistenceError::LockPoisoned
    }

    #[test]
    fn should_classify_dynamic_and_lock_held_variants() {
        use PlatformWalletError as E;

        // LockHeld variants
        for err in [
            E::FinalityTimeout(out_point()),
            E::AssetLockInputContested {
                out_point: out_point(),
                input: out_point(),
                spent_by: Txid::from_byte_array([3u8; 32]),
                height: Some(10),
            },
            E::AssetLockRecipientMismatch {
                out_point: out_point(),
                recorded: [1; 43],
                requested: [2; 43],
            },
            E::PaymentAlreadyDispatched {
                held_lock: Some(out_point()),
                source: Box::new(E::WalletLocked),
            },
        ] {
            assert_eq!(
                err.payment_delivery(),
                PaymentDelivery::LockHeld(out_point())
            );
            assert_eq!(err.held_asset_lock(), Some(out_point()));
            assert!(!err.is_retryable());
        }

        // Dynamic after_broadcast / resumed / rejection splits
        let not_cl_before = E::AssetLockNotChainLocked {
            message: "x".into(),
            after_broadcast: false,
        };
        assert_eq!(not_cl_before.payment_delivery(), PaymentDelivery::NotSent);
        assert!(not_cl_before.is_retryable());

        let not_cl_after = E::AssetLockNotChainLocked {
            message: "x".into(),
            after_broadcast: true,
        };
        assert_eq!(not_cl_after.payment_delivery(), PaymentDelivery::MaybeSent);
        assert!(!not_cl_after.is_retryable());

        let fresh_too_many = E::AssetLockTooManyInputs {
            count: 10,
            max: 5,
            resumed: false,
        };
        assert_eq!(fresh_too_many.payment_delivery(), PaymentDelivery::NotSent);
        assert!(fresh_too_many.refuses_asset_lock_resume());

        let resumed_too_many = E::AssetLockTooManyInputs {
            count: 10,
            max: 5,
            resumed: true,
        };
        assert_eq!(
            resumed_too_many.payment_delivery(),
            PaymentDelivery::MaybeSent
        );
        assert!(resumed_too_many.refuses_asset_lock_resume());

        assert_eq!(
            E::InvitationKeysAlreadyRegistered {
                identity_id: Some(id()),
                rejection: None,
            }
            .payment_delivery(),
            PaymentDelivery::NotSent
        );
        assert_eq!(
            E::InvitationKeysAlreadyRegistered {
                identity_id: Some(id()),
                rejection: Some(sdk_generic()),
            }
            .payment_delivery(),
            PaymentDelivery::MaybeSent
        );
    }

    #[test]
    fn should_class_a_request_blocked_by_another_payment_as_not_sent_and_not_retryable() {
        use PlatformWalletError as E;
        for error in [
            E::InputMidBroadcast {
                outpoint: out_point(),
            },
            E::PrivateContactRequestPending(id()),
            E::ShieldedIdentityDebitPending {
                identity_id: [1; 32],
            },
            E::ShieldedRecoveryCorrupted {
                account_index: None,
                reason: "x".into(),
            },
            E::ShieldedRecoveryKeysRequired {
                account_index: 0,
                reason: "x".into(),
            },
        ] {
            assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
            assert!(!error.is_retryable());
            assert_eq!(error.held_asset_lock(), None);
        }
    }

    #[test]
    fn should_never_leave_a_refusal_after_a_dispatch_not_sent() {
        let refusal = || PlatformWalletError::AssetLockNotTracked(out_point());
        let after = refusal().after_dispatch();
        assert_eq!(after.payment_delivery(), PaymentDelivery::MaybeSent);
        assert_eq!(after.held_asset_lock(), None);
        assert!(!after.is_retryable());
        assert_eq!(after.to_string(), refusal().to_string());
        assert!(matches!(
            after.dispatched_source(),
            PlatformWalletError::AssetLockNotTracked(_)
        ));
        assert!(matches!(
            PlatformWalletError::FinalityTimeout(out_point()).after_dispatch(),
            PlatformWalletError::FinalityTimeout(_)
        ));
        assert!(matches!(
            PlatformWalletError::TransactionBroadcastUnconfirmed("x".into()).after_dispatch(),
            PlatformWalletError::TransactionBroadcastUnconfirmed(_)
        ));
    }

    #[test]
    fn should_find_a_finality_timeout_through_the_class_wrappers() {
        let timeout = || PlatformWalletError::FinalityTimeout(out_point());
        for error in [
            timeout(),
            timeout().without_held_lock(),
            PlatformWalletError::RefusedBeforeDispatch {
                source: Box::new(timeout()),
            },
        ] {
            assert_eq!(error.instant_lock_timeout(), Some(out_point()));
            assert!(is_instant_lock_timeout(&error));
        }
        assert!(matches!(
            timeout().without_held_lock(),
            PlatformWalletError::PaymentAlreadyDispatched { .. }
        ));
        let other = PlatformWalletError::AssetLockNotTracked(out_point()).after_dispatch();
        assert_eq!(other.instant_lock_timeout(), None);
        assert!(!is_instant_lock_timeout(&other));
    }

    #[test]
    fn should_report_a_refusal_proven_before_dispatch_as_not_sent() {
        use PlatformWalletError as E;
        for verdict in [
            E::Sdk(sdk_generic()),
            E::InvalidIdentityData("x".into()),
            E::DocumentNotForSale { document_id: id() },
            E::DocumentPriceChanged {
                document_id: id(),
                expected: 1,
                actual: 2,
            },
            E::InsufficientIdentityCredits {
                identity_id: id(),
                required: 2,
                available: 1,
            },
            E::PublicContactRequestUnconfirmed(id()),
        ] {
            let text = verdict.to_string();
            let refused = verdict.before_dispatch();
            assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
            assert!(!refused.is_retryable());
            assert_eq!(refused.held_asset_lock(), None);
            assert_eq!(refused.to_string(), text);
            assert!(!matches!(
                refused.dispatched_source(),
                E::RefusedBeforeDispatch { .. }
            ));
            assert_eq!(
                refused.after_dispatch().payment_delivery(),
                PaymentDelivery::MaybeSent
            );
        }
        assert!(matches!(E::WalletLocked.before_dispatch(), E::WalletLocked));
        assert!(matches!(
            E::FinalityTimeout(out_point()).before_dispatch(),
            E::FinalityTimeout(_)
        ));
        let dispatched = E::AssetLockNotTracked(out_point()).after_dispatch();
        assert_eq!(
            dispatched.before_dispatch().payment_delivery(),
            PaymentDelivery::MaybeSent
        );
    }

    #[test]
    fn should_retry_a_persister_failure_only_when_the_store_calls_it_transient() {
        let backend = |kind| PersistenceError::backend_with_kind(kind, std::io::Error::other("db"));
        for (kind, expected) in [
            (PersistenceErrorKind::Transient, true),
            (PersistenceErrorKind::Fatal, false),
            (PersistenceErrorKind::Constraint, false),
        ] {
            assert_eq!(
                PlatformWalletError::PersisterLoad(backend(kind)).is_retryable(),
                expected
            );
            assert_eq!(
                PlatformWalletError::PersisterStore(backend(kind)).is_retryable(),
                expected
            );
            assert!(!PlatformWalletError::from_flush_failure(backend(kind)).is_retryable());
        }
        assert!(!PlatformWalletError::PersisterLoad(persistence()).is_retryable());
    }

    #[test]
    fn should_class_a_panicked_payment_as_maybe_sent_and_not_retryable() {
        let unconfirmed = PlatformWalletError::TransactionBroadcastUnconfirmed("panic".into());
        assert_eq!(
            panicked_payment_class(),
            (PaymentDelivery::MaybeSent, false)
        );
        assert_eq!(
            panicked_payment_class(),
            (unconfirmed.payment_delivery(), unconfirmed.is_retryable())
        );
    }
}
