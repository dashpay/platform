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
use dpp::identity::{KeyID, KeyType, Purpose, SecurityLevel};
use dpp::prelude::{AddressNonce, CoreBlockHeight};
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::Network;

use crate::changeset::PersistenceError;

pub use dash_sdk::platform::transition::asset_lock_submission::{
    as_asset_lock_proof_cl_height_too_low, as_state_transition_max_size_exceeded,
    is_asset_lock_already_consumed, is_instant_lock_proof_invalid,
};

/// Errors that can occur in platform wallet operations
#[derive(Debug, thiserror::Error)]
pub enum PlatformWalletError {
    #[error("An erase for this document is already in flight; read history before retrying")]
    DocumentEraseBusy,

    #[error("Wallet creation failed: {0}")]
    WalletCreation(String),

    /// The persister failed to load the client start state during rehydration.
    ///
    /// Scope: emitted by manager rehydration (`load_from_persistor` and the
    /// post-registration rehydration) and by the DashPay sent-payment
    /// reconcile reads. The shielded-build reads still flatten their failure
    /// into `ShieldedBuildError(String)`.
    ///
    /// This and the sibling `Persister*` variants carry their typed
    /// [`PersistenceError`](crate::changeset::PersistenceError) rather than a
    /// flattened string, so its retry classification survives — a transient
    /// `SQLITE_BUSY` stays distinguishable from a permanent failure, in-crate
    /// and across the C ABI (`platform-wallet-ffi` maps each variant and kind
    /// to its own `PlatformWalletFFIResultCode`). They are separate variants
    /// so a failed write is never reported as a failed read.
    #[error("failed to load persisted client state: {0}")]
    PersisterLoad(#[source] crate::changeset::PersistenceError),

    /// A wallet changeset could not be stored. Wallet registration and balance
    /// refresh preserve the typed cause; other best-effort writers may log it.
    /// See [`Self::PersisterLoad`] for why the typed cause is carried.
    #[error("failed to persist wallet changeset: {0}")]
    PersisterStore(#[source] crate::changeset::PersistenceError),

    /// A persister `flush` failed: the commit of rounds a backend whose
    /// `store` only buffers was still holding. It keeps the flush's own
    /// classification, which means something different from a store's:
    /// `Transient` says the buffer survived and another `flush` may commit
    /// it, `Constraint` that the buffered data was rejected, and `Fatal` that
    /// the buffered rounds were discarded. See [`Self::PersisterLoad`] for why
    /// the typed cause is carried.
    #[error("failed to commit buffered wallet changesets: {0}")]
    PersisterFlush(#[source] crate::changeset::PersistenceError),

    /// Restoring persisted platform-address state into a freshly registered
    /// wallet failed. Boxed to break the recursion; the inner variant and its
    /// `#[source]` chain survive intact.
    #[error("failed to restore persisted platform-address state: {0}")]
    PersisterRestore(#[source] Box<PlatformWalletError>),

    #[error("Wallet not found: {0}")]
    WalletNotFound(String),

    /// The wallet lacks an account the operation needs, such as BIP-44
    /// account 0. Distinct from [`Self::WalletNotFound`] because the wallet
    /// itself is still there.
    #[error("Account not found: {0}")]
    AccountNotFound(String),

    /// A payment refused before anything reached the network: its wallet
    /// was removed or re-created after the handle it came through was
    /// taken. A prepared payment refused at send was abandoned; a build
    /// refused at funding reserved nothing. Distinct from
    /// [`Self::WalletNotFound`] so a host can tell the user nothing was sent
    /// without trusting where a lookup failed.
    #[error("wallet {0} was removed or re-created before the payment was sent; nothing was sent")]
    WalletRemovedBeforeSend(String),

    /// A prepared contact payment refused at send because its address is no
    /// longer free: another payment to the contact took it, a payment was
    /// seen at it on-chain, or it left the contact's pool. Nothing was sent
    /// and the inputs were released; preparing the payment again picks a
    /// fresh address.
    #[error("{0}; nothing was sent — prepare the payment again")]
    PreparedPaymentAddressTaken(String),

    #[error("Wallet already exists: {0}")]
    WalletAlreadyExists(String),

    #[error("Identity already exists: {0}")]
    IdentityAlreadyExists(Identifier),

    #[error("Identity not found: {0}")]
    IdentityNotFound(Identifier),

    /// The wallet owns the identity, but the queried Platform node has no
    /// balance yet. This may be transient immediately after registration.
    #[error("Platform balance unavailable for identity {0}; retry against an up-to-date node")]
    IdentityBalanceUnavailable(Identifier),

    #[error("No primary identity set")]
    NoPrimaryIdentity,

    #[error("Invalid identity data: {0}")]
    InvalidIdentityData(String),

    /// No key of the identity can sign `transition`: none has one of `purposes`, one of
    /// `security_levels` and one of `key_types` while also being enabled, unexpired and inside
    /// its contract bounds.
    /// It stays so until an identity update adds such a key. A key that qualifies but that the
    /// signer cannot use is the signer-unavailable error instead.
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
    },

    /// A DashPay invitation link's voucher key is for the other network (a
    /// testnet link opened in a mainnet wallet, or the reverse). Definitive:
    /// the claim refuses the link before any network work.
    #[error("invitation is for the {invitation:?} network but this wallet is on {wallet:?}")]
    InvitationNetworkMismatch {
        invitation: Network,
        wallet: Network,
    },

    /// The invitation's identity is this wallet's: the wallet already records
    /// it in one of its registration slots. No key the identity holds decides
    /// this. Nothing was recorded, and nothing was broadcast unless a node
    /// that lagged behind let the claim through; the host loads the identity
    /// the way it loads any of its own. The claim wraps the preflight's in
    /// [`Self::RefusedBeforeDispatch`] (`NotSent`).
    #[error("invitation was already claimed by this wallet as identity {identity_id}")]
    InvitationClaimedByThisWallet { identity_id: Identifier },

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
    InvitationAlreadyClaimed { identity_id: Identifier },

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
    },

    /// The claim's identity lookups could not be verified yet (the trusted
    /// quorum source is not ready). Nothing was broadcast; retry once synced.
    #[error("cannot verify Platform's answer for the invitation claim yet: {0}")]
    InvitationNotReady(#[source] dash_sdk::Error),

    #[error("Failed to persist state: {0}")]
    /// A persister `store(...)` round failed. Returned (not swallowed) by
    /// user-initiated writes whose loss leaves a silent, non-self-healing
    /// broken state — e.g. a reject tombstone that, if not persisted, lets
    /// the rejected contact resurrect on the next launch. The in-memory
    /// mutation has already happened for this session; the error tells the
    /// caller (FFI → UI) to surface the failure and retry rather than
    /// reporting a success that didn't reach disk.
    Persistence(String),

    #[error("Contact request not found: {0}")]
    ContactRequestNotFound(Identifier),

    #[error("Identity index not set for identity {0} — register or discover the identity first")]
    IdentityIndexNotSet(Identifier),

    #[error(
        "Identity discovery incomplete: {failed_probes} of {probed} index probe(s) from {start_index} \
         could not reach Platform and no identity was found; last error: {source}"
    )]
    /// A gap-limit scan ended empty with at least one index left unanswered.
    /// Distinct from an empty success: it means "we do not know", so the
    /// caller must retry rather than record that the seed owns no identity.
    /// Collapsing both outcomes into `Ok(vec![])` would let a transient
    /// DAPI failure right after restore-from-seed become a whole session
    /// without an identity.
    ///
    /// "Retry" is the contract, not a promise that the cause is transient — a
    /// probe can also fail on configuration, protocol or proof errors. The
    /// underlying failure is kept typed in `source` so a Rust caller can
    /// classify it instead of parsing the rendered message.
    IdentityDiscoveryIncomplete {
        /// First index the scan probed.
        start_index: u32,
        /// How many indices were probed before the gap limit stopped the scan.
        probed: u32,
        /// How many of those probes failed to reach Platform.
        failed_probes: u32,
        /// The last probe failure. Boxed to keep this variant from widening
        /// the enum past the existing `Sdk` variant.
        #[source]
        source: Box<dash_sdk::Error>,
    },

    #[error(
        "DashPay receiving account already exists for identity {identity} with contact {contact} on network {network:?} (account index {account_index})"
    )]
    DashpayReceivingAccountAlreadyExists {
        identity: Identifier,
        contact: Identifier,
        network: Network,
        account_index: u32,
    },

    #[error(
        "DashPay external account already exists for identity {identity} with contact {contact} on network {network:?} (account index {account_index})"
    )]
    DashpayExternalAccountAlreadyExists {
        identity: Identifier,
        contact: Identifier,
        network: Network,
        account_index: u32,
    },

    /// key-wallet could not build the address pools of a DashPay account
    /// from its xpub.
    #[error("Failed to build DashPay account {account_type}: {source}")]
    DashpayAccountBuild {
        account_type: AccountType,
        #[source]
        source: key_wallet::Error,
    },

    #[error("Asset lock transaction failed: {0}")]
    AssetLockTransaction(String),

    #[error("Transaction broadcast failed: {0}")]
    TransactionBroadcast(String),

    /// A Core transaction or Platform state transition has an
    /// **ambiguous** outcome. Reconcile it before submitting a replacement.
    ///
    /// For Core transactions, the
    /// transaction may already have reached the network (transport timeout
    /// after delivery, partial peer send, or an internal multi-node retry
    /// whose earlier attempt may have succeeded). One case was not sent but
    /// may still be: a shielded funding abandoned before its broadcast whose
    /// row may be on disk, where a restart resumes it. The spent Core inputs
    /// are intentionally kept out of the selectable set, so an immediate retry
    /// fails at input selection instead of double-spending.
    ///
    /// A Platform state transition may instead have been accepted but its
    /// result proof could not be verified. Reconcile the original operation
    /// before retrying; the Core input protections below do not apply to it.
    ///
    /// # Core input reconciliation
    ///
    /// The inputs are held by TWO independent things, and only one of them
    /// expires. Key-wallet's `ReservationSet` entry is swept by its own TTL —
    /// 24 blocks (`RESERVATION_TTL_BLOCKS`) on the wallet's
    /// `last_processed_height` clock, measured from the height the reservation
    /// was stamped at. That TTL is NOT the 20-block bound this crate refuses a
    /// held finalized transaction / registry token at
    /// ([`Self::StaleReservation`]); the refusal bound is deliberately the
    /// lower of the two so a broadcast is turned away while its reservation is
    /// still provably unswept. The generation's pending-spend fence
    /// ([`WalletGeneration`](crate::wallet::core::WalletGeneration)) is NOT
    /// swept with either: it has no bound of its own and is released by the
    /// wallet OBSERVING the outpoint spent, and by nothing else.
    ///
    /// The reservation TTL does NOT reconcile an ambiguous outcome: elapsed
    /// time is not evidence about the transaction, which stays valid and
    /// relayable no matter how long the wait. The build refusal that follows
    /// a `MaybeSent` is [`Self::InputMidBroadcast`], and it stands until a
    /// spend is observed — this wallet's own transaction landing, or a
    /// conflicting one taking the outpoint.
    ///
    /// Removing the wallet and re-creating it under the same id does NOT end
    /// the refusal: the fence map is keyed by wallet id and handed to the
    /// replacement generation, so a recreation inherits the pending spends
    /// rather than restoring the outpoints unprotected. Only a fresh manager —
    /// in practice a process restart — currently loses the fence, because the
    /// map is not persisted; see
    /// [`WalletGeneration`](crate::wallet::core::WalletGeneration) for what
    /// closing that gap requires.
    ///
    /// The shielded sibling is [`Self::ShieldedSpendUnconfirmed`].
    #[error(
        "Transaction outcome unknown — it may already have executed; \
         sync and reconcile the original operation before submitting another: {0}"
    )]
    TransactionBroadcastUnconfirmed(String),

    /// A finalized transaction handle
    /// (`core_wallet_tx_builder_finalize` → `broadcast_finalized_transaction`)
    /// was held long enough that its funding reservation may already have been
    /// swept and re-selected by key-wallet's TTL: the wallet's
    /// `last_processed_height` advanced at least
    /// `RESERVATION_MAX_AGE_BLOCKS`
    /// blocks past the height the reservation was stamped at
    /// ([`SignedCoreTransaction::reservation_height`](crate::SignedCoreTransaction::reservation_height)).
    /// Broadcasting it could spend against a newer, unrelated reservation, so it
    /// is refused **before** touching the network — NOT retryable in place, the
    /// caller must rebuild the payment. The refusal reconciles the reservation
    /// on the way out: a funded finalize always stamps an owner token, so the
    /// release is owner-guarded (`release_reservation_if_owner`, safe at any
    /// age — it no-ops once ownership transferred) and the still-owned inputs
    /// are freed for the instructed rebuild. Abandoning/freeing the handle
    /// likewise releases owner-guarded at any age; only a token-less build
    /// skips its unguarded by-outpoint release past the bound and leaves the
    /// aged outpoint for key-wallet's TTL to reclaim.
    ///
    /// This is the handle-path sibling of the deferred registry-token
    /// [`SignedPaymentError::StaleReservationToken`](crate::SignedPaymentError::StaleReservationToken);
    /// both share the same age bound and the FFI `ErrorStaleReservationToken`
    /// code. Carries no token — the handle path is keyed by an opaque handle,
    /// not a numeric reservation token.
    #[error("finalized transaction reservation has outlived its lifetime; rebuild the payment")]
    StaleReservation,

    #[error("Transaction building failed: {0}")]
    TransactionBuild(String),

    /// Coin selection picked an outpoint that a broadcast dispatch is still
    /// holding — the transaction spending it is in flight, or has reached the
    /// network and has not yet been observed spent by this wallet
    /// ([`WalletGeneration::in_broadcast_conflict`](crate::wallet::core::WalletGeneration::in_broadcast_conflict)).
    /// Completing the build would race that transaction on the wire, so it is
    /// refused: the attempted selection is DISCARDED, its fresh reservation
    /// released, and nothing was broadcast.
    ///
    /// Signing, however, MAY already have happened by the time the conflict
    /// is caught. The finalized-transaction build runs its check on the
    /// unsigned selection, but the contact-payment build calls `build_signed`
    /// before its conflict check, and the asset-lock build's key-wallet
    /// builder signs as it builds — on those two paths a fully signed
    /// transaction exists at the moment of refusal. It is discarded without
    /// ever reaching a broadcaster, and its inputs go back to the selectable
    /// pool with the reservation release; "nothing was broadcast" is part of
    /// this contract, "nothing was signed" is NOT.
    ///
    /// A TRANSIENT, EXPECTED condition, and the reason it is a variant of its
    /// own rather than a [`Self::TransactionBuild`] /
    /// [`Self::AssetLockTransaction`] string: the refusal says nothing wrong
    /// about the request itself — the same intent can be re-attempted once
    /// the conflict resolves (see below for what "resolves" requires) — and
    /// telling it apart from a genuine build failure must not require
    /// substring-matching prose (`message.contains("mid-broadcast")`).
    /// All three selection choke points — the
    /// finalized-transaction build, the contact-payment build and the
    /// asset-lock build — return this one variant.
    ///
    /// # Retrying the INTENT requires reconciling the fenced transaction first
    ///
    /// "Retry once the dispatch settles" must not be read as "retry
    /// unconditionally once this error stops". The fence behind this refusal
    /// outlives the broadcaster's return on every non-rejected dispatch and
    /// clears only when this wallet OBSERVES the outpoint spent — and the
    /// overwhelmingly common observation is the fenced dispatch's OWN payment
    /// landing. At that moment the intent this build was carrying may already
    /// be fulfilled: re-issuing it blindly then produces a second, duplicate
    /// logical payment rather than completing the first. So a caller must
    /// reconcile the transaction the fence was protecting — did that payment
    /// land? — before deciding whether the retried intent is still owed.
    /// Only when the fenced dispatch is definitively rejected (its fence
    /// released together with its reservation) is an immediate, unchanged
    /// retry unconditionally correct.
    ///
    /// `outpoint` is the first conflicting input, carried structurally so
    /// callers and diagnostics need not parse it back out of a message.
    ///
    /// Reaching a caller at all is the uncommon path: a fenced input is
    /// normally still reserved and never offered to selection. This fires only
    /// in the window after key-wallet's reservation TTL swept that dispatch's
    /// reservation, which is exactly what the fence exists to cover.
    #[error(
        "selected input {outpoint} is mid-broadcast by an in-flight dispatch; \
         retry after it completes"
    )]
    InputMidBroadcast { outpoint: dashcore::OutPoint },

    /// The address handed to [`CoreWallet::sign_message`] cannot be a signing
    /// target at all: unparseable, encoded for a different network than the
    /// wallet's, or not P2PKH. A caller-input error — the classic Dash
    /// signed-message format recovers a public key and compares its
    /// `PubkeyHash` payload, so P2SH / SegWit payloads have no defined
    /// verification and are refused rather than signed into something no
    /// verifier accepts. `reason` names which of the three it was.
    ///
    /// [`CoreWallet::sign_message`]: crate::wallet::core::CoreWallet::sign_message
    #[error("message-signing address {address:?} is unusable: {reason}")]
    MessageSigningAddressInvalid { address: String, reason: String },

    /// The bytes handed to `core_wallet_sign_message` as the message are not
    /// valid UTF-8, so there is no string to sign. Caller input, exactly like
    /// [`Self::MessageSigningAddressInvalid`] — and given its own variant for
    /// the same reason the address case has one: these errors exist to name
    /// *which argument* the caller must fix, and reusing the address variant
    /// for a message problem would render "address … is unusable" over a
    /// perfectly good address.
    ///
    /// Only reachable across the FFI, where the message arrives as raw bytes; a
    /// Rust or Kotlin caller cannot construct an ill-formed `&str`/`String`.
    /// `address` is the (already validated as UTF-8) signing target, carried
    /// for log correlation like every sibling — the *message* is what failed.
    #[error("the message to sign for address {address} is not valid UTF-8: {reason}")]
    MessageSigningMessageInvalid { address: String, reason: String },

    /// [`CoreWallet::sign_message`] holds no usable signing key for a
    /// well-formed P2PKH address on the right network. Two producers:
    ///
    /// * **Address resolution** — the address belongs to no *signable* funds
    ///   account (BIP44 / BIP32 / CoinJoin / DashPay-receiving), or it belongs
    ///   to a watch-only DashPay **external** account (a contact's receiving
    ///   address, whose keys we never had). No signer is invoked.
    /// * **The signer itself** — the backend reported its key missing, stamped
    ///   as the reserved [`SIGNER_KEY_UNAVAILABLE_PREFIX`] at position 0 of its
    ///   error rendering (`MnemonicResolverCoreSigner::NotFound` in
    ///   production: the keychain holds no mnemonic for the wallet).
    ///   `sign_message` checks that marker BEFORE prepending any context, so
    ///   the condition stays typed across the FFI.
    ///
    /// Either way the conclusion is the same — no key can sign for this
    /// address as things stand — so hosts route both to key repair / address
    /// correction (FFI code 31). Carries no retry value as-is.
    ///
    /// [`CoreWallet::sign_message`]: crate::wallet::core::CoreWallet::sign_message
    #[error(
        "no signing key for message-signing address {address}: it belongs to no \
         signable funds account of this wallet"
    )]
    MessageSigningKeyUnavailable { address: String },

    /// [`CoreWallet::sign_message`] resolved a derivation path for the address
    /// but could not produce a signature over it. Four causes, all carried in
    /// `reason`: the signer backend does not advertise
    /// [`SignerMethod::Digest`], so it cannot sign a host-computed digest at
    /// all and is refused before it is ever invoked; the [`Signer`] itself
    /// failed (Keystore/Keychain round-trip); the public key it returned does
    /// not hash to the target address (a path-resolution bug — the guard exists
    /// so a wrong-key signature can never be handed out as if it were the
    /// address owner's); or no recovery id in `0..=3` recovers that public key.
    ///
    /// The capability refusal shares this variant rather than taking a
    /// dedicated one because this is the crate's "a path resolved but no
    /// signature came back" bucket, and because key-wallet folds the very same
    /// refusal into its ordinary `BuilderError::SigningFailed`. It is
    /// unreachable with any signer that ships today — the production mnemonic
    /// resolver advertises `Digest` — so it does not warrant a new FFI code and
    /// the host mirror-enum churn that follows one.
    ///
    /// Deliberately NOT given a dedicated FFI code: [`Signer::Error`] is
    /// generic and bounded only by `Display`, so what lands here cannot be
    /// classified structurally and falls through to `ErrorUnknown`. The one
    /// signer failure with a typed meaning — a key-unavailable rendering with
    /// [`SIGNER_KEY_UNAVAILABLE_PREFIX`] at position 0 — never reaches this
    /// variant: `sign_message` promotes it to
    /// [`MessageSigningKeyUnavailable`] (FFI code 31) before any context
    /// string is composed. See the `MessageSigningFailed` arm's NOTE in
    /// `platform-wallet-ffi`'s error conversion.
    ///
    /// [`MessageSigningKeyUnavailable`]: Self::MessageSigningKeyUnavailable
    /// [`Signer::Error`]: key_wallet::signer::Signer::Error
    ///
    /// [`CoreWallet::sign_message`]: crate::wallet::core::CoreWallet::sign_message
    /// [`Signer`]: key_wallet::signer::Signer
    /// [`SignerMethod::Digest`]: key_wallet::signer::SignerMethod::Digest
    #[error("message signing failed for address {address}: {reason}")]
    MessageSigningFailed { address: String, reason: String },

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
    },

    /// Atomic Core finalization could not select enough unreserved funds for a
    /// POOLED build (more than one funding source offered).
    ///
    /// Separate from [`CoreInsufficientFunds`] because `available`/`required`
    /// describe the UNION of every offered source: attributing them to one
    /// account would misreport the figures and could name a source that
    /// contributed nothing — or that the wallet does not even have. FFI maps
    /// both variants to the same host-facing insufficient-funds code, so hosts
    /// classify a shortfall identically either way.
    ///
    /// [`CoreInsufficientFunds`]: Self::CoreInsufficientFunds
    #[error(
        "insufficient unreserved Core funds across the pooled funding sources \
         {sources:?}: available {available:?}, required {required:?}"
    )]
    CorePooledInsufficientFunds {
        sources: Vec<AccountTypePreference>,
        available: Option<u64>,
        required: Option<u64>,
    },

    /// Only coins that are not final yet would fund the Core build: `waiting`
    /// duffs of them are neither confirmed in a block nor InstantSend-locked.
    ///
    /// A build spends only final coins, so that a payment is never built on
    /// one the network may not have, the wallet's own change in the mempool
    /// included. Unlike [`CoreInsufficientFunds`] and
    /// [`CorePooledInsufficientFunds`], the same build can succeed once the
    /// waiting coins are final: the host tells the user to wait, not to add
    /// funds. Nothing was reserved, signed or sent.
    ///
    /// The wait has no bound this wallet enforces. A coin whose transaction
    /// the network dropped never becomes final, and the refusal then lasts
    /// until that transaction is resolved.
    ///
    /// [`CoreInsufficientFunds`]: Self::CoreInsufficientFunds
    /// [`CorePooledInsufficientFunds`]: Self::CorePooledInsufficientFunds
    #[error(
        "Core funds awaiting finality: {waiting} duffs of coins are neither confirmed nor \
         InstantSend-locked yet"
    )]
    CoreFundsAwaitingFinality { waiting: u64 },

    #[error("no spendable inputs available on {account_type} account {account_index}: {context}")]
    NoSpendableInputs {
        account_type: StandardAccountType,
        account_index: u32,
        context: String,
    },

    #[error("Asset lock proof waiting failed: {0}")]
    AssetLockProofWait(String),

    /// The caller supplied an outpoint that this wallet does not own/track.
    /// Kept distinct from proof-wait failures so FFI hosts can classify a
    /// stale or foreign recovery request without parsing text.
    #[error("Asset lock {0} is not tracked by this wallet")]
    AssetLockNotTracked(dashcore::OutPoint),

    /// A one-shot asset lock outpoint cannot be reused. This can come from a
    /// local `Consumed` tombstone or an unauthenticated Platform consumption
    /// report; callers must not infer completion of the requested operation
    /// from this signal alone.
    #[error("Asset lock {0} cannot be reused; Platform completion is unconfirmed")]
    AssetLockAlreadyConsumed(dashcore::OutPoint),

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
    },

    /// **RESERVED — the wallet never constructs this variant today.**
    ///
    /// It describes a tracked asset-lock transaction that spends an
    /// outpoint a **different, already-confirmed** transaction of this
    /// same wallet spent first, where that spender's block is proven to
    /// be on the FINALIZED chain. Such a lock is permanently dead: every
    /// peer rejects it as a double spend at the mempool boundary and
    /// therefore relays nothing, so no IS-lock and no ChainLock can ever
    /// be produced for it, and the only recovery is to discard the lock
    /// and build a new one from currently-unspent inputs.
    ///
    /// The missing piece is the finalized-ancestry proof. The wallet layer
    /// can see that a spender is confirmed, and it can see chainlock
    /// contexts and the applied chainlock height, but both of those are
    /// artifacts of a height-based promotion rather than evidence that the
    /// spender's block belongs to the branch the chainlock covers (the SPV
    /// chainlock manager counts a missing header as a passing block-hash
    /// check, so a chainlock landing on a replacement branch ahead of its
    /// headers promotes losing-branch records). Until the SPV layer
    /// exposes an ancestry predicate, no code path may raise this variant:
    /// the double-spend screen reports [`Self::AssetLockInputContested`]
    /// for every hit, chainlocked-looking spenders included.
    ///
    /// Kept in the enum — with its fields and its FFI code — so the
    /// reserved code stays stable for hosts across the change and for the
    /// future emitter. Hosts must read nothing into its absence: it is not
    /// a liveness signal, not a "not yet final" signal, and not a
    /// statement about any particular lock.
    ///
    /// `height` is the block height of the confirmed spender when the
    /// record carries block info. The variant carries no finality flag on
    /// purpose: finality IS the variant — a constructor cannot produce a
    /// terminal error that renders anything but chainlocked finality.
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
    },

    /// The tracked asset-lock transaction spends an outpoint a
    /// **different, already-confirmed** transaction of this same wallet
    /// spent first. This is the verdict the double-spend screen always
    /// emits on a hit — [`Self::AssetLockInputConflict`] has no emitter.
    ///
    /// The typical origin is a restored wallet: a rescan repopulates the
    /// UTXO set from chain data, an asset-lock build selects an input the
    /// restored view still believes is unspent, and the transaction that
    /// actually spent it — often one of the wallet's own earlier asset
    /// locks — has been confirmed for a long time.
    ///
    /// While the sibling stands, peers reject the lock as a double spend
    /// and an unbounded proof wait would hang (Core stopped sending BIP61
    /// `reject` by default in 0.17, so the drop is silent and looks
    /// exactly like a slow network). The resume still attempts recovery. If
    /// the transport is ready, the sighting bounds the proof wait and this is
    /// what that wait expired with. In the `Broadcast` arm, if readiness was
    /// missed and the send was rejected before dispatch, a still-standing
    /// conflict returns immediately after refreshing local finality, and the
    /// readiness-deferred retry owns the next proof wait. A `Broadcast`-status
    /// lock may also represent an earlier attempt that sent the transaction.
    ///
    /// The verdict is PROVISIONAL and carries NO licence to discard the
    /// tracked lock. Keep the lock and retry later. Note what a retry can
    /// and cannot do: a chainlock arriving over the sibling does NOT
    /// upgrade this to the terminal variant today, because the wallet
    /// cannot prove the sibling's block is on the finalized branch (see
    /// [`Self::AssetLockInputConflict`]). What a retry resolves is the
    /// other direction — a reorg drops the sibling and the resume proceeds
    /// normally.
    ///
    /// A conflict that persists across sessions still proves nothing about
    /// finalized ancestry: persistence is not finality, and the sighting
    /// can be a block record the load path restored from a previous
    /// session whose block was reorganized out while the wallet was
    /// offline. So repetition never licenses a discard either — only
    /// [`Self::AssetLockInputConflict`], or an independent
    /// finalized-ancestry proof, authorises dropping the tracked state.
    /// Discarding a lock whose sibling turns out to sit on a losing branch
    /// strands the credits of a lock a peer can still replay. No funds move
    /// while the lock is kept: both signed transactions are this wallet's
    /// own, so the value behind `input` lives on in `spent_by`.
    ///
    /// Raising this error is a definite verdict about the CONFLICT; NOT
    /// raising it proves nothing — see the detection helper in
    /// `wallet::asset_lock::sync::recovery` for why the scan is
    /// best-effort.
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
    },

    /// Asset-lock coin selection came up short, so a host (and ultimately the
    /// wallet UI) can render a precise shortfall instead of a stringly-typed
    /// "Insufficient funds" message.
    ///
    /// What `available` covers depends on the build's funding form. An
    /// exact-amount build funds from a POOLED source list — the default
    /// [`ASSET_LOCK_FUNDING_SOURCES`](crate::ASSET_LOCK_FUNDING_SOURCES)
    /// unions the BIP44 and BIP32 accounts with every DashPay
    /// contact-receiving account — so its shortfall describes that whole
    /// permitted union, not any single account (an explicit single-element
    /// source list narrows it back to one account). Only a *drain* build
    /// (whole-account funding) selects exactly one account, so only there
    /// does the figure name a single account's shortfall. CoinJoin funds
    /// exclusively through the drain form — it is never pooled (spending
    /// mixed outputs alongside transparent ones would link them), so the
    /// CoinJoin → shielded migration's shortfall is always the mixed
    /// account's own.
    ///
    /// Distinct from [`CoreInsufficientFunds`] / [`CorePooledInsufficientFunds`],
    /// which belong to the atomic Core-send selector rather than the asset-lock
    /// builder, and which carry `Option` amounts because a pooled send may not
    /// know them. The asset-lock builder always has concrete figures: the
    /// key-wallet shortfall errors carry their own, and the empty-candidate-set
    /// case is reported as `available: 0` against the requested target.
    ///
    /// On a *drain* build (whole-account funding, e.g. the CoinJoin → shielded
    /// migration) the requested target is the zero credit-output placeholder
    /// that key-wallet rewrites to `Σ inputs − fee`, so `required` reports the
    /// caller's drain floor instead: an empty account surfaces as
    /// `available: 0, required: <minimum_lock_duffs>` (the shielded flow
    /// installs the positive Type 18 pool-fee floor before building), and only
    /// a floor-less drain reports `required: 0`. The floor is additionally
    /// enforced downstream against the built payload once the lock value is
    /// known.
    ///
    /// [`CoreInsufficientFunds`]: Self::CoreInsufficientFunds
    /// [`CorePooledInsufficientFunds`]: Self::CorePooledInsufficientFunds
    #[error(
        "asset lock coin selection is short: available {available} duffs, \
         required {required} duffs"
    )]
    AssetLockInsufficientFunds { available: u64, required: u64 },

    /// A fixed-amount asset lock built with a fee ceiling
    /// (`AssetLockBuildAmount::ExactWithFeeCeiling`) would pay `fee_duffs`,
    /// above the `max_fee_duffs` the caller allowed. Nothing was sent: the
    /// build is abandoned before it is tracked or broadcast and its inputs
    /// are released. A host shows `fee_duffs` to the user and builds again
    /// with it as the ceiling once they accept it.
    #[error("asset lock fee {fee_duffs} duffs is above the approved {max_fee_duffs} duffs")]
    AssetLockFeeAboveCeiling { fee_duffs: u64, max_fee_duffs: u64 },

    /// Only coins that are not final yet would fund the asset lock: `waiting`
    /// duffs of them are neither confirmed nor InstantSend-locked. Unlike
    /// [`Self::AssetLockInsufficientFunds`], the build can succeed once they
    /// become final. Nothing was built for the wire.
    #[error("asset lock funds awaiting finality: {waiting} duffs of coins not final yet")]
    AssetLockFundsAwaitingFinality { waiting: u64 },

    /// An asset lock, whole-balance or of a fixed amount, needs more inputs
    /// than an asset lock may carry (`max_asset_lock_transaction_inputs`, 100:
    /// Dash Core relay policy, and Platform consensus for an instant proof).
    /// Nothing new was sent: a build refuses the lock before tracking it and
    /// releases its reservation, and a resume of a tracked `Built` /
    /// `Broadcast` row over the cap is refused instead of re-sent, leaving the
    /// row tracked and releasing nothing (an earlier attempt may still have
    /// reached peers).
    /// Reservations do not survive a restart, so after one the row's inputs
    /// are not held and may be spent elsewhere. Consolidating the coins
    /// lets a new lock fit. `resumed` tells the two apart: `false` for a
    /// fresh build that never left the wallet, `true` for a resumed tracked
    /// row an earlier attempt may have sent.
    #[error("Asset lock requires {count} inputs, exceeding the limit of {max}")]
    AssetLockTooManyInputs {
        count: usize,
        max: usize,
        resumed: bool,
    },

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
    },

    /// `source` ended a payment that had already dispatched funds: a Core
    /// asset lock it broadcast or resumed, a DPNS preorder, or seed batches
    /// it committed. The diagnostic stays `source`'s, and so does the FFI
    /// code on every path that reports it: the blanket conversion and the
    /// typed arms of the shielded funding mapper both read
    /// [`Self::dispatched_source`]. Only the payment class changes, so a
    /// refusal that followed the dispatch is never reported as `NotSent`.
    /// `held_lock` names the tracked, unconsumed asset lock the payment holds
    /// and goes on by resuming; `None` when nothing it can resume is known.
    #[error("{source}")]
    PaymentAlreadyDispatched {
        held_lock: Option<dashcore::OutPoint>,
        source: Box<PlatformWalletError>,
    },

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
    RefusedBeforeDispatch { source: Box<PlatformWalletError> },

    #[error("SDK error: {0}")]
    Sdk(#[from] dash_sdk::Error),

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
    },

    /// The contact requests with this identity came or went privately
    /// (protocol version 15): a `contactRequest` document to it, in reply or
    /// as a rotation, would publish the relationship, so it is sent privately.
    #[error(
        "the contact requests with {0} came or went privately; reply to or rotate with it privately"
    )]
    PrivateContactRequestNeedsPrivateReply(Identifier),

    /// A private contact request to this identity is being paid for, or was
    /// paid for and is not yet read back from DashPay's store, or a private
    /// payment the shielded store's journal keeps unresolved holds the pair:
    /// no other one is sent, privately or publicly, until the private sync
    /// reads it back or its payment provably never executes, as the store
    /// keeps every entry appended. Pending, not failed: it is not submitted
    /// again.
    #[error(
        "a private contact request to {0} is in flight or not yet read back from the store; sync \
         private contact requests to settle it"
    )]
    PrivateContactRequestPending(Identifier),

    /// A public contact request to this identity was broadcast and may have
    /// been delivered, and no proof settled its outcome yet: the wallet keeps
    /// its signed transition and sends no other contact request to the
    /// identity, public or private, until a proved read shows the request on
    /// Platform (it is then recorded as sent) or shows the transition can no
    /// longer write it. A public contact request sync settles it, broadcasting
    /// the same transition again while it may still execute and a public
    /// request to the identity would still go out. Unconfirmed, not failed:
    /// it is not submitted again.
    ///
    /// Also what a public send gets while another public request to the
    /// identity is being sent: that one's outcome is not known yet either,
    /// and nothing is signed for the second.
    #[error(
        "a public contact request to {0} is being sent or was broadcast, and its outcome is not \
         proved yet; sync contact requests to settle it"
    )]
    PublicContactRequestUnconfirmed(Identifier),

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
    PrivateContactStoreNotRead(Identifier),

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
    PrivateContactPaymentsNotRestored,

    /// A private contact request is paid for only with a persister that keeps
    /// its recovery marker durably
    /// (`PrivateContactRequestsPosition::private_payments_unresolved`), which
    /// it declares with
    /// [`PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART`](crate::changeset::PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART),
    /// the scan state and atomic changesets:
    /// without it, a process reopening the wallet, in a build without the
    /// `shielded` feature or before the shielded store is configured, could
    /// not tell that the payment may still execute, and would publish the
    /// pair publicly. Refused before anything is sealed or paid. A host
    /// persisting the private contact request scan state in changesets it
    /// commits whole declares both.
    #[error(
        "private contact requests are paid for only with a persister that keeps the private \
         contact request scan state; declare PRIVATE_CONTACT_REQUEST_SCAN_STATE and \
         ATOMIC_CHANGESETS"
    )]
    PrivateContactRecoveryUnsupported,

    /// No DPNS `domain` document exists for the requested name (exact
    /// normalized-label lookup came back empty). Distinct from
    /// [`Self::InvalidParameter`]: the input was well-formed, the name
    /// just isn't registered (or is hidden inside an unresolved contest —
    /// see [`Self::ContestedNameNotTradable`] for the pre-checked case).
    #[error("DPNS name not found: {name:?}")]
    DpnsNameNotFound { name: String },

    /// No decision proposal with this id exists on Platform, so there is
    /// nothing to edit. Distinct from [`Self::InvalidParameter`]: the id
    /// was well-formed, the read came back empty.
    #[error("decision proposal {proposal_id} not found")]
    DecisionProposalNotFound { proposal_id: Identifier },

    /// No data contract with this id exists on Platform. Distinct from
    /// [`Self::InvalidParameter`]: the id was well-formed, the read came
    /// back empty.
    #[error("data contract {contract_id} not found")]
    ContractNotFound { contract_id: Identifier },

    /// No document with this id exists on Platform under the named
    /// contract and document type, so there is nothing to act on.
    /// Distinct from [`Self::InvalidParameter`]: the id was well-formed,
    /// the read came back empty.
    #[error("document {document_id} of {document_type_name} on contract {contract_id} not found")]
    DocumentNotFound {
        contract_id: Identifier,
        document_type_name: String,
        document_id: Identifier,
    },

    /// The DPNS domain document carries no `$price` — it is not listed
    /// for sale. Raised by the wallet's pre-flight check and by the
    /// consensus downcast of `DocumentNotForSaleError` (DPP code 40108).
    #[error("document {document_id} is not for sale")]
    DocumentNotForSale { document_id: Identifier },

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
    },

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
    },

    /// The name is inside an active contested-name vote, so its domain
    /// document is not yet in the documents tree and cannot be listed,
    /// transferred, or purchased. Without this guard the network returns
    /// a bare `DocumentNotFoundError` (40101), which reads as "no such
    /// name" — this typed error says what is actually going on.
    /// `ends_at_ms == 0` means the vote's end time was unavailable.
    #[error(
        "DPNS name {label:?} is in an active contested-name vote \
         (ends at {ends_at_ms} ms) and cannot be traded until the contest resolves"
    )]
    ContestedNameNotTradable { label: String, ends_at_ms: u64 },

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
    },

    #[error("Address sync failed: {0}")]
    AddressSync(String),

    #[error("Address operation failed: {0}")]
    AddressOperation(String),

    /// The balance history could not read a page of Platform's balance
    /// changes at a consistent height: within the per-page retry bound,
    /// every answer for one page was proved below a height the read had
    /// already used, so it could hide a block (or a compacted range) the
    /// earlier pages relied on. No partial history is returned; retry later.
    ///
    /// Only replies the SDK fetched and proof-verified count toward it: every
    /// attempt got such a reply, and each was below the floor. An error from
    /// the SDK itself (its own stale-node rejection, a transport failure, a
    /// proof verification failure) is returned as that SDK error instead.
    #[error(
        "Balance history: all {attempts} attempts to read a page of address balance changes \
         were below the required height {required_height} (last reply proved at height \
         {proved_height}); retry later"
    )]
    BalanceHistoryInconsistentHeights {
        /// How many times the page was asked for.
        attempts: usize,
        /// The floor every reply had to reach.
        required_height: u64,
        /// The height the last reply was proved at.
        proved_height: u64,
    },

    /// A caller passed an argument this API cannot act on — as opposed to a
    /// lookup that found nothing. Kept distinct from [`WalletNotFound`] so a
    /// host is told to fix its input rather than that the wallet is missing;
    /// FFI maps it to the existing invalid-parameter code, which is what the
    /// FFI boundary already returns for the same class of rejection.
    ///
    /// [`WalletNotFound`]: Self::WalletNotFound
    #[error("Invalid parameter: {0}")]
    InvalidParameter(String),

    /// The SPV masternode list is not available or does not follow the chain
    /// yet (still syncing, or a list more than two blocks behind the header
    /// tip), so a
    /// masternode-list-dependent action (locating an entry, re-asserting its
    /// service values) cannot proceed. It clears once sync catches up. FFI
    /// maps it to the same masternode-list-unavailable code the locator
    /// already returns.
    #[error("the masternode list is not available yet")]
    MasternodeListUnavailable,

    #[error(
        "no selectable inputs: only funded addresses appear as destinations \
         (funded_outputs={funded_outputs:?}, sub_min_count={sub_min_count}, \
         sub_min_aggregate={sub_min_aggregate}, min_input_amount={min_input_amount}); \
         rotate to a fresh receive address, consolidate funds, or use \
         InputSelection::Explicit"
    )]
    OnlyOutputAddressesFunded {
        /// Funded addresses dropped by the input-equals-output filter.
        funded_outputs: Vec<PlatformAddress>,
        /// Number of additional addresses with a positive balance below
        /// `min_input_amount`. Preserved even though the output-collision
        /// signal is the typically-actionable fix, so a UI rotating to a
        /// fresh receive address has the dust breadcrumb on the next try.
        sub_min_count: usize,
        /// Aggregate of the sub-minimum balances counted in `sub_min_count`.
        sub_min_aggregate: Credits,
        /// Per-input minimum from the active platform version.
        min_input_amount: Credits,
    },

    // The `Display` text is surfaced verbatim to the user by the withdrawal
    // preflight (the FFI carries `e.to_string()` as the can't-fund reason), so
    // it is kept user-presentable: it explains the situation and the action
    // ("consolidate funds onto fewer addresses") without naming an internal
    // selection API. The numeric fields stay in the message as an actionable
    // breadcrumb.
    #[error(
        "Every funded address holds less than the per-input minimum of \
         {min_input_amount} credits ({sub_min_count} addresses totaling \
         {sub_min_aggregate} credits), so none can fund this operation on \
         its own. Consolidate funds onto fewer addresses, then try again."
    )]
    OnlyDustInputs {
        /// Number of addresses with a positive balance below `min_input_amount`.
        sub_min_count: usize,
        /// Aggregate of those sub-minimum balances.
        sub_min_aggregate: Credits,
        /// Per-input minimum from the active platform version.
        min_input_amount: Credits,
    },

    #[error(
        "change output amount {change_amount} is below the protocol per-output \
         minimum {min_output_amount}; raise the input sum or drop the change \
         address so the residual would exceed the minimum"
    )]
    ChangeBelowMinimumOutput {
        /// `Σ inputs − Σ user_outputs` — the residual that would have been
        /// routed to the change output.
        change_amount: Credits,
        /// Per-output minimum from the active platform version.
        min_output_amount: Credits,
    },

    #[error("input sum overflow: caller-supplied input balances exceed u64::MAX")]
    InputSumOverflow,

    // The `Display` text reaches the user through the withdrawal preflight,
    // like `OnlyDustInputs` above, so it says what to do and names no API.
    #[error(
        "Cannot withdraw {requested} credits: the amount must be between {min} \
         and {max} credits for this account at the chosen Core fee rate."
    )]
    WithdrawalAmountOutOfRange {
        /// The amount the caller asked to withdraw.
        requested: Credits,
        /// The smallest withdrawal the protocol version accepts at the
        /// chosen Core fee rate.
        min: Credits,
        /// The largest amount the account's addresses can withdraw in one
        /// transition, after the transition fee.
        max: Credits,
    },

    #[error("Platform address not found in wallet: {0}")]
    AddressNotFound(String),

    #[error("Key derivation failed: {0}")]
    KeyDerivation(String),

    /// An identity update would add a key the identity, as the network holds it, cannot
    /// take: a key id it already holds, or a key whose hash one of its keys already has.
    /// check_tx does not catch it, so Platform finds it only in a block, in validation or when
    /// the write fails, depending on the keys and the protocol version. The managed wallet
    /// refuses it here, before anything is signed, and sends nothing. A retry of the same update meets the
    /// same refusal: the host plans the addition again from the identity as it is now, which
    /// for the key a key exchange is written to is
    /// `IdentityWallet::key_exchange_key_slot` again.
    #[error(
        "identity {identity_id} already holds key ids {key_ids:?} or the same keys this update \
         adds; nothing was sent: plan the addition again from the identity as it is now"
    )]
    IdentityUpdateKeysAlreadyHeld {
        identity_id: Identifier,
        key_ids: Vec<KeyID>,
    },

    #[error("Wallet is locked — unlock it before performing this operation")]
    WalletLocked,

    #[error(
        "Signer does not bind to wallet {wallet_id}: it derives a different \
         BIP44 account-0 xpub (refusing to sign with the wrong seed)"
    )]
    /// The host signer derives a BIP44 account-0 extended public key that does
    /// not equal this wallet's persisted account xpub — the signer resolves a
    /// different seed than the one that owns the wallet (e.g. a mis-mapped
    /// Keychain slot). The operation is refused so a wrong seed can never sign
    /// for this wallet. Surfaced by [`crate::PlatformWallet::verify_seed_binds`].
    SeedMismatch {
        /// Hex of the wallet id whose binding check failed.
        wallet_id: String,
    },

    #[error(
        "Seed-binding check for wallet {wallet_id} did not answer within the \
         caller's deadline (refusing to derive through a provider that was \
         never checked)"
    )]
    /// The contact-crypto provider did not return the BIP44 account-0 xpub
    /// before the deadline the caller supplied — a stalled host Keychain /
    /// Keystore, or a budget already spent by the time the gated pass was
    /// reached. Distinct from [`Self::SeedMismatch`], which is a *proven*
    /// wrong seed: this one proves nothing either way, which is why it is
    /// refused just as firmly. The check derives nothing and commits nothing,
    /// so the queue survives for the next signer-present pass.
    SeedBindingUnanswered {
        /// Hex of the wallet id whose binding could not be established.
        wallet_id: String,
    },

    #[error(
        "Contact-request sync reached none of the wallet's {identities} identities \
         (Platform unreachable) — the pass did not complete"
    )]
    /// A contact-request pass had identities to fetch for and could not read a
    /// single one of them. Distinct from an empty success, which means
    /// "Platform answered, and there is nothing new": this one means we do not
    /// know, so the caller must not record the pass as completed.
    ///
    /// The sweep's per-identity log-and-continue collapsed the two, so a DAPI
    /// outage returned `Ok(vec![])` and a startup sequence recorded a
    /// successful contact sync — then reported `Ready`, promising that every
    /// contact's DIP-15 addresses existed before Core SPV started.
    ContactSyncUnreachable {
        /// Identities the pass tried, and failed, to fetch for.
        identities: usize,
    },

    #[error("SPV is already running — stop it before starting again")]
    SpvAlreadyRunning,

    #[error("No wallets configured — add a wallet before starting SPV")]
    NoWalletsConfigured,

    #[error("SPV error: {0}")]
    SpvError(String),

    /// dash-spv holds the quorum but has not verified it (status `Unknown` or
    /// `Skipped`), so its key must not verify Platform proofs yet. Usually
    /// transient: the status settles once the lists the check needs arrive.
    /// Distinct from a missing quorum, which is [`Self::SpvError`]. See
    /// [`Self::quorum_lookup_context_error`] for the SDK error class.
    #[error(
        "quorum {quorum_type}:{} is not verified by SPV yet ({status})",
        hex::encode(quorum_hash)
    )]
    QuorumNotVerified {
        /// The LLMQ type the lookup asked for.
        quorum_type: u32,
        /// The quorum hash as Platform names it.
        quorum_hash: [u8; 32],
        /// dash-spv's verification status for the quorum. Never `Verified`
        /// or `Invalid`.
        status: LLMQEntryVerificationStatus,
    },

    /// SPV startup or teardown panicked and may have left background work
    /// running. Not retryable: restart the process.
    /// FFI mirror: `PlatformWalletFFIResultCode::ErrorSpvProcessRestartRequired`.
    #[error(
        "SPV startup or teardown panicked and may have left background work \
         running; restart the process before using SPV again: {0}"
    )]
    SpvProcessRestartRequired(String),

    #[error("Token operation failed: {0}")]
    TokenError(String),

    /// A token state transition failed inside the SDK. Unlike
    /// [`Self::TokenError`] it keeps the `dash_sdk::Error` instead of
    /// rendering it, so a consensus rejection stays reachable through
    /// [`Self::consensus_error`] and the FFI boundary can hand hosts its
    /// numeric code rather than leaving them to match the message. The
    /// `Display` text is what `TokenError` rendered for the same failure.
    /// Build it with [`Self::token_operation_failed`].
    #[error("Token operation failed: Token {operation} failed: {source}")]
    TokenOperationFailed {
        /// The operation as it reads in the message: `claim`, `mint`, …
        operation: &'static str,
        #[source]
        source: dash_sdk::Error,
    },

    #[error("Timed out waiting for finality proof for outpoint {0}")]
    /// IS-lock did not propagate within `wait_for_proof`'s deadline.
    /// Carries the outpoint (not just the txid) so the caller can
    /// drive the IS→CL upgrade flow without re-walking the
    /// tracked-asset-lock map by `(funding_type, identity_index)` —
    /// which is BTreeMap-order, non-deterministic when multiple
    /// unproven locks share that key.
    FinalityTimeout(dashcore::OutPoint),

    #[error("Asset lock proof expired (IS proof too old, CL not yet available): {0}")]
    AssetLockExpired(String),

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
    },

    // --- Shielded pool errors (feature-gated) ---
    #[error("No unspent shielded notes available")]
    ShieldedNoUnspentNotes,

    #[error("Insufficient shielded balance: available {available}, required {required}")]
    ShieldedInsufficientBalance { available: u64, required: u64 },

    /// A spend run against a `ShieldedSpendPlan` selected different notes, or a
    /// different fee, than the plan: the wallet's notes changed since it was made (a sync
    /// added or spent one, or another spend reserved one), or the spend is priced at another
    /// protocol version than the plan. Nothing is built or broadcast and no note stays
    /// reserved; plan again and confirm the new fee. `fresh_selection` is the selection the
    /// notes make now, only when the spend actually ran one; `None` when it has none to quote:
    /// the notes no longer make any selection, or the protocol version or the fee moved, which
    /// a new plan prices from a selection of its own.
    #[error("{}", describe_plan_change(.fresh_selection.as_ref()))]
    ShieldedPlanChanged {
        fresh_selection: Option<ShieldedFreshSelection>,
    },

    /// The notes cover the spend only with more notes than one shielded transition can spend
    /// (`max_shielded_actions_per_transition`). Refused before any note was reserved or anything
    /// built; a smaller amount, or merging notes first, fits.
    #[error("Shielded spend needs {needed} notes, more than the {max} one transition can spend")]
    ShieldedSpendTooManyNotes { needed: usize, max: usize },

    /// A shielded withdrawal's amount (the reserve for Core) is below the protocol minimum for
    /// its Core fee rate or above the maximum. Refused before any note was reserved or anything
    /// built; consensus would reject it after the proof.
    #[error("Shielded withdrawal amount {amount} is outside the allowed range {min} to {max}")]
    ShieldedWithdrawalAmountOutOfRange { amount: u64, min: u64, max: u64 },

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
    NetworkProtocolVersionUnsupported { network: u32, latest_supported: u32 },

    /// The keys of an identity create, which the network admits at its protocol version, need
    /// a newer protocol version than the one this SDK builds the transition at
    /// (`sdk_version`): an SDK pinned below the version that brought one of their key types.
    /// The SDK would refuse to build the create once the identity is funded, so it is refused
    /// before anything is funded or sent. The keys are not swapped for a set the SDK can
    /// build, which the network may refuse. A retry does not lift it: only raising or removing
    /// the SDK's version pin does.
    #[error(
        "The network runs protocol version {network_version} and admits these identity keys, \
         but they need protocol version {active_from} and this SDK builds at protocol version \
         {sdk_version}; nothing was sent: raise or remove the SDK's version pin"
    )]
    IdentityKeysNeedNewerSdkVersion {
        sdk_version: u32,
        network_version: u32,
        active_from: u32,
    },

    /// The keys of a new identity include the classical DashPay pair (`key_ids`): an
    /// `ECDSA_SECP256K1` ENCRYPTION or DECRYPTION key bound to DashPay's `contactRequest`
    /// documents, which a new identity no longer registers where the network has the key
    /// exchange contract (from protocol version 16). There its DashPay contacts are key
    /// exchanges. Platform still admits the pair; the wallet refuses it, before anything is
    /// funded or sent, on every way it creates an identity. A retry of the same keys meets the
    /// same refusal: the host registers the identity without them. An identity that already
    /// holds the pair keeps it, and an identity update is not checked.
    #[error(
        "A new identity no longer registers the classical DashPay keys {key_ids:?} (secp256k1 \
         ENCRYPTION or DECRYPTION keys bound to DashPay's contactRequest) on a network with key \
         exchanges (protocol version {network_version}); nothing was sent: register the \
         identity without them"
    )]
    NewIdentityClassicalDashPayKeys {
        key_ids: Vec<KeyID>,
        network_version: u32,
    },

    /// An asset-lock-funded identity registration would lock less than its keys need: the
    /// wallet's estimate of the credits the identity create, submitted with its user fee
    /// increase, takes from the lock (`IdentityCreateTransition::estimated_funding_for_keys` at
    /// the network's protocol version), in duffs, rounded up.
    ///
    /// For a new lock, refused before the lock was built or funded; nothing was sent, and the
    /// host registers again with at least the minimum. For a resumed lock the resume would relay
    /// with no finality proof (`Built` or `Broadcast`; `funding_duffs` is its recorded amount),
    /// refused before that relay: the call withheld it, the lock stays tracked and is named as
    /// held, an earlier send of it may still confirm, and the host registers keys it covers, or
    /// leaves it. A lock with its proof is never refused for its amount.
    #[error(
        "An identity registering these keys needs a lock of at least {minimum_duffs} duffs; a \
         lock of {funding_duffs} duffs was refused, and nothing was sent"
    )]
    IdentityFundingBelowMinimum {
        funding_duffs: u64,
        minimum_duffs: u64,
    },

    /// The keys of a new identity were being stored by the host when their wallet was removed,
    /// or re-created under its id, after the handle they came through was taken. No key was
    /// handed to the host after that; one handed to it before stays where the host put it.
    #[error(
        "wallet {0} was removed or re-created while the new identity's keys were being stored; \
         no further key was stored"
    )]
    WalletRemovedBeforeKeysStored(String),

    /// A Platform Payment-account shield cannot be represented from the
    /// wallet's deterministic address-input set at the requested amount.
    /// Distinct from [`ShieldedInsufficientBalance`](Self::ShieldedInsufficientBalance),
    /// which refers exclusively to private note selection.
    #[error("Platform shield capacity exceeded: available {available}, required {required}")]
    PlatformShieldCapacityExceeded { available: u64, required: u64 },

    #[error("Shielded build error: {0}")]
    ShieldedBuildError(String),

    /// A shielded transition (a shield from Platform addresses, or a spend
    /// that consumes notes) never left the wallet: its broadcast was refused
    /// before anything was sent. It can never execute, so a spend's notes are
    /// released, its saved record retired, and the caller may retry. Once a
    /// dispatch may have reached a node the outcome is
    /// [`Self::ShieldedSpendUnconfirmed`] (or
    /// [`Self::ShieldedBroadcastUnconfirmed`]) instead.
    #[error("Shielded broadcast failed: {0}")]
    ShieldedBroadcastFailed(String),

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
    ShieldedBroadcastMaybeDelivered(String),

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
    },

    /// The shielded identity create (Type 20) did not create its identity and can never execute,
    /// as proven reads show: every nullifier it spends is spent at or before
    /// `consumed_by_height`, and the identity `identity_id` is absent at a height at or above it.
    /// The notes stay reserved and the create's recovery record is kept, as for an unconfirmed
    /// create, until a scan sees the notes spent. The error describes what the reads proved, not
    /// what history shows: the activity row stays as for an unconfirmed create, and a scan may
    /// confirm it from the outputs the paid failure path appends. Nothing is to be re-submitted.
    ///
    /// The reads show that the inputs are taken, not what took them. One possible cause is
    /// Platform's paid failure path for this transition (a key-state check failing in the block),
    /// which credits the denomination minus a penalty to the transition's
    /// `send_to_address_on_creation_failure`; another, for a create of two or more notes, is the
    /// same notes spent by another transition (another device holding this wallet's keys), which
    /// credits nothing there. This error does not say which. A single-note create also carries
    /// the nullifier of the dummy action that pads it, which no other transition spends, so such a
    /// spend leaves it unconfirmed ([`Self::ShieldedBroadcastUnconfirmed`]). `reason` carries the result-wait failure that led to the reads,
    /// for diagnostics; it is not part of the proof.
    #[error(
        "Shielded identity create {identity_id} did not create its identity and can no longer \
         execute: every nullifier it carries is spent (by height {consumed_by_height}) and the identity does not \
         exist: {reason}"
    )]
    ShieldedIdentityCreateInputsConsumed {
        identity_id: Identifier,
        consumed_by_height: u64,
        reason: String,
    },

    /// A previous identity-funded shield is unresolved. This new call did not
    /// build or broadcast a transaction; wait for the original payment's sync.
    #[error("Identity {} has an unresolved shielded debit; this request was not started. Wait for shielded sync", hex::encode(identity_id))]
    ShieldedIdentityDebitPending { identity_id: [u8; 32] },

    /// A shielded tip was refused before anything was built or sent: another
    /// tip from this wallet is being sent, or an earlier shielded payment to
    /// the same recipient may still execute. This call sent nothing.
    ///
    /// It says nothing about the earlier payment, which may be this same tip
    /// requested twice and may pay the recipient. A shielded sync resolves
    /// it either way: seen executed, or proven unable to execute. The
    /// refusal ending is therefore not a reason to send the tip again. Send
    /// it again only once the earlier payment is known to have failed (its
    /// shielded activity entry reads failed, not confirmed). A send returns
    /// no id for that entry, and look-alike entries can have other outcomes:
    /// when the exact attempt cannot be identified, its outcome is unknown
    /// and the tip is not sent again.
    #[error(
        "Another shielded tip is being sent, or an earlier shielded payment to this recipient \
         is unresolved; this tip was not sent. Wait for shielded sync, then check whether the \
         earlier payment was made before sending again"
    )]
    ShieldedTipPending,

    /// A shielded balance could not be read now. Either a bounded read did
    /// not finish within its wait (the wallet's state or its shielded store
    /// was held, by a scan for instance), or a shielded Clear was admitted
    /// and had not finished, so the ledger read may be the one it wipes.
    /// Which is not told. Nothing failed and nothing changed: the caller
    /// keeps the state it last read and reads again later.
    #[error(
        "The shielded balance could not be read now: the wallet was busy; nothing was read. \
         Read it again later"
    )]
    ShieldedBalanceBusy,

    /// A stored state could not be loaded into the running wallet now: its
    /// platform address state was in use, by a balance sync pass for
    /// instance, which holds it for as long as it talks to the network.
    /// The load did not wait for it. Nothing was read into the wallet and
    /// nothing changed: the caller loads again later.
    ///
    /// Returned by
    /// [`PlatformWallet::load_and_apply_persisted`](crate::wallet::PlatformWallet::load_and_apply_persisted).
    #[error(
        "The stored platform address state could not be loaded now: the wallet's platform \
         address state was in use, by a balance sync for instance; nothing was loaded. Load \
         it again later"
    )]
    PlatformAddressStateBusy,

    /// A shielded tip was reviewed or sent for a username the caller expects
    /// to belong to `expected` (a saved contact's identity), and the name
    /// resolves to `resolved` instead: the name moved to another identity.
    /// Nothing was sent. The user picks the recipient again; a tip to the
    /// name's new owner is started from the name, not from the contact.
    #[error(
        "This username now belongs to identity {resolved}, not to the expected identity \
         {expected}; this tip was not sent"
    )]
    ShieldedTipRecipientMismatch {
        /// The identity the caller expected the name to belong to.
        expected: Identifier,
        /// The identity the name resolves to.
        resolved: Identifier,
    },

    /// Durable recovery data cannot safely identify or reconstruct a payment.
    #[error("shielded recovery record is damaged (account {account_index:?}): {reason}; restore a known-good backup or inspect recovery records before explicitly accepting an unknown payment outcome")]
    ShieldedRecoveryCorrupted {
        account_index: Option<u32>,
        reason: String,
    },

    /// An unresolved payment still needs compatible account viewing keys.
    #[error("shielded account {account_index} is required for payment recovery: {reason}; restore its original viewing keys or inspect the unresolved payment before choosing recovery")]
    ShieldedRecoveryKeysRequired { account_index: u32, reason: String },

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
    ///
    /// The identity-create sibling is [`Self::ShieldedBroadcastUnconfirmed`], which additionally
    /// carries the derived identity id so the caller can hold the registration slot.
    #[error(
        "Shielded {operation} was submitted but its execution result could not be \
         confirmed; it may already be executed on chain — do not re-submit \
         (a sync can confirm it, but not seeing it yet does not prove it failed): {reason}"
    )]
    ShieldedSpendUnconfirmed {
        operation: &'static str,
        reason: String,
    },

    /// A shielded spend (`operation` names it: an identity top-up, a private document create)
    /// did not execute and never can, on proof the wallet already held when the spend's result
    /// arrived: the note scan read another transition's action spending one of its notes (a
    /// second device restored from the same seed), or its anchor was proven pruned. These spends
    /// get their result as a snapshot of the state they affect, which shows their nullifiers
    /// spent and not which transition spent them, so such a result does not say the spend
    /// executed. Nothing was paid and the spend's activity row reads failed. The notes it
    /// selected are marked spent, as the snapshot proves each of them spent on chain.
    ///
    /// Unlike [`Self::ShieldedSpendUnconfirmed`], this spend cannot execute later, so a new
    /// attempt cannot pay twice. Whether a new attempt is admitted is a separate matter: a
    /// private contact request keeps its pair held after this error, as for any payment that
    /// left the wallet, and a new request to the same contact is refused with
    /// [`Self::PrivateContactRequestPending`] until the hold is released.
    #[error(
        "Shielded {operation} did not execute: another transaction spent one of its notes \
         first, or it expired before it was included. Nothing was paid"
    )]
    ShieldedSpendNotExecuted { operation: &'static str },

    /// A masternode (evonode) identity credit withdrawal was broadcast and
    /// accepted, or may have been delivered, but its execution result could
    /// not be confirmed (a broadcast attempt that failed in transport, an
    /// endpoint's refusal or consensus verdict, which no proof backs, a
    /// result-proof fetch/verify failure or a timeout). The claim may already
    /// have executed, or may still execute, and the SDK's identity-nonce
    /// cache was bumped for it, so
    /// re-submitting could execute a SECOND withdrawal with the next nonce.
    /// Callers must NOT retry until they have re-read the identity's
    /// claimable balance (and the payout) and reconciled the outcome.
    /// `reason` carries the underlying SDK error for diagnostics.
    ///
    /// Shielded sibling: [`Self::ShieldedSpendUnconfirmed`]; core sibling:
    /// [`Self::TransactionBroadcastUnconfirmed`].
    #[error(
        "Masternode withdrawal of {amount_credits} credits from identity {identity_id} was \
         broadcast but its result could not be confirmed; it may already have executed — do \
         not re-submit until the claimable balance has been re-read: {reason}"
    )]
    MasternodeWithdrawalUnconfirmed {
        identity_id: Identifier,
        amount_credits: u64,
        reason: String,
    },

    #[error("Shielded sync failed: {0}")]
    ShieldedSyncFailed(String),

    /// A background sync pass did not drain within its quiesce budget, so
    /// the operation that required a "no more persister stores" barrier
    /// (manager shutdown, `clear_shielded`, a sync-state reset) aborted
    /// fail-closed. The wedged pass may still fire persistence / event
    /// callbacks; the host must keep its callback context alive and must
    /// not commit any wipe it was about to pair with this call.
    /// Also returned by SPV start, stop and storage clear while an SPV
    /// teardown is still running: stop SPV again. And by a platform address
    /// sync-state reset that found a wallet being registered under an id it
    /// was to reset, with no handle published to reset it through yet. In
    /// that case, unlike the others, part of the work was done: the wallets
    /// the reset could reach are reset in memory, and in their store where
    /// the backend implements the reset, and that one is not. The host still
    /// must not commit its paired wipe, and resets again once the
    /// registration has finished.
    /// FFI mirror: `PlatformWalletFFIResultCode::ErrorShutdownIncomplete`.
    #[error("Background sync did not quiesce: {0}")]
    ShutdownIncomplete(String),

    #[error("Shielded commitment tree update failed: {0}")]
    ShieldedTreeUpdateFailed(String),

    #[error("Shielded store error: {0}")]
    ShieldedStoreError(String),

    /// No checkpoint of the local commitment tree covers a note selected for a
    /// shielded spend yet: the note's position was appended after the latest
    /// checkpoint (a sync pass that appended and stopped before checkpointing).
    /// A token pool spend (token transfer or unshield) raises it for a note
    /// past the leaves its pool's scan kept; a token pool tree that does not
    /// build from those leaves is [`Self::ShieldedStoreError`].
    ///
    /// Raised while the spend is assembled, **before** any proof is built or
    /// anything is broadcast; the caller's generic error path releases the
    /// note reservations, so nothing left the wallet. **Retryable**: for a
    /// credit pool note, the next shielded sync checkpoints the tree at its
    /// size. For a token pool note, a sync gets past it only when its scan
    /// reads the missing positions: the scan resumes from the lowest account
    /// watermark rounded down to a chunk boundary, so a gap in the kept leaves
    /// before that point stays until a scan starts at or before it (a Clear
    /// restarts the scan from position 0). Only these cases: a store
    /// that cannot produce the path (unreadable, poisoned, a position the tree
    /// does not hold, or a covered position the tree cannot witness) is [`Self::ShieldedStoreError`],
    /// which no sync repairs. FFI mirror:
    /// `PlatformWalletFFIResultCode::ErrorShieldedMerkleWitnessUnavailable`,
    /// whose message is this Display alone (no code 19 prefix), so every text
    /// it carries says how to get past the refusal.
    #[error("Shielded Merkle witness unavailable: {0}")]
    ShieldedMerkleWitnessUnavailable(String),

    /// No Platform-recorded anchor covers the notes selected for a shielded
    /// spend, so the wallet cannot build a proof Platform will accept.
    ///
    /// Platform records one commitment-tree anchor per block, but an
    /// index-chunk sync routinely leaves the wallet's tree mid-block, so the
    /// current (depth-0) root is frequently a value Platform never recorded.
    /// This variant is **retryable**: it is returned *before* any broadcast,
    /// the note reservations are released by the caller's generic error path,
    /// and the next shielded sync advances the tree onto a recorded boundary.
    /// `0` carries a human-readable reason.
    #[error("Shielded spend cannot use a Platform-recorded anchor: {0}")]
    ShieldedNoRecordedAnchor(String),

    #[error("Shielded key derivation failed: {0}")]
    ShieldedKeyDerivation(String),

    #[error("Shielded sub-wallet not bound: call bind_shielded first")]
    ShieldedNotBound,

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
    },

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
    },

    /// The token has no shielded pool (`hasShieldedPool` is off in its
    /// configuration, which is fixed at creation), so nothing can be bought
    /// into or moved through one. Refused before anything was reserved.
    #[error("Token {token_id} has no shielded pool")]
    TokenShieldedPoolDisabled { token_id: Identifier },

    /// The token's configuration could not be read: its contract did not
    /// fetch or verify, is not on Platform, or has no token at the position.
    /// Unlike [`Self::TokenShieldedPoolDisabled`] this says nothing about the
    /// token, and a retry may succeed. Refused before anything was reserved.
    #[error("Configuration of token {token_id} could not be read: {reason}")]
    TokenConfigurationUnavailable {
        token_id: Identifier,
        reason: String,
    },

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
    },

    /// The token's configuration does not let the identity burn from the
    /// token's shielded pool by itself: its manual burning rule names someone
    /// else, a group or no one. Read from the token's verified configuration
    /// with the protocol's own rule, so the identity is not charged for a
    /// burn Platform would refuse. Refused before anything was reserved or
    /// proved.
    #[error(
        "Identity {identity_id} cannot burn token {token_id} from its shielded pool: {reason}"
    )]
    TokenBurnFromPoolNotPermitted {
        token_id: Identifier,
        identity_id: Identifier,
        reason: &'static str,
    },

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
    },

    /// A token shielded pool cannot be unwatched while a spend that has not
    /// settled holds some of the wallet's notes there: forgetting them would
    /// offer them to another spend once the pool is watched again.
    #[error(
        "Token {token_id}'s shielded pool holds notes of a spend that has not settled; unwatch \
         it once the spend settles"
    )]
    TokenShieldedPoolSpendPending { token_id: Identifier },

    /// A shielded Clear was refused because a shielded operation is admitted
    /// on the coordinator: a bind, an account being added, a payment from a
    /// shielded pool (a credit pool spend, a token pool transfer, unshield or
    /// purchase, the payment for a private contact request or a private
    /// document), a DashPay profile write or a tip address preparation, from
    /// its first step to its result, or another Clear.
    /// Clear does not wait for it. It returned at once and changed nothing:
    /// the sync loop keeps running, and no registration, note, watermark or
    /// tree leaf was touched, so the host must not wipe its own rows.
    /// Retryable: Clear goes through once the operation has finished.
    /// FFI mirror: `PlatformWalletFFIResultCode::ErrorShieldedOperationInProgress`.
    #[error("A shielded operation is in progress; clear the shielded state once it has finished")]
    ShieldedOperationInProgress,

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
    MasternodeVotingKeyNotInWallet { voting_key_hash: [u8; 20] },

    /// A key exchange was not written: the shielded account that would pay
    /// for it (`account`) has no currently spendable notes in its local
    /// ledger, as of a note scan completed in this process (not as of the
    /// chain's tip). Pending spends may have reserved its unspent notes. An
    /// account that shows none before such a scan gives
    /// [`Self::KeyExchangeShieldedBalanceNotKnown`] instead. Raised before
    /// anything is sealed, signed or sent, so nothing left the wallet. Not
    /// retryable as it is: wait for pending spends to settle, or shield
    /// funds into the account, before trying again.
    #[error(
        "Shielded account {account} has no spendable notes to pay for a key exchange; nothing \
         was signed or sent"
    )]
    KeyExchangeNoShieldedFunds { account: u32 },

    /// The secret the wallet keeps for a key exchange did not open under its wrapping key, and
    /// the exchange's entry, read again at `bucket` and `position` and opened with the seed,
    /// did not reopen to that exchange. The exchange is kept as it is and named by where its
    /// entry is, never by its id. Raised before anything is sealed, signed or sent. Not
    /// retryable as it is.
    #[error(
        "The key exchange of identity {owner_id} at position {position} of bucket {bucket} \
         could not be opened again; nothing was signed or sent"
    )]
    KeyExchangeSecretNotReopened {
        owner_id: Identifier,
        bucket: u8,
        position: u64,
    },

    /// The secret the wallet keeps for a key exchange did not open under its wrapping key, and
    /// its entry cannot be read again yet: the node serving the page at `bucket` and `position`
    /// is behind `block_height`, the block that appended it (`proved_at_height` is `None`), or
    /// the owner's identity, read for the key the exchange was written to, is proved only at
    /// `proved_at_height`, below that block. Nothing is judged: the exchange is kept as it is
    /// and named by where its entry is, never by its id. Raised before anything is sealed,
    /// signed or sent. Retryable: the same call opens it once the node serving it has the
    /// block.
    #[error(
        "The key exchange of identity {owner_id} at position {position} of bucket {bucket} cannot \
         be read again yet: the node is behind its block {block_height}; nothing was signed or \
         sent"
    )]
    KeyExchangeSecretNotYetReopened {
        owner_id: Identifier,
        bucket: u8,
        position: u64,
        block_height: u64,
        proved_at_height: Option<u64>,
    },

    /// A key exchange was not written: `identity`, the wallet's identity that
    /// would write it, holds no `ML_DSA_65_ECDSA_P384` key that signs
    /// exchanges, as the network proves it (or is proved not to exist).
    /// Raised before anything is sealed or sent. Not retryable as it is: add
    /// the key with an identity update first
    /// (`IdentityWallet::key_exchange_key_slot`). An identity that holds such
    /// a key the wallet's seed does not derive is
    /// [`Self::KeyExchangeSigningKeyNotHeld`].
    #[error(
        "Identity {identity} holds no key that signs a key exchange; nothing was signed or sent"
    )]
    KeyExchangeSigningKeyMissing { identity: Identifier },

    /// A key exchange was not written: `recipient` is proved to exist and to
    /// hold no key an exchange can be written to, every key of it read at one
    /// block. Final at that block: nobody can write to it until it adds one.
    /// Raised before anything is sealed or sent.
    #[error(
        "Identity {recipient} holds no key a key exchange can be written to; nothing was signed \
         or sent"
    )]
    KeyExchangeRecipientKeyMissing { recipient: Identifier },

    /// A key exchange was not written: `recipient` is proved not to exist.
    /// Raised before anything is sealed or sent.
    #[error("Identity {recipient} does not exist; no key exchange was signed or sent")]
    KeyExchangeRecipientNotFound { recipient: Identifier },

    /// A key exchange was not written: the read of `recipient`'s keys found no
    /// key to write to and does not prove there is none. It read `keys_read`
    /// keys and stopped at the wallet's bound with keys left unread
    /// (`more_keys`), or its pages were of different blocks. Never a verdict on
    /// the recipient. Raised before anything is sealed or sent. Retryable when
    /// every key was read: pages of different blocks may read at one block the
    /// next time.
    #[error(
        "The keys of identity {recipient} could not be settled ({keys_read} read); no key \
         exchange was signed or sent"
    )]
    KeyExchangeRecipientKeysUnsettled {
        recipient: Identifier,
        keys_read: u64,
        more_keys: bool,
    },

    /// A key exchange was not written: `identity`, the writer or the
    /// recipient, was proved at `proved_at_height`, a block too old to write
    /// an exchange from. Its block time is further from the device clock than
    /// the wallet allows, or it is before the block of an exchange the wallet
    /// keeps with that identity, whose keys it was read to judge. A key
    /// changed since would make an exchange its readers refuse, or hide one
    /// the pair already has. The node is behind, or the device clock is wrong.
    /// Raised before anything is paid or sent, possibly once the entry is
    /// signed and sealed: the proofs are checked again then. Retryable.
    #[error(
        "Identity {identity} was proved at height {proved_at_height}: proof not fresh enough to \
         write a key exchange from; nothing was sent"
    )]
    KeyExchangeProofStale {
        identity: Identifier,
        proved_at_height: u64,
    },

    /// A key exchange was not written: it would be from an identity to
    /// itself. Raised before anything is read, sealed or sent.
    #[error("A key exchange is between two identities; nothing was signed or sent")]
    KeyExchangeSameIdentity,

    /// A key exchange was not written: an earlier one between the same two
    /// identities, written by either when the wallet holds both, was paid for
    /// and its payment is unconfirmed, so it may still be appended. Nothing
    /// was sealed or sent by this call. Not retryable until that payment
    /// settles, which the wallet's shielded sync does (it proves the spend
    /// executed or never can). `IdentityWallet::sync_key_exchanges` then reads
    /// the exchange, if it was appended.
    #[error(
        "A key exchange with {recipient} is already paid for and unconfirmed; no second one \
         was signed or sent"
    )]
    KeyExchangePending { recipient: Identifier },

    /// A key exchange was not written: the wallet already keeps one with
    /// `counterparty`, written by either of the two, whose recipient still
    /// holds the key it was written to as one an exchange can be written to
    /// (`IdentityWallet::find_key_exchange`). Use it. Raised before anything
    /// is sealed or sent.
    #[error(
        "A key exchange with {counterparty} is already established; no second one was signed or \
         sent"
    )]
    KeyExchangeAlreadyEstablished { counterparty: Identifier },

    /// A key exchange was not written: the wallet's reading of its key
    /// exchange buckets is not at their end, so it cannot rule out that an
    /// exchange the two identities already have is among what it has not read.
    /// `entries_left` entries of the writer's buckets were left for a later
    /// sync or were counted, proved, and not yet served as a page. It is 0
    /// when the counts themselves were proved too long ago, or before the
    /// block the wallet's last key exchange payment settled in, and when the
    /// writer was removed and loaded again while the send read for it (its
    /// new record of the exchanges has not read them yet). Raised before
    /// anything is sealed or sent. Retryable.
    #[error(
        "The key exchange buckets are not read to their end ({entries_left} entries left); no \
         key exchange was signed or sent"
    )]
    KeyExchangeScanBehind { entries_left: u64 },

    /// A key exchange was not written: preparing, signing or sealing it
    /// failed in the wallet, or the sealed entry did not give its secret back
    /// to the signer that sealed its recovery block. Raised before anything is
    /// paid or sent.
    #[error("The key exchange could not be sealed: {0}; nothing was sent")]
    KeyExchangeNotSealed(String),

    /// A key exchange was not written: `identity`, the wallet's identity that
    /// would write it, holds a key that signs exchanges, and the wallet's seed
    /// derives none of them: they were registered from another source. Raised
    /// before anything is sealed or sent. `IdentityWallet::key_exchange_key_slot`
    /// gives no slot for such an identity, since it holds a signing key. Not
    /// retryable as it is: sign from the wallet that holds the key, or disable
    /// it with an identity update, after which a slot is given for one this
    /// wallet derives.
    #[error(
        "Identity {identity} holds a key that signs a key exchange, and this wallet's seed does \
         not derive it; nothing was signed or sent"
    )]
    KeyExchangeSigningKeyNotHeld { identity: Identifier },

    /// A key exchange was not written: the shielded account that would pay
    /// for it (`account`) shows no spendable notes, and no shielded scan has
    /// completed since this process started, so the wallet cannot say the
    /// account is empty. Its notes may not be read yet (a wallet restored
    /// from its seed), or may have arrived while the wallet was closed.
    /// Raised before anything is sealed, signed or sent. Retryable: run the
    /// shielded sync, then call again. Once a scan has completed the same
    /// account gives [`Self::KeyExchangeNoShieldedFunds`] when it is empty.
    #[error(
        "Shielded account {account} shows no notes and has not been scanned since the wallet \
         started; run the shielded sync and try again; nothing was signed or sent"
    )]
    KeyExchangeShieldedBalanceNotKnown { account: u32 },
}

/// The SDK's invitation errors map onto the variants the wallet used before
/// the invitation codec and claim moved into `dash-sdk`, so hosts see the same
/// error codes and messages.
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
            // The preflight found the identity before anything was signed:
            // proven before the dispatch. One found after Platform refused
            // the submitted claim keeps the variant's own class.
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

/// What the SDK refuses to seal as an entry of a private document type
/// ([`PrivateDocumentSealError::is_refused_request`]: the type, a key or the
/// properties asked for) is the caller's
/// [`PlatformWalletError::InvalidParameter`]; a signer holding another key
/// than the sender key, or an envelope that did not seal a checked request,
/// is the provider's [`PlatformWalletError::InvalidIdentityData`].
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
    ///
    /// There is deliberately no blanket `From<PersistenceError>`: the
    /// conversion is undecidable from the value, because a `PersistenceError`
    /// does not record whether a load, a store or a flush produced it, so an
    /// inferred one would silently label failed writes as failed reads. Pick
    /// the constructor naming the operation that actually failed.
    pub fn from_load_failure(source: crate::changeset::PersistenceError) -> Self {
        Self::PersisterLoad(source)
    }

    /// A persister `store` failed. See [`Self::from_load_failure`] for why no
    /// blanket conversion exists.
    ///
    /// `persister` is the one that failed: this is where the "transient means
    /// nothing was committed, so re-issue it" promise is MADE — to the caller,
    /// and across the C ABI as `ErrorPersisterStoreTransient` — so this is
    /// where it is enforced. A `Transient` classification is narrowed to
    /// `Fatal` unless the persister attests
    /// [`store_transient_is_reissuable`](crate::changeset::PlatformWalletPersistence::store_transient_is_reissuable),
    /// which is fail-closed. The `#[source]` chain survives the narrowing.
    pub fn from_store_failure<P>(persister: &P, source: crate::changeset::PersistenceError) -> Self
    where
        P: crate::changeset::PlatformWalletPersistence + ?Sized,
    {
        use crate::changeset::PersistenceErrorKind;
        let source = match source.kind() {
            Some(PersistenceErrorKind::Transient) if !persister.store_transient_is_reissuable() => {
                source.with_kind(PersistenceErrorKind::Fatal)
            }
            _ => source,
        };
        Self::PersisterStore(source)
    }

    /// A persister's `store_and_commit` refused a changeset before it was
    /// staged (`StoreAndCommitError::NotStaged`). Unlike
    /// [`from_store_failure`](Self::from_store_failure) the classification is
    /// kept as the backend reported it. A `Transient` store failure tells
    /// the caller that nothing was committed and nothing was kept, so the
    /// changeset may be issued again, and that is exactly what this answer
    /// states, for the changeset it was given: the backend attested it with
    /// the step itself. The reissue attestation speaks for a plain `store`,
    /// which this was not, so it is not asked.
    pub fn from_unstaged_store_failure(source: PersistenceError) -> Self {
        Self::PersisterStore(source)
    }

    /// A persister `flush` failed. Unlike
    /// [`from_store_failure`](Self::from_store_failure) the classification is
    /// kept as the backend reported it: a transient flush failure is retried
    /// with another `flush`, which the store-side reissue attestation says
    /// nothing about. See [`Self::from_load_failure`] for why no blanket
    /// conversion exists.
    pub fn from_flush_failure(source: crate::changeset::PersistenceError) -> Self {
        Self::PersisterFlush(source)
    }

    /// Restoring persisted platform-address state failed. Boxes `source`, so
    /// callers never write `Box::new`.
    pub fn from_restore_failure(source: PlatformWalletError) -> Self {
        Self::PersisterRestore(Box::new(source))
    }

    /// A token state transition failed in the SDK.
    ///
    /// A structured key-unavailable signer failure is kept verbatim under
    /// [`Self::Sdk`] so the FFI boundary can still restore code 31 (see
    /// [`preserve_signer_key_unavailable_or`]); every other failure becomes
    /// [`Self::TokenOperationFailed`], which keeps `source` rather than
    /// formatting it away.
    pub fn token_operation_failed(operation: &'static str, source: dash_sdk::Error) -> Self {
        preserve_signer_key_unavailable_or(source, |source| Self::TokenOperationFailed {
            operation,
            source,
        })
    }

    /// The typed consensus error carried by this error or by the source of its
    /// delivery wrapper ([`Self::PaymentAlreadyDispatched`],
    /// [`Self::RefusedBeforeDispatch`]). It can come from the wallet's own
    /// preflight or from a Platform response: [`Self::payment_delivery`] tells
    /// whether the operation may have been sent.
    ///
    /// `None` for the variants that stringified their cause, and for the
    /// typed promotions (`AddressNonceMismatch`, `DocumentNotForSale`, …),
    /// which keep the values they need and have FFI codes of their own. The
    /// exception is [`Self::InvitationKeysAlreadyRegistered`] refused after
    /// the broadcast, which keeps Platform's refusal beside its own code.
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

    /// The SDK error a [`ContextProvider::get_quorum_public_key`] backed by
    /// [`SpvRuntime::get_quorum_public_key`] reports for this lookup failure.
    ///
    /// [`Self::QuorumNotVerified`] becomes
    /// [`ContextProviderError::QuorumSourceUnavailable`]: the trusted source
    /// cannot vouch for the key yet, which is not the responding node's fault,
    /// so the SDK does not ban it. Every other error, a missing quorum
    /// included, becomes [`ContextProviderError::Generic`], which the SDK
    /// treats as a failed proof.
    ///
    /// [`ContextProvider::get_quorum_public_key`]: dash_sdk::platform::ContextProvider::get_quorum_public_key
    /// [`SpvRuntime::get_quorum_public_key`]: crate::SpvRuntime::get_quorum_public_key
    pub fn quorum_lookup_context_error(&self) -> ContextProviderError {
        match self {
            Self::QuorumNotVerified { .. } => {
                ContextProviderError::QuorumSourceUnavailable(self.to_string())
            }
            _ => ContextProviderError::Generic(self.to_string()),
        }
    }

    /// Whether the payment this error ended may have left the wallet.
    ///
    /// The answer hosts act on after a failed payment (Core asset-lock
    /// funding, identity top-up, Platform address transfer and withdrawal,
    /// shielded spend and shield): [`PaymentDelivery::NotSent`] leaves
    /// nothing of this attempt to wait for (an earlier payment it was refused
    /// for may still have to settle), [`PaymentDelivery::MaybeSent`] waits for sync and never offers a
    /// second payment, and [`PaymentDelivery::LockHeld`] names the tracked
    /// asset lock the payment goes on from (resume it, never fund a new one).
    /// An error raised before anything was dispatched is
    /// `NotSent` by construction; one raised after a dispatch follows what the
    /// dispatches proved (the crate-private `BroadcastDelivery`), so only
    /// "never left the wallet", or a proof that it can never execute and paid
    /// nothing, reads as `NotSent`. A proof of nonexecution that leaves a
    /// payment possible (a shielded identity create whose inputs are consumed,
    /// which Platform's paid failure path may have charged) is `MaybeSent`. A variant whose producers do
    /// not all prove the payment never left — a stringly catch-all reached
    /// both before and after a broadcast, an SDK error, a consensus verdict
    /// (no proof backs an endpoint's answer) — is `MaybeSent`.
    ///
    /// Defined for every variant, so a payment never ends without a class.
    /// For an operation that moves no money the answer is still sound (such
    /// operations raise their errors before any payment) but carries no
    /// meaning. The match has no wildcard arm: a new variant does not compile
    /// until it is given a class.
    pub fn payment_delivery(&self) -> PaymentDelivery {
        use PaymentDelivery::{LockHeld, MaybeSent, NotSent};

        match self {
            // Raised before any payment is built or dispatched.
            Self::DocumentEraseBusy
            | Self::WalletCreation(_)
            | Self::AccountNotFound(_)
            | Self::DashpayAccountBuild { .. }
            | Self::WalletRemovedBeforeSend(_)
            | Self::PreparedPaymentAddressTaken(_)
            | Self::WalletAlreadyExists(_)
            | Self::IdentityAlreadyExists(_)
            | Self::IdentityNotFound(_)
            | Self::IdentityBalanceUnavailable(_)
            | Self::IdentityLookupFailed { .. }
            | Self::NoPrimaryIdentity
            | Self::NoUsableSigningKey { .. }
            | Self::InvitationNetworkMismatch { .. }
            | Self::ContactRequestNotFound(_)
            | Self::IdentityIndexNotSet(_)
            | Self::IdentityDiscoveryIncomplete { .. }
            | Self::DashpayReceivingAccountAlreadyExists { .. }
            | Self::DashpayExternalAccountAlreadyExists { .. }
            | Self::MessageSigningAddressInvalid { .. }
            | Self::MessageSigningMessageInvalid { .. }
            | Self::MessageSigningKeyUnavailable { .. }
            | Self::MessageSigningFailed { .. }
            | Self::InvalidParameter(_)
            | Self::MasternodeListUnavailable
            | Self::MasternodeVotingKeyNotInWallet { .. }
            | Self::AddressNotFound(_)
            | Self::WalletLocked
            | Self::SeedMismatch { .. }
            | Self::SeedBindingUnanswered { .. }
            | Self::ContactSyncUnreachable { .. }
            | Self::SpvAlreadyRunning
            | Self::NoWalletsConfigured
            | Self::SpvProcessRestartRequired(_)
            | Self::ShutdownIncomplete(_)
            | Self::DpnsNameNotFound { .. }
            | Self::DecisionProposalNotFound { .. }
            | Self::ContestedNameNotTradable { .. } => NotSent,
            // An invitation claim's lookups refused it before the broadcast:
            // they could not be verified yet, or found a key of the claim
            // registered to another identity.
            Self::InvitationNotReady(_)
            | Self::InvitationKeysAlreadyRegistered {
                rejection: None, ..
            } => NotSent,
            // Persistence that a payment completes before its broadcast (an
            // unstored reservation is never broadcast), and the start-up
            // reads.
            Self::PersisterLoad(_)
            | Self::PersisterStore(_)
            | Self::PersisterFlush(_)
            | Self::PersisterRestore(_) => NotSent,
            // Selection and building, which precede the broadcast.
            Self::TransactionBuild(_)
            | Self::StaleReservation
            | Self::CoreInsufficientFunds { .. }
            | Self::CorePooledInsufficientFunds { .. }
            | Self::CoreFundsAwaitingFinality { .. }
            | Self::NoSpendableInputs { .. }
            | Self::OnlyOutputAddressesFunded { .. }
            | Self::OnlyDustInputs { .. }
            | Self::ChangeBelowMinimumOutput { .. }
            | Self::InputSumOverflow
            | Self::AssetLockNotTracked(_)
            | Self::AssetLockFundingMismatch { .. }
            | Self::AssetLockInsufficientFunds { .. }
            | Self::AssetLockFeeAboveCeiling { .. }
            | Self::AssetLockFundsAwaitingFinality { .. }
            | Self::ShieldedNoUnspentNotes
            | Self::ShieldedInsufficientBalance { .. }
            | Self::ShieldedPlanChanged { .. }
            | Self::ShieldedSpendTooManyNotes { .. }
            | Self::ShieldedWithdrawalAmountOutOfRange { .. }
            | Self::WithdrawalAmountOutOfRange { .. }
            | Self::NetworkProtocolVersionUnsupported { .. }
            | Self::IdentityKeysNeedNewerSdkVersion { .. }
            | Self::NewIdentityClassicalDashPayKeys { .. }
            | Self::IdentityFundingBelowMinimum { .. }
            | Self::WalletRemovedBeforeKeysStored(_)
            | Self::PlatformShieldCapacityExceeded { .. }
            | Self::ShieldedMerkleWitnessUnavailable(_)
            | Self::ShieldedNoRecordedAnchor(_)
            | Self::ShieldedKeyDerivation(_)
            | Self::ShieldedNotBound
            | Self::IdentityUpdateKeysAlreadyHeld { .. } => NotSent,
            // Sync, which moves no money.
            Self::ShieldedSyncFailed(_) | Self::ShieldedTreeUpdateFailed(_) => NotSent,
            // The contact-request gates refuse before anything is sealed,
            // paid or broadcast.
            Self::PrivateContactRequestNeedsPrivateReply(_)
            | Self::PrivateContactStoreNotRead(_)
            | Self::PrivateContactPaymentsNotRestored
            | Self::PrivateContactRecoveryUnsupported => NotSent,
            // The key exchange send refuses before anything is sealed, signed
            // or paid.
            Self::KeyExchangeNoShieldedFunds { .. }
            | Self::KeyExchangeSigningKeyMissing { .. }
            | Self::KeyExchangeRecipientKeyMissing { .. }
            | Self::KeyExchangeRecipientNotFound { .. }
            | Self::KeyExchangeRecipientKeysUnsettled { .. }
            | Self::KeyExchangeProofStale { .. }
            | Self::KeyExchangeSameIdentity
            | Self::KeyExchangePending { .. }
            | Self::KeyExchangeAlreadyEstablished { .. }
            | Self::KeyExchangeScanBehind { .. }
            | Self::KeyExchangeNotSealed(_)
            | Self::KeyExchangeSigningKeyNotHeld { .. }
            | Self::KeyExchangeShieldedBalanceNotKnown { .. } => NotSent,
            // A kept exchange's secret that did not open, or cannot be read again yet: nothing
            // was sealed or sent.
            Self::KeyExchangeSecretNotReopened { .. }
            | Self::KeyExchangeSecretNotYetReopened { .. } => NotSent,
            // Reads that move no money: an object Platform does not have, a
            // balance history page proved below a height already read, a
            // shielded balance the wallet was too busy to read.
            Self::ContractNotFound { .. }
            | Self::DocumentNotFound { .. }
            | Self::BalanceHistoryInconsistentHeights { .. }
            | Self::ShieldedBalanceBusy
            | Self::PlatformAddressStateBusy => NotSent,
            // Shielded refusals before anything is reserved, proved or sent:
            // a tip whose name moved to another identity, a spend that needs
            // more notes than one transition takes, an SDK built at another
            // protocol version than the network runs, a token pool that does
            // not exist, cannot be read, does not cover the amount or still
            // holds an unsettled spend, and a Clear refused while a shielded
            // operation runs.
            Self::ShieldedTipRecipientMismatch { .. }
            | Self::ShieldedTooManyNotes { .. }
            | Self::ShieldedProtocolVersionMismatch { .. }
            | Self::TokenShieldedPoolDisabled { .. }
            | Self::TokenConfigurationUnavailable { .. }
            | Self::TokenMintToPoolNotPermitted { .. }
            | Self::TokenBurnFromPoolNotPermitted { .. }
            | Self::TokenShieldedInsufficientBalance { .. }
            | Self::TokenShieldedPoolSpendPending { .. }
            | Self::ShieldedOperationInProgress => NotSent,
            // Another payment blocks this tip: this call sent nothing (see
            // [`Self::is_retryable`] for why it is not run again).
            Self::ShieldedTipPending => NotSent,
            // Proven never to execute: the wallet held proof, when the spend's
            // result arrived, that another transition spent one of its notes
            // or that its anchor was pruned. Nothing was paid, and it cannot
            // be paid later.
            Self::ShieldedSpendNotExecuted { .. } => NotSent,
            // Proven never sent: Core refused the transaction before it
            // entered the network (`BroadcastError::Rejected`), or a shielded
            // transition was refused before its first dispatch
            // (`BroadcastDelivery::NeverDelivered`).
            Self::TransactionBroadcast(_) | Self::ShieldedBroadcastFailed(_) => NotSent,
            // Can never confirm: the lock spends an input a finalized
            // transaction took, so no peer relays it (reserved, no emitter).
            Self::AssetLockInputConflict { .. } => NotSent,
            // A dispatch may have reached a node, and nothing proved it never
            // executes.
            Self::TransactionBroadcastUnconfirmed(_)
            | Self::ShieldedBroadcastMaybeDelivered(_)
            | Self::ShieldedBroadcastUnconfirmed { .. }
            | Self::ShieldedSpendUnconfirmed { .. }
            | Self::MasternodeWithdrawalUnconfirmed { .. }
            | Self::PublicContactRequestUnconfirmed(_) => MaybeSent,
            // Never creates its identity, yet it was dispatched, and what took
            // its notes may be Platform's paid failure path for this very
            // transition: funds may have moved and a penalty been charged, so a
            // second create is never offered.
            Self::ShieldedIdentityCreateInputsConsumed { .. } => MaybeSent,
            // Another payment blocks this request: an earlier one for the
            // same inputs, contact or identity is still settling, or the
            // shielded recovery that would settle it cannot run yet. This
            // call dispatched nothing, so it is `NotSent`; it is not
            // retryable either (see [`Self::is_retryable`]): the host waits
            // for the earlier payment to settle, and the earlier payment's
            // own error carried its class.
            Self::InputMidBroadcast { .. }
            | Self::PrivateContactRequestPending(_)
            | Self::ShieldedIdentityDebitPending { .. }
            | Self::ShieldedRecoveryCorrupted { .. }
            | Self::ShieldedRecoveryKeysRequired { .. } => NotSent,
            // A tracked asset lock is held for the payment and named: it
            // exists and may be on the network, its funds have left the
            // spendable balance, and the payment goes on by resuming it
            // (with the recorded recipient, for a recipient mismatch), never
            // by funding a new one.
            Self::FinalityTimeout(out_point)
            | Self::AssetLockInputContested { out_point, .. }
            | Self::AssetLockRecipientMismatch { out_point, .. } => LockHeld(*out_point),
            // A fresh build over the input cap was refused before it was
            // tracked or sent.
            Self::AssetLockTooManyInputs { resumed: false, .. } => NotSent,
            // An asset lock exists and may be on the network, but the error
            // names no lock this payment can resume: consumed (Platform's
            // completion is unconfirmed), a resumed row over the input cap (a
            // resume is refused, and an earlier attempt may have sent it), or
            // a proof failure that carries no outpoint.
            Self::AssetLockProofWait(_)
            | Self::AssetLockAlreadyConsumed(_)
            | Self::AssetLockTooManyInputs { resumed: true, .. }
            | Self::AssetLockExpired(_) => MaybeSent,
            // Not usable yet: before anything was sent, nothing left; after
            // Platform refused what was sent, the class follows the rule for
            // a verdict after a broadcast.
            Self::AssetLockNotChainLocked {
                after_broadcast: false,
                ..
            } => NotSent,
            Self::AssetLockNotChainLocked {
                after_broadcast: true,
                ..
            } => MaybeSent,
            // Platform's verdict after a broadcast, which no proof backs: the
            // transition may still execute elsewhere, or may already have.
            Self::AddressNonceMismatch { .. }
            | Self::DocumentNotForSale { .. }
            | Self::DocumentPriceChanged { .. }
            | Self::InsufficientIdentityCredits { .. }
            | Self::InvitationKeysAlreadyRegistered {
                rejection: Some(_), ..
            } => MaybeSent,
            // Reached both before and after a dispatch. A wallet lookup is
            // one of them: only [`Self::WalletRemovedBeforeSend`] says where
            // it failed. A claimed invitation is usually found before the
            // claim is broadcast, and otherwise from Platform's refusal of a
            // claim a lagging node let through; the claim wraps the
            // preflight's in [`Self::RefusedBeforeDispatch`].
            Self::WalletNotFound(_)
            | Self::InvitationClaimedByThisWallet { .. }
            | Self::InvitationAlreadyClaimed { .. }
            | Self::Persistence(_)
            | Self::InvalidIdentityData(_)
            | Self::AssetLockTransaction(_)
            | Self::AddressSync(_)
            | Self::AddressOperation(_)
            | Self::KeyDerivation(_)
            | Self::SpvError(_)
            | Self::QuorumNotVerified { .. }
            | Self::TokenError(_)
            | Self::ShieldedBuildError(_)
            | Self::ShieldedStoreError(_) => MaybeSent,
            Self::Sdk(source) | Self::TokenOperationFailed { source, .. } => {
                sdk_payment_delivery(source)
            }
            // Funds already left: never `NotSent`, whatever ended the call.
            Self::PaymentAlreadyDispatched { held_lock, .. } => match held_lock {
                Some(out_point) => LockHeld(*out_point),
                None => MaybeSent,
            },
            // The emitter proved nothing was dispatched for this request.
            Self::RefusedBeforeDispatch { .. } => NotSent,
        }
    }

    /// This error as a refusal proven before the payment's first dispatch:
    /// a variant classed as possibly sent becomes
    /// [`Self::RefusedBeforeDispatch`] (`NotSent`, not retryable), keeping its
    /// diagnostic and FFI code. A `NotSent` error is kept, and so is an
    /// error that already records a dispatch ([`Self::PaymentAlreadyDispatched`]
    /// or a held lock): this only adds evidence of non-dispatch, it never
    /// erases evidence of one.
    pub(crate) fn before_dispatch(self) -> Self {
        match (&self, self.payment_delivery()) {
            (Self::PaymentAlreadyDispatched { .. }, _)
            | (_, PaymentDelivery::NotSent | PaymentDelivery::LockHeld(_)) => self,
            (_, PaymentDelivery::MaybeSent) => Self::RefusedBeforeDispatch {
                source: Box::new(self),
            },
        }
    }

    /// This error as the end of a payment that already dispatched funds: a
    /// `NotSent` refusal becomes [`Self::PaymentAlreadyDispatched`] with no
    /// held lock (`MaybeSent`), keeping its diagnostic and FFI code; any
    /// other class is kept. For the steps that follow a dispatch of a
    /// multi-step payment (a DPNS domain after its preorder, a seed batch
    /// after an earlier one) and for the bookkeeping after Platform accepted
    /// a funded transition.
    pub(crate) fn after_dispatch(self) -> Self {
        match self.payment_delivery() {
            PaymentDelivery::NotSent => Self::PaymentAlreadyDispatched {
                held_lock: None,
                source: Box::new(self),
            },
            PaymentDelivery::MaybeSent | PaymentDelivery::LockHeld(_) => self,
        }
    }

    /// This error with no held lock: a [`PaymentDelivery::LockHeld`] error
    /// becomes [`Self::PaymentAlreadyDispatched`] with no held lock
    /// (`MaybeSent`), keeping its diagnostic, FFI code and the outpoint in its
    /// text; any other class is kept. For a lock that cannot finish this
    /// payment: consumed or consumption-unknown, untracked, or a voucher
    /// whose invitation row was not durably saved.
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

    /// The error that decided this one's diagnostic and FFI code: the source
    /// of a [`Self::PaymentAlreadyDispatched`] or a
    /// [`Self::RefusedBeforeDispatch`], or this error itself.
    pub fn dispatched_source(&self) -> &Self {
        match self {
            Self::PaymentAlreadyDispatched { source, .. }
            | Self::RefusedBeforeDispatch { source } => source.dispatched_source(),
            other => other,
        }
    }

    /// The outpoint whose InstantSend-lock wait timed out, when this error's
    /// diagnostic ([`Self::dispatched_source`]) is a
    /// [`Self::FinalityTimeout`]: the one lookup every reader of the timeout
    /// shares, so a payment-class wrapper never hides it.
    pub fn instant_lock_timeout(&self) -> Option<dashcore::OutPoint> {
        match self.dispatched_source() {
            Self::FinalityTimeout(out_point) => Some(*out_point),
            _ => None,
        }
    }

    /// The tracked asset lock this error leaves held, when it names one: the
    /// lock exists and may be on the network, and the payment goes on by
    /// resuming it rather than by funding a new one. `None` for every other
    /// error, including the asset-lock errors whose outpoint is not a lock
    /// held for this payment (not tracked, already consumed, tracked for
    /// another destination) and those that carry no outpoint.
    ///
    /// The outpoint of [`PaymentDelivery::LockHeld`], read from
    /// [`Self::payment_delivery`], so the two never disagree.
    pub fn held_asset_lock(&self) -> Option<dashcore::OutPoint> {
        match self.payment_delivery() {
            PaymentDelivery::LockHeld(out_point) => Some(out_point),
            PaymentDelivery::NotSent | PaymentDelivery::MaybeSent => None,
        }
    }

    /// Whether a host may run the failed operation again: decided here, next
    /// to [`Self::payment_delivery`], so hosts read it instead of deriving it.
    ///
    /// Never where the payment may have left the wallet
    /// ([`PaymentDelivery::MaybeSent`]). Never where it holds a tracked asset
    /// lock ([`PaymentDelivery::LockHeld`]) either: running the operation
    /// again would fund a second payment while the first lock stays
    /// resumable. That payment goes on only by resuming
    /// [`Self::held_asset_lock`], which a host reads from the delivery, not
    /// from this flag. Under [`PaymentDelivery::NotSent`], only for the failures the
    /// same call can get past by running again: a commitment tree not yet at
    /// a recorded anchor, a shielded broadcast refused before it was sent, a
    /// drain that ran out of budget, a private-contact store read that did
    /// not finish, an identity read before signing that Platform did not
    /// answer, and a persister the store calls transiently unavailable.
    /// Never for a request another payment blocks (`NotSent`, but running
    /// it again meets the same refusal): the host waits for the earlier
    /// payment to settle.
    pub fn is_retryable(&self) -> bool {
        match self.payment_delivery() {
            PaymentDelivery::MaybeSent | PaymentDelivery::LockHeld(_) => false,
            // Every variant states its decision; no wildcard arm, so a new
            // variant does not compile until it is given one.
            PaymentDelivery::NotSent => match self {
                // Transient: the same call gets past it by running again
                // (once the next shielded sync has recorded an anchor, or
                // checkpointed the tree over the selected note).
                Self::ShieldedNoRecordedAnchor(_)
                | Self::ShieldedMerkleWitnessUnavailable(_)
                // A read before anything was signed: Platform had no balance
                // for the identity yet, or could not be asked.
                | Self::IdentityBalanceUnavailable(_)
                | Self::IdentityLookupFailed { .. }
                // An invitation claim's lookups Platform could not verify
                // yet; nothing was broadcast, and the claim gets past once
                // the wallet has synced.
                | Self::InvitationNotReady(_)
                // Not usable yet, before anything was sent: the same call
                // gets past it once the lock propagates or is chain-locked.
                // (Only the `after_broadcast: false` one is `NotSent`.)
                | Self::AssetLockNotChainLocked { .. }
                | Self::ShieldedBroadcastFailed(_)
                | Self::ShutdownIncomplete(_)
                | Self::PrivateContactStoreNotRead(_) => true,
                // A read or a Clear the same call gets past later: a balance
                // history page proved below a height already read, a busy
                // shielded balance, a shielded operation that has to finish
                // first, a token configuration that could not be read.
                Self::BalanceHistoryInconsistentHeights { .. }
                | Self::ShieldedBalanceBusy
                | Self::PlatformAddressStateBusy
                | Self::ShieldedOperationInProgress
                | Self::TokenConfigurationUnavailable { .. } => true,
                // A key exchange's reads the same call gets past later: a
                // node that was behind, buckets not read to their end, and
                // pages of the recipient's keys that were of different blocks.
                // Not a recipient with more keys than the wallet reads. And a
                // paying account not scanned yet, which a shielded sync scans.
                Self::KeyExchangeProofStale { .. }
                | Self::KeyExchangeScanBehind { .. }
                | Self::KeyExchangeShieldedBalanceNotKnown { .. } => true,
                Self::KeyExchangeRecipientKeysUnsettled { more_keys, .. } => !more_keys,
                // A kept exchange's entry the same call reads again once the node serving it has
                // the exchange's block.
                Self::KeyExchangeSecretNotYetReopened { .. } => true,
                // Proven never to execute, so a new attempt cannot pay twice;
                // it selects other notes.
                Self::ShieldedSpendNotExecuted { .. } => true,
                Self::PersisterLoad(source) | Self::PersisterStore(source) => source.is_transient(),
                // Not even when transient: a transient flush leaves the
                // operation's record buffered, and it may still commit at a
                // later flush, so running the operation again could write a
                // second record (a second prepared payment) next to it. The
                // retry a transient flush allows is another flush, not the
                // operation.
                Self::PersisterFlush(_) => false,
                // The source is a variant that also ends a dispatched payment
                // (it is wrapped only when classed `MaybeSent`), so no
                // automatic retry: the user decides to run the call again.
                Self::RefusedBeforeDispatch { .. } => false,
                // Another payment blocks this request. Running it again only
                // meets the same refusal until that payment settles; the host
                // waits for it instead.
                Self::InputMidBroadcast { .. }
                | Self::PrivateContactRequestPending(_)
                | Self::ShieldedIdentityDebitPending { .. }
                | Self::ShieldedRecoveryCorrupted { .. }
                | Self::ShieldedRecoveryKeysRequired { .. }
                | Self::ShieldedTipPending
                | Self::KeyExchangePending { .. }
                | Self::TokenShieldedPoolSpendPending { .. } => false,
                // Refusals running the same call again does not get past:
                // the request, the wallet's state or the network has to
                // change first.
                Self::DocumentEraseBusy
                | Self::WalletCreation(_)
                | Self::PersisterRestore(_)
                | Self::AccountNotFound(_)
                | Self::DashpayAccountBuild { .. }
                | Self::WalletRemovedBeforeSend(_)
                | Self::PreparedPaymentAddressTaken(_)
                | Self::WalletAlreadyExists(_)
                | Self::IdentityAlreadyExists(_)
                | Self::IdentityNotFound(_)
                | Self::NoPrimaryIdentity
                | Self::NoUsableSigningKey { .. }
                | Self::InvitationNetworkMismatch { .. }
                | Self::InvitationKeysAlreadyRegistered { .. }
                | Self::ContactRequestNotFound(_)
                | Self::IdentityIndexNotSet(_)
                | Self::IdentityDiscoveryIncomplete { .. }
                | Self::DashpayReceivingAccountAlreadyExists { .. }
                | Self::DashpayExternalAccountAlreadyExists { .. }
                | Self::MessageSigningAddressInvalid { .. }
                | Self::MessageSigningMessageInvalid { .. }
                | Self::MessageSigningKeyUnavailable { .. }
                | Self::MessageSigningFailed { .. }
                | Self::InvalidParameter(_)
                | Self::MasternodeListUnavailable
                | Self::MasternodeVotingKeyNotInWallet { .. }
                | Self::AddressNotFound(_)
                | Self::WalletLocked
                | Self::SeedMismatch { .. }
                | Self::SeedBindingUnanswered { .. }
                | Self::ContactSyncUnreachable { .. }
                | Self::SpvAlreadyRunning
                | Self::NoWalletsConfigured
                | Self::SpvProcessRestartRequired(_)
                | Self::DpnsNameNotFound { .. }
                | Self::DecisionProposalNotFound { .. }
                | Self::ContestedNameNotTradable { .. }
                | Self::ContractNotFound { .. }
                | Self::DocumentNotFound { .. }
                | Self::ShieldedTipRecipientMismatch { .. }
                | Self::ShieldedTooManyNotes { .. }
                | Self::ShieldedProtocolVersionMismatch { .. }
                | Self::TokenShieldedPoolDisabled { .. }
                | Self::TokenMintToPoolNotPermitted { .. }
                | Self::TokenBurnFromPoolNotPermitted { .. }
                | Self::TokenShieldedInsufficientBalance { .. }
                | Self::TransactionBuild(_)
                | Self::StaleReservation
                | Self::CoreInsufficientFunds { .. }
                | Self::CorePooledInsufficientFunds { .. }
                | Self::CoreFundsAwaitingFinality { .. }
                | Self::NoSpendableInputs { .. }
                | Self::OnlyOutputAddressesFunded { .. }
                | Self::OnlyDustInputs { .. }
                | Self::ChangeBelowMinimumOutput { .. }
                | Self::InputSumOverflow
                | Self::AssetLockNotTracked(_)
                | Self::AssetLockFundingMismatch { .. }
                | Self::AssetLockInsufficientFunds { .. }
                | Self::AssetLockFeeAboveCeiling { .. }
                | Self::AssetLockFundsAwaitingFinality { .. }
                | Self::AssetLockTooManyInputs { .. }
                | Self::AssetLockInputConflict { .. }
                | Self::ShieldedNoUnspentNotes
                | Self::ShieldedInsufficientBalance { .. }
                // A plan to make again, an amount to change, an app to
                // update: the same call meets the same refusal.
                | Self::ShieldedPlanChanged { .. }
                | Self::ShieldedSpendTooManyNotes { .. }
                | Self::ShieldedWithdrawalAmountOutOfRange { .. }
                | Self::WithdrawalAmountOutOfRange { .. }
                | Self::NetworkProtocolVersionUnsupported { .. }
                // An SDK pin to raise, keys to leave out, an amount to
                // raise, a wallet that is gone.
                | Self::IdentityKeysNeedNewerSdkVersion { .. }
                | Self::NewIdentityClassicalDashPayKeys { .. }
                | Self::IdentityFundingBelowMinimum { .. }
                | Self::WalletRemovedBeforeKeysStored(_)
                | Self::PlatformShieldCapacityExceeded { .. }
                | Self::ShieldedKeyDerivation(_)
                | Self::ShieldedNotBound
                // An addition to plan again from the identity as it is now
                | Self::IdentityUpdateKeysAlreadyHeld { .. }
                | Self::ShieldedSyncFailed(_)
                | Self::ShieldedTreeUpdateFailed(_)
                | Self::PrivateContactRequestNeedsPrivateReply(_)
                | Self::PrivateContactPaymentsNotRestored
                | Self::PrivateContactRecoveryUnsupported
                | Self::KeyExchangeNoShieldedFunds { .. }
                // A key to add, an identity that does not exist, an exchange
                // to use, a wallet fault.
                | Self::KeyExchangeSigningKeyMissing { .. }
                | Self::KeyExchangeRecipientKeyMissing { .. }
                | Self::KeyExchangeRecipientNotFound { .. }
                | Self::KeyExchangeSameIdentity
                | Self::KeyExchangeAlreadyEstablished { .. }
                | Self::KeyExchangeNotSealed(_)
                | Self::KeyExchangeSigningKeyNotHeld { .. }
                | Self::KeyExchangeSecretNotReopened { .. }
                | Self::TransactionBroadcast(_)
                | Self::Sdk(_)
                | Self::TokenOperationFailed { .. } => false,
                // Never `NotSent` (see [`Self::payment_delivery`]), so the
                // arm above already answered; listed to keep the match
                // exhaustive.
                Self::TransactionBroadcastUnconfirmed(_)
                | Self::ShieldedBroadcastMaybeDelivered(_)
                | Self::ShieldedBroadcastUnconfirmed { .. }
                | Self::ShieldedIdentityCreateInputsConsumed { .. }
                | Self::ShieldedSpendUnconfirmed { .. }
                | Self::MasternodeWithdrawalUnconfirmed { .. }
                | Self::PublicContactRequestUnconfirmed(_)
                | Self::FinalityTimeout(_)
                | Self::AssetLockInputContested { .. }
                | Self::AssetLockRecipientMismatch { .. }
                | Self::AssetLockProofWait(_)
                | Self::AssetLockAlreadyConsumed(_)
                | Self::AssetLockExpired(_)
                | Self::AddressNonceMismatch { .. }
                | Self::DocumentNotForSale { .. }
                | Self::DocumentPriceChanged { .. }
                | Self::InsufficientIdentityCredits { .. }
                | Self::InvitationClaimedByThisWallet { .. }
                | Self::InvitationAlreadyClaimed { .. }
                | Self::WalletNotFound(_)
                | Self::Persistence(_)
                | Self::InvalidIdentityData(_)
                | Self::AssetLockTransaction(_)
                | Self::AddressSync(_)
                | Self::AddressOperation(_)
                | Self::KeyDerivation(_)
                | Self::SpvError(_)
                | Self::QuorumNotVerified { .. }
                | Self::TokenError(_)
                | Self::ShieldedBuildError(_)
                | Self::ShieldedStoreError(_)
                | Self::PaymentAlreadyDispatched { .. } => false,
            },
        }
    }
}

/// Whether a failed payment may have left the wallet; see
/// [`PlatformWalletError::payment_delivery`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaymentDelivery {
    /// Nothing was dispatched, or the payment was proved never to execute and
    /// to have paid nothing ([`PlatformWalletError::ShieldedSpendNotExecuted`]).
    /// A proof of nonexecution that leaves a payment possible
    /// ([`PlatformWalletError::ShieldedIdentityCreateInputsConsumed`]) is
    /// [`Self::MaybeSent`]. It is about this
    /// attempt alone: an earlier payment may still have to settle. Whether the same
    /// call may be run again is [`PlatformWalletError::is_retryable`].
    NotSent,
    /// The payment may have left the wallet and may execute, or already has:
    /// reconcile it and do not offer a second payment. A sync that does not
    /// show it yet does not prove it failed.
    MaybeSent,
    /// The payment holds the tracked asset lock at this outpoint: the lock
    /// may be on the network and its funds have left the spendable balance.
    /// The payment goes on by resuming this lock, never by funding a new
    /// one, so the failed operation is not retryable: the resume is the way
    /// on.
    LockHeld(dashcore::OutPoint),
}

/// The class of a payment call — a note spend, or an asset-lock funding —
/// that panicked instead of returning: whether it may have left the wallet
/// and whether a retry is allowed, as [`PlatformWalletError::payment_delivery`]
/// and [`PlatformWalletError::is_retryable`] answer for a returned error.
///
/// A panic can strike after the dispatch, and nothing records how far the
/// call got, so it is [`PaymentDelivery::MaybeSent`] and never retryable: a
/// retry could pay twice, so the host reconciles the original first. A boundary
/// that catches the panic reports this class; it does not choose its own.
pub fn panicked_payment_class() -> (PaymentDelivery, bool) {
    (PaymentDelivery::MaybeSent, false)
}

/// The class of a payment whose wallet call succeeded but whose result a
/// boundary could not hand back (a txid that would not marshal): the payment
/// was dispatched, so it is [`PaymentDelivery::MaybeSent`] and never
/// retryable, since a retry would pay twice. A boundary that fails to hand a
/// payment's result back reports this class; it does not choose its own.
pub fn handback_failure_payment_class() -> (PaymentDelivery, bool) {
    (PaymentDelivery::MaybeSent, false)
}

/// The class of an SDK failure that ended a payment: `NotSent` only for the
/// refusals that precede any dispatch (the signer had no key, the SDK refused
/// a protocol version the network does not serve), `MaybeSent` for the rest.
///
/// Sound for a single-dispatch SDK call only: the error alone cannot say
/// whether an earlier step of the same operation was already dispatched. A
/// caller of a multi-step call (a DPNS preorder then domain, a funded
/// transition after its Core lock) classes the refusals that follow the first
/// dispatch itself, through [`PlatformWalletError::after_dispatch`] or the
/// asset-lock seam (`AssetLockManager::with_funded_lock`).
pub(crate) fn sdk_payment_delivery(error: &dash_sdk::Error) -> PaymentDelivery {
    match error {
        dash_sdk::Error::ProtocolVersionNotActive { .. } => PaymentDelivery::NotSent,
        dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(s))
            if s.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX) =>
        {
            PaymentDelivery::NotSent
        }
        // Every other SDK failure may follow a dispatch. Listed, not
        // wildcarded: a new SDK variant must be classed here before it builds,
        // so a pre-send refusal cannot fall into `MaybeSent` silently.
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

/// The selection a planned spend's notes make now, when it no longer matches the plan: what a
/// new plan of the same spend would select, at the same protocol version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShieldedFreshSelection {
    pub fee: u64,
    pub note_count: usize,
}

/// [`PlatformWalletError::ShieldedPlanChanged`]'s message: the fresh selection when the spend
/// ran one, never a quote it did not select.
fn describe_plan_change(fresh_selection: Option<&ShieldedFreshSelection>) -> String {
    match fresh_selection {
        Some(ShieldedFreshSelection { fee, note_count }) => format!(
            "Shielded spend plan changed: the notes now select {note_count} notes for a fee of \
             {fee}; plan the spend again"
        ),
        None => "Shielded spend plan changed: the notes, the protocol version or the fee no \
                 longer match the plan; plan the spend again"
            .to_string(),
    }
}

/// Check whether an SDK error is Platform rejecting a ChainLock asset-lock
/// proof because the funding transaction is not in a block at or below the
/// proof's height (`InvalidAssetLockProofTransactionHeightError`) — the proof
/// named a height the transaction was not mined at.
pub fn is_asset_lock_proof_transaction_height_invalid(error: &dash_sdk::Error) -> bool {
    use dpp::consensus::basic::BasicError;

    matches!(
        error.consensus_error(),
        Some(ConsensusError::BasicError(
            BasicError::InvalidAssetLockProofTransactionHeightError(_),
        ))
    )
}

/// Check whether a platform-wallet error represents a *Core-side*
/// InstantSend lock timeout (the asset-lock manager waited the full
/// timeout for an IS-lock proof and never observed one).
///
/// Companion to [`is_instant_lock_proof_invalid`] (which detects
/// **Platform-side** rejection of an IS proof after one was obtained).
/// Both surfaces trigger the same fallback path in the registration /
/// top-up flow: upgrade the asset-lock to a ChainLock proof and retry.
///
/// The IS-timeout shape comes from
/// [`AssetLockManager::wait_for_proof`](crate::wallet::asset_lock::manager::AssetLockManager),
/// which emits `PlatformWalletError::FinalityTimeout(Txid)` when the
/// 300-second IS deadline elapses.
///
/// Reads through the payment-class wrappers
/// ([`PlatformWalletError::instant_lock_timeout`]), as the wallet's own
/// fallback does.
pub fn is_instant_lock_timeout(error: &PlatformWalletError) -> bool {
    error.instant_lock_timeout().is_some()
}

/// Extract the `AddressInvalidNonceError` (DPP consensus code 40603) when
/// Platform rejected an address-funds transition on a stale nonce, exposing
/// `address()`, `provided_nonce()`, and `expected_nonce()` so the caller can
/// retry with the expected value; `None` otherwise.
///
/// Matches the three `dash_sdk::Error` shapes that can carry a consensus
/// verdict — `StateTransitionBroadcastError` (wait-stream), `Protocol(
/// ConsensusError)` (CheckTx), and a `NoAvailableAddressesToRetry` envelope it
/// recurses into, staying in lockstep with `carries_consensus_rejection`.
pub fn as_address_invalid_nonce(error: &dash_sdk::Error) -> Option<&AddressInvalidNonceError> {
    use dpp::consensus::state::state_error::StateError;

    let consensus_error = match error {
        dash_sdk::Error::StateTransitionBroadcastError(broadcast_err) => {
            broadcast_err.cause.as_ref()
        }
        dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(ce)) => Some(ce.as_ref()),
        // Unwrap the dapi-client's exhausted-retry envelope.
        dash_sdk::Error::NoAvailableAddressesToRetry(inner) => {
            return as_address_invalid_nonce(inner)
        }
        _ => None,
    };
    match consensus_error {
        Some(ConsensusError::StateError(StateError::AddressInvalidNonceError(e))) => Some(e),
        _ => None,
    }
}

/// Extract the `InvalidIdentityRevisionError` (DPP consensus code 40203)
/// when Platform rejected an identity update whose revision is not one above
/// the identity's, exposing `identity_id()` and Drive's `current_revision()`;
/// `None` otherwise.
pub fn as_identity_revision_invalid(
    error: &dash_sdk::Error,
) -> Option<&InvalidIdentityRevisionError> {
    use dpp::consensus::state::state_error::StateError;

    match error.consensus_error() {
        Some(ConsensusError::StateError(StateError::InvalidIdentityRevisionError(e))) => Some(e),
        _ => None,
    }
}

/// Promote a nonce-rejection SDK error to the typed
/// [`PlatformWalletError::AddressNonceMismatch`] so callers can read
/// `expected_nonce`, instead of receiving the rejection flattened
/// to a string.
///
/// Returns `None` for any error [`as_address_invalid_nonce`] does not match,
/// leaving the caller free to keep its existing fallback mapping.
pub fn promote_address_nonce_error(error: &dash_sdk::Error) -> Option<PlatformWalletError> {
    as_address_invalid_nonce(error).map(|e| PlatformWalletError::AddressNonceMismatch {
        address: *e.address(),
        provided_nonce: e.provided_nonce(),
        expected_nonce: e.expected_nonce(),
    })
}

/// Map an address-funded transition's SDK error to a [`PlatformWalletError`],
/// promoting a nonce rejection to the typed
/// [`PlatformWalletError::AddressNonceMismatch`] and otherwise preserving it
/// under [`PlatformWalletError::Sdk`]. Owned-error `.map_err(...)?` analogue of
/// [`promote_address_nonce_error`] for the transfer / withdrawal call sites.
pub fn promote_address_nonce_error_or_sdk(error: dash_sdk::Error) -> PlatformWalletError {
    promote_address_nonce_error(&error).unwrap_or(PlatformWalletError::Sdk(error))
}

/// Promote a document-trade consensus rejection to its typed
/// [`PlatformWalletError`] so callers get structured data instead of a
/// stringified verdict:
///
/// - `DocumentNotForSaleError` (40108) → [`PlatformWalletError::DocumentNotForSale`]
/// - `DocumentIncorrectPurchasePriceError` (40109) →
///   [`PlatformWalletError::DocumentPriceChanged`] (carries both prices —
///   the race-lost purchase case; the transition did NOT execute)
/// - `IdentityInsufficientBalanceError` →
///   [`PlatformWalletError::InsufficientIdentityCredits`]
///
/// Returns `None` for anything else, leaving the caller's fallback mapping
/// in charge.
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

/// Promote Platform's `IdentityInsufficientBalanceError` — the identity's
/// balance cannot cover the amount plus the transition's minimum fee — to
/// the typed [`PlatformWalletError::InsufficientIdentityCredits`], carrying
/// Platform's own `required` / `available` figures.
///
/// Returns `None` for anything else, leaving the caller's fallback mapping
/// in charge.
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

/// Map an identity-funded credit transition's SDK error (withdrawal,
/// transfer to addresses) to a [`PlatformWalletError`]: a balance refusal
/// first ([`promote_identity_insufficient_balance`]), then the structured
/// signer-key-unavailable preservation, then the caller's `wrap` fallback.
pub fn promote_identity_insufficient_balance_or(
    error: dash_sdk::Error,
    wrap: impl FnOnce(dash_sdk::Error) -> PlatformWalletError,
) -> PlatformWalletError {
    if let Some(promoted) = promote_identity_insufficient_balance(&error) {
        return promoted;
    }
    preserve_signer_key_unavailable_or(error, wrap)
}

/// Map a document-trade transition's SDK error to a [`PlatformWalletError`]:
/// typed trade rejections first ([`promote_document_trade_error`]), then the
/// structured signer-key-unavailable preservation, then the caller's `wrap`
/// fallback. Owned-error `.map_err(...)?` analogue for the set-price /
/// purchase / transfer call sites.
pub fn promote_document_trade_error_or(
    error: dash_sdk::Error,
    wrap: impl FnOnce(dash_sdk::Error) -> PlatformWalletError,
) -> PlatformWalletError {
    if let Some(promoted) = promote_document_trade_error(&error) {
        return promoted;
    }
    preserve_signer_key_unavailable_or(error, wrap)
}

/// The reserved machine prefix that a typed `SigningKeyUnavailable` signer
/// completion stamps at the **start** of its `ProtocolError::Generic` payload.
/// Also stamped at position 0 of `MnemonicResolverCoreSigner::NotFound`'s
/// `Display`, which is how a missing key stays recognizable across key-wallet's
/// `Signer` surface (whose error type is only `Display`) — `sign_message`
/// checks this prefix on the signer's rendering before adding any context and
/// promotes the failure to the typed
/// [`PlatformWalletError::MessageSigningKeyUnavailable`].
///
/// Canonically owned by the signer-completion boundary as
/// [`rs_sdk_ffi::DASH_SDK_SIGNER_ERR_KEY_UNAVAILABLE_PREFIX`]. It is mirrored
/// here — rather than imported — because this pure-logic crate must recognize
/// the marker *before* an operation wrapper stringifies the underlying SDK
/// error, yet is deliberately kept free of any dependency on the FFI crate.
/// The two definitions are pinned byte-identical by a compile-time assertion in
/// `platform-wallet-ffi` (`src/error.rs`), so any drift is a build failure
/// rather than a silent code-31 regression.
pub const SIGNER_KEY_UNAVAILABLE_PREFIX: &str = "signer_error:key_unavailable: ";

/// Preserve a structured `SigningKeyUnavailable` signer failure through an
/// operation wrapper that would otherwise flatten it to a string and discard
/// the typed discriminator the FFI boundary restores to code 31
/// (`ErrorSigningKeyUnavailable`).
///
/// Several public signing paths (token transfer, DPNS registration, document
/// replace, …) wrap every SDK failure in an operation-specific string variant
/// (`TokenError`, `InvalidIdentityData`, …). A genuine key-unavailable
/// completion still leaves the reserved prefix inside those strings, but the
/// resulting variant reaches the FFI's `_` arm and flattens to
/// `ErrorUnknown`, losing the host's key-repair routing. This helper keeps the
/// failure verbatim under [`PlatformWalletError::Sdk`] — the one shape
/// `From<PlatformWalletError> for PlatformWalletFFIResult` maps to code 31.
/// An unconfirmed submission is also preserved under `Sdk`: its
/// diagnostic source must not become a safe-to-retry refusal or be flattened
/// into an operation-specific string. Every other error is handed unchanged
/// to `wrap`, the caller's stringifying wrapper.
///
/// The signer-marker check is **structural and position-0 only** (it must start
/// the nested `ProtocolError::Generic` payload); it is never a substring sniff of
/// the rendered error, so a foreign signer that merely mentions the token is
/// not misrouted into key repair. This mirrors
/// the guarded restore already performed by the FFI conversion.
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
mod address_nonce_tests;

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
mod payment_delivery_tests;
