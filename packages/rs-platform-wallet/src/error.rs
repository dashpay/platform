use std::fmt::Display;

use dash_sdk::error::ContextProviderError;
use dash_sdk::platform::dashpay::InvitationError;
use dash_sdk::platform::private_document_seal::PrivateDocumentSealError;
use dashcore::sml::llmq_entry_verification::LLMQEntryVerificationStatus;
use dpp::address_funds::PlatformAddress;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::consensus::basic::BasicError;
use dpp::consensus::state::address_funds::AddressInvalidNonceError;
use dpp::consensus::state::identity::invalid_identity_revision_error::InvalidIdentityRevisionError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::identity::{KeyID, KeyType, Purpose, SecurityLevel};
use dpp::prelude::{AddressNonce, CoreBlockHeight};
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::Network;

use crate::wallet::identity::crypto::contact_info::UnreadableContactInfo;

use crate::changeset::PersistenceError;
use crate::spv::MasternodeListNotCurrentError;
use crate::wallet::identity::network::KeyDisableRefusal;

pub use dash_sdk::platform::transition::asset_lock_submission::{
    as_asset_lock_proof_cl_height_too_low, as_state_transition_max_size_exceeded,
    is_asset_lock_already_consumed, is_instant_lock_proof_invalid,
};

mod class;

/// Errors that can occur in platform wallet operations
#[derive(Debug, thiserror::Error)]
pub enum PlatformWalletError {
    #[error("An erase for this document is already in flight; read history before retrying")]
    DocumentEraseBusy,

    #[error("Wallet creation failed: {0}")]
    WalletCreation(String),

    /// The persister failed to load the client start state during rehydration.
    ///
    /// This and the sibling `Persister*` variants carry their typed
    /// [`PersistenceError`](crate::changeset::PersistenceError) rather than a flattened string, so
    /// its retry classification survives — a transient `SQLITE_BUSY` stays distinguishable from a
    /// permanent failure, in-crate and across the C ABI (`platform-wallet-ffi` maps each variant
    /// and kind to its own `PlatformWalletFFIResultCode`). They are separate variants so a failed
    /// write is never reported as a failed read.
    #[error("failed to load persisted client state: {0}")]
    PersisterLoad(#[source] crate::changeset::PersistenceError),

    /// A wallet changeset could not be stored.
    #[error("failed to persist wallet changeset: {0}")]
    PersisterStore(#[source] crate::changeset::PersistenceError),

    /// Restoring persisted platform-address state into a freshly registered
    /// wallet failed.
    #[error("failed to restore persisted platform-address state: {0}")]
    PersisterRestore(#[source] Box<PlatformWalletError>),

    #[error("Wallet not found: {0}")]
    WalletNotFound(String),

    /// The wallet lacks an account the operation needs, such as BIP-44 account 0. Distinct from
    /// [`Self::WalletNotFound`] because the wallet itself is still there.
    #[error("Account not found: {0}")]
    AccountNotFound(String),

    /// This attempt sent nothing: wallet removal was requested or the wallet was re-created.
    /// A queued removal can still be cancelled. A prepared payment refused at send was
    /// abandoned; a build refused at funding reserved nothing. Unlike [`Self::WalletNotFound`],
    /// this identifies a pre-dispatch refusal. An earlier attempt can still hold a tracked lock.
    #[error("wallet {0} was removed or re-created before the payment was sent; nothing was sent")]
    WalletRemovedBeforeSend(String),

    /// A prepared contact payment refused at send because its address is no longer free: another
    /// payment to the contact took it, a payment was seen at it on-chain, or it left the contact's
    /// pool. Nothing was sent and the inputs were released; preparing the payment again picks a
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

    /// A wallet operation failed; the message says which one and why. Despite its name this is
    /// the general failure of operations on identities, documents, contracts, names, contacts
    /// and invitations, so it adds no prefix of its own: every message starts with its own
    /// subject ("Failed to put document to platform: ...", "Invalid documents JSON: ...").
    #[error("{0}")]
    InvalidIdentityData(String),

    /// A save of a contact's nickname, note or hidden flag would replace that contact's
    /// `contactInfo` document on Platform, which this wallet cannot read in full: rewriting it
    /// would drop what it cannot read. The document was left as it is, nothing was sent, and the
    /// local copy was not changed.
    #[error(
        "the details saved on Platform for contact {contact_id} were not changed: {reason}, \
         so saving over them would lose data"
    )]
    ContactInfoNotFullyReadable {
        contact_id: Identifier,
        reason: UnreadableContactInfo,
    },

    /// Automatic selection found no key of the identity eligible to sign `transition` under
    /// the wallet's policy (one of `purposes`, `security_levels` and `key_types`, enabled,
    /// inside its contract bounds) and its local clock (unexpired).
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
    /// testnet link opened in a mainnet wallet, or the reverse).
    #[error("invitation is for the {invitation:?} network but this wallet is on {wallet:?}")]
    InvitationNetworkMismatch {
        invitation: Network,
        wallet: Network,
    },

    /// The invitation's identity is this wallet's: the wallet already records
    /// it in one of its registration slots.
    #[error("invitation was already claimed by this wallet as identity {identity_id}")]
    InvitationClaimedByThisWallet { identity_id: Identifier },

    /// The invitation is claimed and this wallet does not record its identity, so whose claim it is
    /// is unknown: usually someone else's, or an earlier claim of this wallet whose result was lost
    /// before it was recorded (a rescan records it).
    #[error(
        "invitation was already claimed by identity {identity_id}; if this wallet \
         submitted the claim earlier, rescan its identities to load it"
    )]
    InvitationAlreadyClaimed { identity_id: Identifier },

    /// A key of the claim is already registered to another identity, so Platform would refuse the
    /// claim and charge the voucher. `identity_id` is that identity when the claim's lookup found
    /// it, `None` when Platform refused the broadcast; `rejection` is then that refusal, kept for
    /// its consensus code.
    #[error("{}", match identity_id {
        Some(id) => format!("a key of this invitation claim is already registered to identity {id}"),
        None => "a key of this invitation claim is already registered to another identity".to_string(),
    })]
    InvitationKeysAlreadyRegistered {
        identity_id: Option<Identifier>,
        #[source]
        rejection: Option<dash_sdk::Error>,
    },

    /// Platform refused the claim because the voucher does not pay for the identity it would
    /// create: it holds `amount_duffs` and the create needs `required_duffs`, both Platform's
    /// figures (rounded down and up to whole duffs). Platform charges nothing for this refusal
    /// and does not consume the voucher. An earlier attempt may already have reduced its
    /// balance. The invitee needs a larger one. `rejection` is the refusal, kept for its consensus code.
    #[error(
        "the invitation holds {amount_duffs} duffs but the identity it would create needs \
         {required_duffs} duffs"
    )]
    InvitationVoucherTooSmall {
        amount_duffs: u64,
        required_duffs: u64,
        #[source]
        rejection: dash_sdk::Error,
    },

    /// The claim's identity lookups could not be verified yet (the trusted
    /// quorum source is not ready). Nothing was broadcast; retry once synced.
    #[error("cannot verify Platform's answer for the invitation claim yet: {0}")]
    InvitationNotReady(#[source] dash_sdk::Error),

    #[error("Failed to persist state: {0}")]
    /// A persister `store(...)` round failed. Returned (not swallowed) by user-initiated writes
    /// whose loss leaves a silent, non-self-healing broken state — e.g. a reject tombstone that, if
    /// not persisted, lets the rejected contact resurrect on the next launch. The in-memory
    /// mutation has already happened for this session; the error tells the caller (FFI → UI) to
    /// surface the failure and retry rather than reporting a success that didn't reach disk.
    Persistence(String),

    /// An asset lock was built, and its outpoint handed to the caller's build
    /// observer if it passed one, but its row could not be made durable before
    /// the broadcast. No row of it is left, and its inputs were released:
    /// nothing was sent, nothing can send it, and a new call is safe. Unlike [`Self::Persistence`], which
    /// leaves the outcome of a write open, this one is settled.
    ///
    /// `retryable` is whether the store may take the same call later. A new call
    /// cannot pay twice either way; a permanent refusal (a key conflict, a backend
    /// that cannot store the row) meets the same refusal again.
    #[error("asset lock {out_point} was not sent and no row of it is left: {reason}")]
    AssetLockAbandonedBeforeSend {
        out_point: dashcore::OutPoint,
        reason: String,
        retryable: bool,
    },

    #[error("Contact request not found: {0}")]
    ContactRequestNotFound(Identifier),

    #[error("Identity index not set for identity {0} — register or discover the identity first")]
    IdentityIndexNotSet(Identifier),

    #[error(
        "Identity discovery incomplete: {failed_probes} of {probed} index probe(s) from {start_index} \
         could not reach Platform and no identity was found; last error: {source}"
    )]
    /// A gap-limit scan ended empty with at least one index left unanswered. Distinct from an empty
    /// success: it means "we do not know", so the caller must retry rather than record that the
    /// seed owns no identity. Collapsing both outcomes into `Ok(vec![])` would let a transient DAPI
    /// failure right after restore-from-seed become a whole session without an identity.
    IdentityDiscoveryIncomplete {
        /// First index the scan probed.
        start_index: u32,
        /// How many indices were probed before the gap limit stopped the scan.
        probed: u32,
        /// How many of those probes failed to reach Platform.
        failed_probes: u32,
        #[source]
        /// The last probe failure. Boxed to keep this variant from widening
        /// the enum past the existing `Sdk` variant.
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

    /// The Core transaction or Platform transition may have executed. Reconcile the original
    /// operation before submitting a replacement. This includes a transition whose result proof
    /// failed verification and a shielded funding row that may still be resumed after restart.
    ///
    /// # Core input reconciliation
    ///
    /// Key-wallet reservations expire after 24 blocks of `last_processed_height`. The wallet
    /// refuses a finalized transaction earlier, at 20 blocks ([`Self::StaleReservation`]). Neither
    /// threshold resolves an ambiguous broadcast: the transaction can still be relayed.
    ///
    /// The pending-spend fence rejects a new build with [`Self::InputMidBroadcast`] until the
    /// wallet observes this transaction or a competitor spend the input. Removing and recreating
    /// the wallet on the same manager preserves the fence. A fresh manager loses it; the fence is
    /// not persisted. These input protections do not apply to Platform transitions.
    #[error(
        "Transaction outcome unknown — it may already have executed; \
         sync and reconcile the original operation before submitting another: {0}"
    )]
    TransactionBroadcastUnconfirmed(String),

    /// Another transaction won an input of this one, or of one it builds on, so this one can never
    /// confirm and nothing was paid. The wallet's own proof: it saw the winner InstantSend-locked.
    /// A winner that is only in a block is none, because the block can be replaced. The inputs the
    /// winner did not spend are free again.
    #[error(
        "Transaction {txid} did not go through: transaction {by} already spent a coin it depends on, \
         so it can never confirm"
    )]
    TransactionSuperseded {
        txid: dashcore::Txid,
        by: dashcore::Txid,
    },

    /// The finalized payment is too old to broadcast safely. Rebuild it. Age starts at input
    /// reservation, before signing, and is measured in `last_processed_height` blocks.
    ///
    /// Refusal happens before network dispatch. Owner-guarded cleanup frees still-owned inputs
    /// without releasing a newer reservation. Abandoning a handle uses the same rule. Tokenless
    /// builds skip unguarded release past the age limit and rely on key-wallet's reservation TTL.
    #[error("finalized transaction reservation has outlived its lifetime; rebuild the payment")]
    StaleReservation,

    #[error("Transaction building failed: {0}")]
    TransactionBuild(String),

    /// A selected input is still fenced by a dispatch, even if its reservation has expired.
    /// `outpoint` identifies the first conflict. The wallet discards the new build and releases its
    /// fresh reservation without broadcasting. Contact and asset-lock builders may already have
    /// signed; the finalized-transaction builder checks before signing.
    ///
    /// # Reconcile before retrying
    ///
    /// A definitive pre-send rejection releases the fence and permits an immediate retry. Otherwise
    /// the wallet must observe the outpoint spent. The original payment itself may have cleared the
    /// fence: check whether the intent is still outstanding before paying again.
    #[error(
        "selected input {outpoint} is mid-broadcast by an in-flight dispatch; \
         retry after it completes"
    )]
    InputMidBroadcast { outpoint: dashcore::OutPoint },

    /// The address handed to [`CoreWallet::sign_message`] cannot be a signing target at all:
    /// unparseable, encoded for a different network than the wallet's, or not P2PKH. A caller-input
    /// error — the classic Dash signed-message format recovers a public key and compares its
    /// `PubkeyHash` payload, so P2SH / SegWit payloads have no defined verification and are refused
    /// rather than signed into something no verifier accepts. `reason` names which of the three it
    /// was.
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

    /// [`CoreWallet::sign_message`] resolved a derivation path for the address but could not
    /// produce a signature over it. Four causes, all carried in `reason`: the signer backend does
    /// not advertise [`SignerMethod::Digest`], so it cannot sign a host-computed digest at all and
    /// is refused before it is ever invoked; the [`Signer`] itself failed (Keystore/Keychain
    /// round-trip); the public key it returned does not hash to the target address (a
    /// path-resolution bug — the guard exists so a wrong-key signature can never be handed out as
    /// if it were the address owner's); or no recovery id in `0..=3` recovers that public key.
    ///
    /// Deliberately NOT given a dedicated FFI code: [`Signer::Error`] is generic and bounded only
    /// by `Display`, so what lands here cannot be classified structurally and falls through to
    /// `ErrorUnknown`. The one signer failure with a typed meaning — a key-unavailable rendering
    /// with [`SIGNER_KEY_UNAVAILABLE_PREFIX`] at position 0 — never reaches this variant:
    /// `sign_message` promotes it to [`MessageSigningKeyUnavailable`] (FFI code 31) before any
    /// context string is composed. See the `MessageSigningFailed` arm's NOTE in
    /// `platform-wallet-ffi`'s error conversion.
    ///
    /// [`MessageSigningKeyUnavailable`]: Self::MessageSigningKeyUnavailable
    ///
    /// [`Signer::Error`]: key_wallet::signer::Signer::Error
    ///
    /// [`CoreWallet::sign_message`]: crate::wallet::core::CoreWallet::sign_message
    ///
    /// [`Signer`]: key_wallet::signer::Signer
    ///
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
    /// A build spends only final coins, so that a payment is never built on one the network may not
    /// have, the wallet's own change in the mempool included. Unlike [`CoreInsufficientFunds`] and
    /// [`CorePooledInsufficientFunds`], the same build can succeed once the waiting coins are
    /// final: the host tells the user to wait, not to add funds. Nothing was reserved, signed or
    /// sent.
    ///
    /// The wait has no bound this wallet enforces. A coin whose transaction the network dropped
    /// never becomes final, and the refusal then lasts until that transaction is resolved.
    ///
    /// [`CoreInsufficientFunds`]: Self::CoreInsufficientFunds
    ///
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
    /// stale or foreign recovery request without parsing text. A store may
    /// drop a used lock, so after a restart this can also mean "already used".
    #[error("Asset lock {0} is not tracked by this wallet (one already used may no longer be)")]
    AssetLockNotTracked(dashcore::OutPoint),

    /// [`IdentityWallet::acknowledge_unfinished_lock`] was asked about a lock no refusal
    /// ([`Self::UnfinishedAssetLocks`]) has named since it was built or the wallet was loaded. The
    /// warning was about an earlier lock at the same outpoint, so nothing was recorded.
    ///
    /// [`IdentityWallet::acknowledge_unfinished_lock`]: crate::IdentityWallet::acknowledge_unfinished_lock
    #[error(
        "no refused payment has named asset lock {0} since it was built or the wallet was loaded, \
         so there is nothing to agree to; start the payment again"
    )]
    UnfinishedAssetLockNotNamed(dashcore::OutPoint),

    /// A one-shot asset lock outpoint cannot be reused. This can come from a local `Consumed`
    /// tombstone or an unauthenticated Platform consumption report; callers must not infer
    /// completion of the requested operation from this signal alone.
    #[error("Asset lock {0} cannot be reused; Platform completion is unconfirmed")]
    AssetLockAlreadyConsumed(dashcore::OutPoint),

    /// An unbound identity top-up lock that records no recipient was assigned
    /// one without `acknowledge_unknown_consumption`. Every build of an
    /// unbound lock records its recipient, so one without a recipient was
    /// rebuilt from the chain (status
    /// [`RecoveredFromChain`](crate::wallet::asset_lock::tracked::AssetLockStatus::RecoveredFromChain)
    /// after a restore), recovered from a host's record, or built before
    /// recipients were recorded: Platform may already have used it, and the
    /// assignment does not ask. Assigning is permanent, so the caller
    /// must acknowledge that the lock may be spent; assigning again with the
    /// acknowledgement proceeds. Platform uses an outpoint once, so a spent
    /// lock is refused there and nothing is paid twice. Nothing was assigned.
    /// The FFI reports it as `ErrorAssetLockConsumptionUnknown` (90).
    #[error(
        "Asset lock {0} may already have been consumed on Platform; it records no identity \
         and is assigned one only with the acknowledgement that it may be spent"
    )]
    AssetLockConsumptionUnknown(dashcore::OutPoint),

    /// A new payment from Core was refused because earlier asset locks of this wallet for the same
    /// purpose are unfinished: any registration lock for the registration of an identity, the locks
    /// that pay the same identity for a top-up, and for a payment to someone else's Platform
    /// addresses the locks built to pay one of them. Funding a new lock beside one that may still
    /// execute can pay twice. Nothing was built, signed or sent.
    ///
    /// For an identity each lock is one [`IdentityWallet::unfinished_locks`] lists, with what takes
    /// it further. A lock that pays an address is not in that list: it is a tracked lock, resumed
    /// as any other of its kind. A caller that wants to pay with a new lock anyway acknowledges
    /// every one of them first ([`IdentityWallet::acknowledge_unfinished_lock`]). A registration
    /// then starts over from
    /// [`IdentityWallet::provision_new_identity_keys`]: the refusal gave its slot back.
    ///
    /// [`IdentityWallet::provision_new_identity_keys`]: crate::IdentityWallet::provision_new_identity_keys
    /// [`IdentityWallet::unfinished_locks`]: crate::IdentityWallet::unfinished_locks
    /// [`IdentityWallet::acknowledge_unfinished_lock`]: crate::IdentityWallet::acknowledge_unfinished_lock
    #[error(
        "this wallet has not finished an earlier payment of the same kind, paid with asset locks \
         {}; resume one of them, or acknowledge them to pay with a new one. Nothing was sent",
        joined(.out_points)
    )]
    UnfinishedAssetLocks {
        /// Every lock that blocks the payment, in the order of the list.
        out_points: Vec<dashcore::OutPoint>,
        /// For a refused top-up, the first of them a resume pays the same identity with, reported as
        /// the held lock. `None` when no resume is known to take any of them on (Platform may
        /// already have used the lock), and always for a refused registration: its slot holds
        /// nothing, and the earlier lock is not its own.
        top_up_to_resume: Option<dashcore::OutPoint>,
    },

    /// A new payment from Core was refused because the check before it
    /// ([`Self::UnfinishedAssetLocks`]) found earlier asset locks of this wallet for the same
    /// purpose used on Platform, which the wallet had not known. The payment they were built for
    /// has most likely gone through, and the user may be repeating it without knowing. Nothing was
    /// built, signed or sent. A lock the wallet knows only from the chain is not told of: it is a
    /// past payment of a restored wallet, or one of another device.
    ///
    /// What the earlier payment did to an identity is in the wallet by now where it could be read:
    /// the identity a registration created, the balance of the identity a top-up pays. The refusal
    /// is made once: the locks are recorded as used, so the same payment asked for again is a new
    /// one and goes ahead.
    #[error(
        "Platform has used asset locks {} of an earlier payment of the same kind, so that payment \
         has most likely gone through. Nothing was sent now. Check what it paid, then pay again if \
         it is still needed",
        joined(.out_points)
    )]
    EarlierAssetLocksUsed { out_points: Vec<dashcore::OutPoint> },

    /// A tracked outpoint belongs to another funding family or identity
    /// index.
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
    /// Kept in the enum — with its fields and its FFI code — so the reserved code stays stable for
    /// hosts across the change and for the future emitter. Hosts must read nothing into its
    /// absence: it is not a liveness signal, not a "not yet final" signal, and not a statement
    /// about any particular lock.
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
    /// spent first.
    ///
    /// A conflict that persists across sessions still proves nothing about finalized ancestry:
    /// persistence is not finality, and the sighting can be a block record the load path restored
    /// from a previous session whose block was reorganized out while the wallet was offline. So
    /// repetition never licenses a discard either — only [`Self::AssetLockInputConflict`], or an
    /// independent finalized-ancestry proof, authorises dropping the tracked state. Discarding a
    /// lock whose sibling turns out to sit on a losing branch strands the credits of a lock a peer
    /// can still replay. No funds move while the lock is kept: both signed transactions are this
    /// wallet's own, so the value behind `input` lives on in `spent_by`.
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

    /// Asset-lock coin selection came up short, so a host (and ultimately the wallet UI) can render
    /// a precise shortfall instead of a stringly-typed "Insufficient funds" message.
    ///
    /// What `available` covers depends on the build's funding form. An exact-amount build funds
    /// from a POOLED source list — the default
    /// [`ASSET_LOCK_FUNDING_SOURCES`](crate::ASSET_LOCK_FUNDING_SOURCES) unions the BIP44 and BIP32
    /// accounts with every DashPay contact-receiving account — so its shortfall describes that
    /// whole permitted union, not any single account (an explicit single-element source list
    /// narrows it back to one account). Only a *drain* build (whole-account funding) selects
    /// exactly one account, so only there does the figure name a single account's shortfall.
    /// CoinJoin funds exclusively through the drain form — it is never pooled (spending mixed
    /// outputs alongside transparent ones would link them), so the CoinJoin → shielded migration's
    /// shortfall is always the mixed account's own.
    ///
    /// Distinct from [`CoreInsufficientFunds`] / [`CorePooledInsufficientFunds`], which belong to
    /// the atomic Core-send selector rather than the asset-lock builder, and which carry `Option`
    /// amounts because a pooled send may not know them. The asset-lock builder always has concrete
    /// figures: the key-wallet shortfall errors carry their own, and the empty-candidate-set case
    /// is reported as `available: 0` against the requested target.
    ///
    /// [`CoreInsufficientFunds`]: Self::CoreInsufficientFunds
    ///
    /// [`CorePooledInsufficientFunds`]: Self::CorePooledInsufficientFunds
    #[error(
        "asset lock coin selection is short: available {available} duffs, \
         required {required} duffs"
    )]
    AssetLockInsufficientFunds { available: u64, required: u64 },

    /// A fixed-amount asset lock built with a fee ceiling
    /// (`AssetLockBuildAmount::ExactWithFeeCeiling`) would pay `fee_duffs`, above the
    /// `max_fee_duffs` the caller allowed. Nothing was sent: the build is abandoned before it is
    /// tracked or broadcast and its inputs are released. A host shows `fee_duffs` to the user and
    /// builds again with it as the ceiling once they accept it.
    #[error("asset lock fee {fee_duffs} duffs is above the approved {max_fee_duffs} duffs")]
    AssetLockFeeAboveCeiling { fee_duffs: u64, max_fee_duffs: u64 },

    /// A transfer, withdrawal or shield from Platform addresses given a fee limit would keep
    /// `fee_credits` for its fee, above the `max_fee_credits` the caller agreed to. Nothing was
    /// signed or sent. A host shows `fee_credits` to the user and sends again with it as the
    /// limit once they accept it.
    #[error(
        "the fee reserve of {fee_credits} credits is above the approved {max_fee_credits} credits"
    )]
    AddressFeeAboveLimit {
        fee_credits: Credits,
        max_fee_credits: Credits,
    },

    /// Only coins that are not final yet would fund the asset lock: `waiting`
    /// duffs of them are neither confirmed nor InstantSend-locked.
    #[error("asset lock funds awaiting finality: {waiting} duffs of coins not final yet")]
    AssetLockFundsAwaitingFinality { waiting: u64 },

    /// An asset lock, whole-balance or of a fixed amount, needs more inputs than an asset lock may
    /// carry (`max_asset_lock_transaction_inputs`, 100: Dash Core relay policy, and Platform
    /// consensus for an instant proof). Nothing new was sent: a build refuses the lock before
    /// tracking it and releases its reservation, and a resume of a tracked `Built` / `Broadcast`
    /// row over the cap is refused instead of re-sent, leaving the row tracked and releasing
    /// nothing (an earlier attempt may still have reached peers). Reservations do not survive a
    /// restart, so after one the row's inputs are not held and may be spent elsewhere.
    /// Consolidating the coins lets a new lock fit. `resumed` tells the two apart: `false` for a
    /// fresh build that never left the wallet, `true` for a resumed tracked row an earlier attempt
    /// may have sent.
    #[error("Asset lock requires {count} inputs, exceeding the limit of {max}")]
    AssetLockTooManyInputs {
        count: usize,
        max: usize,
        resumed: bool,
    },

    /// A shielded funding is being resumed to a different Orchard recipient than the one its
    /// tracked asset lock recorded when it was built. The recorded recipient is the one the user
    /// confirmed; the resume pays nobody. Resume with the recorded recipient instead. Rows tracked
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

    /// An unbound identity top-up lock is being resumed (or assigned) to a
    /// different identity than the one its tracked row recorded. The recorded
    /// identity is the one the user confirmed; nothing was submitted or paid.
    /// Resume with the recorded identity instead. The FFI reports it with the
    /// same code as [`Self::AssetLockRecipientMismatch`].
    #[error(
        "Asset lock {out_point} was built to top up identity {recorded} and cannot be resumed to {requested}"
    )]
    AssetLockIdentityRecipientMismatch {
        out_point: dashcore::OutPoint,
        recorded: Identifier,
        requested: Identifier,
    },

    /// An external Platform-address funding lock (it recorded the Platform
    /// addresses it pays) is being resumed through a flow that would pay
    /// something else: an owned top-up, or an external funding to other
    /// recipients. Nothing was submitted or paid and the lock stays tracked.
    /// Resume it with the recorded recipients (see
    /// `PlatformAddressWallet::resume_platform_address_funding_to_recorded_recipients`).
    /// Also a refund (`PlatformAddressWallet::refund_unpayable_external_funding`) of a payment
    /// the network can still make, or one that names other recipients than the lock recorded.
    /// The FFI reports it with the same code as
    /// [`Self::AssetLockRecipientMismatch`].
    #[error(
        "Asset lock {out_point} was built to pay recorded Platform addresses: this request names \
         other recipients, or asks for a refund while Platform can still credit them"
    )]
    AssetLockPlatformAddressRecipientMismatch {
        out_point: dashcore::OutPoint,
        recorded: Box<crate::changeset::PlatformAddressRecipients>,
    },

    /// An unbound identity top-up lock records no recipient (it was rebuilt
    /// from the chain or recovered from a host's record, and its credit
    /// output names no identity), so no resume pays it: it may have been
    /// meant for someone else's identity. Nothing was submitted or paid. The
    /// funds may be recoverable: assign the lock a recipient the user chooses,
    /// acknowledging that Platform may already have used it
    /// ([`Self::AssetLockConsumptionUnknown`] without the acknowledgement),
    /// then resume it.
    #[error("Asset lock {0} records no identity to top up; assign a recipient before resuming it")]
    AssetLockRecipientUnknown(dashcore::OutPoint),

    /// A bound identity top-up lock pays the wallet's identity at its
    /// registration index, but the wallet holds no identity there yet (for
    /// example, identities are still being discovered after a restore).
    /// Nothing was submitted or paid; resume after the identity is loaded.
    #[error(
        "Asset lock {out_point} tops up the wallet's identity at index {identity_index}, \
         which this wallet does not hold yet"
    )]
    AssetLockIdentityNotLoaded {
        out_point: dashcore::OutPoint,
        identity_index: u32,
    },

    /// `source` ended a payment that had already dispatched funds: a Core asset lock it broadcast
    /// or resumed, a DPNS preorder, or seed batches it committed. The diagnostic stays `source`'s,
    /// and so does the FFI code on every path that reports it: the blanket conversion and the typed
    /// arms of the shielded funding mapper both read [`Self::dispatched_source`]. Only the payment
    /// class changes, so a refusal that followed the dispatch is never reported as `NotSent`.
    /// `held_lock` names the tracked, unconsumed asset lock the payment holds and goes on by
    /// resuming; `None` when nothing it can resume is known.
    #[error("{source}")]
    PaymentAlreadyDispatched {
        held_lock: Option<dashcore::OutPoint>,
        source: Box<PlatformWalletError>,
    },

    /// `source` refused this payment before its first dispatch: nothing was broadcast for it, so it
    /// is `NotSent`. For the variants that also end a payment after its dispatch (an SDK error, a
    /// marketplace or balance verdict, a request blocked while another payment for the same pair
    /// settles), where only the emitter knows nothing left. The diagnostic and the FFI code stay
    /// `source`'s. It is never retryable: `source` is a variant that also ends a dispatched
    /// payment, so running the call again is left to the user, not to an automatic retry. See
    /// [`Self::before_dispatch`].
    #[error("{source}")]
    RefusedBeforeDispatch { source: Box<PlatformWalletError> },

    #[error("SDK error: {0}")]
    Sdk(#[from] dash_sdk::Error),

    /// A proved lookup of an identity or its key failed. For key exchanges and other
    /// pre-funding lookups the call is unsent and retryable. A resumed top-up can wrap
    /// this in [`Self::PaymentAlreadyDispatched`] for an already funded lock. Distinct
    /// from [`Self::Sdk`], which a host that treats an unknown error as "may have gone through"
    /// cannot tell from a failure after a dispatch, and from [`Self::IdentityNotFound`], which is
    /// Platform's answer that the identity does not exist. `source` is the SDK's error.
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

    /// A private contact request to this identity is being paid for, or was paid for and is not yet
    /// read back from DashPay's store, or a private payment the shielded store's journal keeps
    /// unresolved holds the pair: no other one is sent, privately or publicly, until the private
    /// sync reads it back or its payment provably never executes, as the store keeps every entry
    /// appended. Pending, not failed: it is not submitted again.
    #[error(
        "a private contact request to {0} is in flight or not yet read back from the store; sync \
         private contact requests to settle it"
    )]
    PrivateContactRequestPending(Identifier),

    /// A public contact request to this identity was broadcast and may have been delivered, and no
    /// proof settled its outcome yet: the wallet keeps its signed transition and sends no other
    /// contact request to the identity, public or private, until a proved read shows the request on
    /// Platform (it is then recorded as sent) or shows the transition can no longer write it. A
    /// public contact request sync settles it, broadcasting the same transition again while it may
    /// still execute and a public request to the identity would still go out. Unconfirmed, not
    /// failed: it is not submitted again.
    #[error(
        "a public contact request to {0} is being sent or was broadcast, and its outcome is not \
         proved yet; sync contact requests to settle it"
    )]
    PublicContactRequestUnconfirmed(Identifier),

    /// A private contact request to this identity was asked for while a public one to it had no
    /// proved outcome, and the read the send starts with proved that public request on Platform.
    /// The wallet recorded it as sent, and signed and paid for nothing: a `contactRequest`
    /// document already names both identities on chain, which a private request sent after it
    /// cannot undo, so the user is told before they pay for one. The pair is free again: a
    /// private request asked for after this with [`crate::ContactRequestIntent::Again`] is sent,
    /// beside the public one.
    #[error(
        "a public contact request to {0} was delivered, so the two identities are already \
         linked on chain; no private request was signed or paid for"
    )]
    PublicContactRequestAlreadyDelivered(Identifier),

    /// A store of DashPay's private contact requests was not read to its end for this identity
    /// before a contact request from it, public or private, or an acceptance, was decided: a
    /// request in it unread could hold the pair. A send reads the store of `privateContactRequest`
    /// itself, so trying again continues that read. It cannot read the requests that go through
    /// key exchanges: `IdentityWallet::sync_private_contact_requests_v2` does, before the next try.
    #[error(
        "DashPay's private contact requests were not read to their end for {0}; nothing was sent: \
         sync the private contact requests, those through key exchanges too, and try again"
    )]
    PrivateContactStoreNotRead(Identifier),

    /// The wallet's private contact request payments from an earlier process or wallet generation
    /// may hold pairs no reservation shows yet, which only a restoration from the shielded store's
    /// journal shows: in a build with the `shielded` feature, the wallet was published with no
    /// shielded store configured while its persister keeps the private scan state, it bound a
    /// shielded account before this process started, or its last restoration failed or waits for a
    /// busy store; in every build, the identity was loaded with its private scan state marking a
    /// private payment that may be unresolved
    /// (`PrivateContactRequestsPosition::private_payments_unresolved`), or was added to a wallet
    /// whose persister kept such a record after an earlier wallet under the id was removed. No
    /// contact request, public or private, is sent or accepted, nothing signed or broadcast, until
    /// they are restored. Opening the shielded store (`PlatformWalletManager::configure_shielded`)
    /// restores them, with no keys; so does binding the wallet's shielded account, and a contact
    /// request retries a restoration once. A private sync does not, and a build without the
    /// `shielded` feature never does.
    #[error(
        "this wallet's unconfirmed private contact request payments from an earlier process are \
         not restored yet; configure the shielded store or bind the wallet's shielded account, \
         then try again"
    )]
    PrivateContactPaymentsNotRestored,

    /// A private contact request is paid for only with a persister that keeps its recovery marker
    /// durably (`PrivateContactRequestsPosition::private_payments_unresolved`), which it declares
    /// with
    /// [`PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART`](crate::changeset::PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART),
    /// the scan state and atomic changesets: without it, a process reopening the wallet, in a build
    /// without the `shielded` feature or before the shielded store is configured, could not tell
    /// that the payment may still execute, and would publish the pair publicly. Refused before
    /// anything is sealed or paid. A host persisting the private contact request scan state in
    /// changesets it commits whole declares both.
    #[error(
        "private contact requests are paid for only with a persister that keeps the private \
         contact request scan state; declare PRIVATE_CONTACT_REQUEST_SCAN_STATE and \
         ATOMIC_CHANGESETS"
    )]
    PrivateContactRecoveryUnsupported,

    /// No DPNS `domain` document exists for the requested name (exact
    /// normalized-label lookup came back empty).
    #[error("DPNS name not found: {name:?}")]
    DpnsNameNotFound { name: String },

    /// No decision proposal with this id exists on Platform, so there is
    /// nothing to edit.
    #[error("decision proposal {proposal_id} not found")]
    DecisionProposalNotFound { proposal_id: Identifier },

    /// No data contract with this id exists on Platform. Distinct from
    /// [`Self::InvalidParameter`]: the id was well-formed, the read came
    /// back empty.
    #[error("data contract {contract_id} not found")]
    ContractNotFound { contract_id: Identifier },

    /// No document with this id exists on Platform under the named
    /// contract and document type, so there is nothing to act on.
    #[error("document {document_id} of {document_type_name} on contract {contract_id} not found")]
    DocumentNotFound {
        contract_id: Identifier,
        document_type_name: String,
        document_id: Identifier,
    },

    /// The DPNS domain document carries no `$price` — it is not listed
    /// for sale.
    #[error("document {document_id} is not for sale")]
    DocumentNotForSale { document_id: Identifier },

    /// The listed price no longer equals the price the user confirmed.
    #[error(
        "document {document_id} price changed: purchase was confirmed at \
         {expected} credits but the listing is now {actual} credits"
    )]
    DocumentPriceChanged {
        document_id: Identifier,
        expected: Credits,
        actual: Credits,
    },

    /// The identity's credit balance cannot cover the operation (principal + fee margin for
    /// pre-flight checks; Platform's own arithmetic for the consensus downcast of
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

    /// The name is inside an active contested-name vote, so its domain document is not yet in the
    /// documents tree and cannot be listed, transferred, or purchased. Without this guard the
    /// network returns a bare `DocumentNotFoundError` (40101), which reads as "no such name" — this
    /// typed error says what is actually going on. `ends_at_ms == 0` means the vote's end time was
    /// unavailable.
    #[error(
        "DPNS name {label:?} is in an active contested-name vote \
         (ends at {ends_at_ms} ms) and cannot be traded until the contest resolves"
    )]
    ContestedNameNotTradable { label: String, ends_at_ms: u64 },

    /// Platform rejected an address-funds transition because a spent address's provided nonce did
    /// not equal its expected next value (DPP consensus code 40603, `AddressInvalidNonceError`).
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

    /// The balance history could not read a page of Platform's balance changes at a consistent
    /// height: within the per-page retry bound, every answer for one page was proved below a height
    /// the read had already used, so it could hide a block (or a compacted range) the earlier pages
    /// relied on. No partial history is returned; retry later.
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

    /// A caller passed an argument this API cannot act on — as opposed to a lookup that found
    /// nothing. Kept distinct from [`WalletNotFound`] so a host is told to fix its input rather
    /// than that the wallet is missing; FFI maps it to the existing invalid-parameter code, which
    /// is what the FFI boundary already returns for the same class of rejection.
    ///
    /// [`WalletNotFound`]: Self::WalletNotFound
    #[error("Invalid parameter: {0}")]
    InvalidParameter(String),

    /// A list-backed action requires a running, synced client and a current header tip.
    #[error("the masternode list is not available yet: {0}")]
    MasternodeListUnavailable(#[from] MasternodeListNotCurrentError),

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
    /// The host signer derives a BIP44 account-0 extended public key that does not equal this
    /// wallet's persisted account xpub — the signer resolves a different seed than the one that
    /// owns the wallet (e.g. a mis-mapped Keychain slot). The operation is refused so a wrong seed
    /// can never sign for this wallet. Surfaced by [`crate::PlatformWallet::verify_seed_binds`].
    SeedMismatch {
        /// Hex of the wallet id whose binding check failed.
        wallet_id: String,
    },

    #[error(
        "Seed-binding check for wallet {wallet_id} did not answer within the \
         caller's deadline (refusing to derive through a provider that was \
         never checked)"
    )]
    /// The contact-crypto provider did not return the BIP44 account-0 xpub before the deadline the
    /// caller supplied — a stalled host Keychain / Keystore, or a budget already spent by the time
    /// the gated pass was reached. Distinct from [`Self::SeedMismatch`], which is a *proven* wrong
    /// seed: this one proves nothing either way, which is why it is refused just as firmly. The
    /// check derives nothing and commits nothing, so the queue survives for the next signer-present
    /// pass.
    SeedBindingUnanswered {
        /// Hex of the wallet id whose binding could not be established.
        wallet_id: String,
    },

    #[error(
        "Contact-request sync reached none of the wallet's {identities} identities \
         (Platform unreachable) — the pass did not complete"
    )]
    /// A contact-request pass had identities to fetch for and could not read a single one of them.
    /// Distinct from an empty success, which means "Platform answered, and there is nothing new":
    /// this one means we do not know, so the caller must not record the pass as completed.
    ContactSyncUnreachable {
        /// Identities the pass tried, and failed, to fetch for.
        identities: usize,
    },

    #[error("SPV is already running — stop it before starting again")]
    SpvAlreadyRunning,

    #[error("No wallets configured — add a wallet before starting SPV")]
    NoWalletsConfigured,

    /// Local masternode lists do not span the requested Core height.
    #[error("no masternode list history for Core height {0}")]
    QuorumHistoryNotCovered(u32),

    #[error("SPV error: {0}")]
    SpvError(String),

    /// dash-spv holds the quorum but has not verified it (status `Unknown` or `Skipped`), so its
    /// key must not verify Platform proofs yet. Usually transient: the status settles once the
    /// lists the check needs arrive. Distinct from a quorum missing from local history.
    /// See [`Self::quorum_lookup_context_error`] for the SDK error class.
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
    /// running.
    #[error(
        "SPV startup or teardown panicked and may have left background work \
         running; restart the process before using SPV again: {0}"
    )]
    SpvProcessRestartRequired(String),

    #[error("Token operation failed: {0}")]
    TokenError(String),

    /// A token state transition failed inside the SDK.
    #[error("Token operation failed: Token {operation} failed: {source}")]
    TokenOperationFailed {
        /// The operation as it reads in the message: `claim`, `mint`, …
        operation: &'static str,
        #[source]
        source: dash_sdk::Error,
    },

    #[error("Timed out waiting for finality proof for outpoint {0}")]
    /// IS-lock did not propagate within `wait_for_proof`'s deadline. Carries the outpoint (not just
    /// the txid) so the caller can drive the IS→CL upgrade flow without re-walking the
    /// tracked-asset-lock map by `(funding_type, identity_index)` — which is BTreeMap-order,
    /// non-deterministic when multiple unproven locks share that key.
    FinalityTimeout(dashcore::OutPoint),

    /// The wallet manager was shut down while this asset lock's ChainLock was waited for without a
    /// deadline ([`PlatformWalletManager::end_asset_lock_waits_without_deadline`](crate::PlatformWalletManager::end_asset_lock_waits_without_deadline)).
    /// The wait wrote nothing and released nothing: the lock is as it was, and the payment goes on
    /// by resuming it with a manager built after this one. Not a
    /// [`Self::FinalityTimeout`], so nothing that waits again after one does so here. A call that
    /// had submitted to Platform before it waited wraps this as maybe sent, and names no lock.
    #[error(
        "The wait for asset lock {0}'s ChainLock ended because the wallet manager is closing; \
         the lock is unchanged: resume it after the next start"
    )]
    FinalityWaitCancelled(dashcore::OutPoint),

    #[error("Asset lock proof expired (IS proof too old, CL not yet available): {0}")]
    AssetLockExpired(String),

    /// The asset lock cannot be used yet: its transaction has not reached the queried node, or it
    /// is not chain-locked and the operation needs a ChainLock proof. `after_broadcast` is `false`
    /// only where nothing was submitted (no node could have answered, or the link of an invitation
    /// was asked for before its lock has a proof): retry once the lock is usable. It is `true`
    /// when the claim was submitted with its islock proof and refused (a stale islock, the input
    /// cap, or a size verdict that may be a node's): it may have been sent, so check the
    /// invitation's identity before claiming again.
    #[error("Asset lock transaction not chain-locked, cannot fall back to CL proof: {message}")]
    AssetLockNotChainLocked {
        message: String,
        after_broadcast: bool,
    },

    #[error("No unspent shielded notes available")]
    ShieldedNoUnspentNotes,

    #[error("Insufficient shielded balance: available {available}, required {required}")]
    ShieldedInsufficientBalance { available: u64, required: u64 },

    /// The free notes of the account do not cover a shielded spend, and `held` credits of its
    /// other unspent notes are reserved by spends that are not settled yet: one in progress, or
    /// one that may have been sent and is sent again by later syncs. The credits are not gone: a
    /// shielded sync settles each such spend, which either spends its notes or frees them.
    /// `required` is what the spend needed, or `None` when no note was free, so none was priced.
    /// `available + held` may still fall short of it. Raised in place of
    /// [`Self::ShieldedInsufficientBalance`] and [`Self::ShieldedNoUnspentNotes`] before anything
    /// is reserved or sent.
    #[error("{}", shielded_balance_held_message(*.available, *.held, *.required))]
    ShieldedBalanceHeld {
        available: u64,
        held: u64,
        required: Option<u64>,
    },

    /// A spend run against a `ShieldedSpendPlan` selected different notes, or a
    /// different fee, than the plan: the wallet's notes changed since it was made (a sync
    /// added or spent one, or another spend reserved one), or the spend is priced at another
    /// protocol version than the plan.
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

    /// The keys of an identity create, which the network admits at its protocol version, need a
    /// newer protocol version than the one this SDK builds the transition at (`sdk_version`): an
    /// SDK pinned below the version that brought one of their key types. The SDK would refuse to
    /// build the create once the identity is funded, so it is refused before anything is funded or
    /// sent. The keys are not swapped for a set the SDK can build, which the network may refuse. A
    /// retry does not lift it: only raising or removing the SDK's version pin does.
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

    /// Platform's rules for the keys of a new identity, at the protocol version the network
    /// runs, refuse these keys: a key type the network does not admit yet, or a key structure
    /// its check refuses. The message names the version and Platform's reason. A fresh create
    /// is refused before anything is funded or sent, so nothing was charged. A create whose
    /// asset lock was already funded (a resumed lock, or one whose wait for its proof crossed
    /// a protocol upgrade) is refused by the check made again before submitting, and is
    /// reported with that lock's class: `LockHeld` with the lock while it can still fund a
    /// registration, which the host resumes with another set of keys, and `MaybeSent` with no
    /// lock otherwise, where the host reconciles the payment it has. Neither is a reason to
    /// fund a second lock. A retry of the same keys meets the same refusal.
    #[error("{0}")]
    NewIdentityKeysRefused(String),

    /// The data contract the network holds closes this document type to new documents (its
    /// `creationRestrictionMode` is "no creation allowed"), so the network would refuse the
    /// create, and a create of a public type is a refusal the network charges for. DashPay
    /// keeps `contactRequest` and `privateContactRequest` open at protocol version 16 and is
    /// expected to close them in a later version, once Core pays post-quantum addresses. The
    /// wallet reads the rule from the contract and refuses before anything is signed, paid or
    /// sent.
    /// A retry meets the same refusal for as long as the contract closes the type.
    #[error(
        "document type {document_type_name} of data contract {contract_id} takes no new \
         documents; nothing was signed or sent"
    )]
    DocumentTypeClosedToNewDocuments {
        contract_id: Identifier,
        document_type_name: String,
    },

    /// Platform's rules for an identity's keys, at the protocol version the network runs,
    /// refuse a key an identity update adds, or the limits a key limits update would leave a
    /// key with: a key type that may no longer be added (an `ECDSA_HASH160` key from protocol
    /// version 16), a temporary classical key whose total budget or expiry is beyond what
    /// such a key may carry, or a key whose expiry has already passed. The network charges for
    /// refusing an expiry that is too late. The wallet asks Platform's own check and reads the
    /// bounds from the version's tables, and refuses before anything is signed or sent, so
    /// nothing was charged. The message names the key and the reason. A retry of the same
    /// change meets the same refusal; an expiry refused for the age of the last proved block
    /// time passes once the identity is refreshed.
    #[error("{0}")]
    IdentityKeysUpdateRefused(String),

    /// The wallet does not disable a key an identity update names: the last full authentication
    /// key of a security level, or the last transfer key that can sign. Client policy, refused
    /// before a nonce is taken or anything is signed.
    #[error(transparent)]
    IdentityKeyDisableRefused(#[from] KeyDisableRefusal),

    /// The keys of a new identity include the classical DashPay pair (`key_ids`): an
    /// `ECDSA_SECP256K1` ENCRYPTION or DECRYPTION key bound to DashPay's `contactRequest`
    /// documents, which a new identity no longer registers where the network has the key
    /// exchange contract (from protocol version 16). There the keys for key exchanges fill its
    /// create, and it adds the pair afterwards by identity update
    /// (`IdentityWallet::classical_dashpay_key_slot`). Platform still admits the pair; the
    /// wallet refuses it, before anything is funded or sent, on every way it creates an
    /// identity. A retry of the same keys meets the same refusal: the host registers the
    /// identity without them. An identity that already holds the pair keeps it, and an identity
    /// update is not checked.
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
    ///
    /// The catch-up of an interrupted lock withholds the relay too, and returns no error: a host
    /// reads [`AssetLockStuckReason::BelowMinimum`](crate::AssetLockStuckReason::BelowMinimum).
    ///
    /// A new DashPay invitation voucher below `IdentityWallet::invitation_minimum_duffs_now` is
    /// refused the same way, before it is funded (`IdentityWallet::create_invitation`): a claim
    /// pays the registration from the voucher alone.
    #[error(
        "An identity registering these keys needs a lock of at least {minimum_duffs} duffs; a \
         lock of {funding_duffs} duffs was refused, and this call did not relay it"
    )]
    IdentityFundingBelowMinimum {
        funding_duffs: u64,
        minimum_duffs: u64,
    },

    /// An identity registration resumed from the tracked registration lock at `out_point` named
    /// the identity slot `requested_identity_index`, but the lock was built for the registration
    /// of slot `recorded_identity_index` (its registration index). A lock pays the registration
    /// of the slot it was built for, so its identity, keys and local record go with that slot.
    /// Refused before the lock was relayed or anything was signed, as the role check of an
    /// existing lock refuses it: nothing was sent by this call and the lock stays tracked. The
    /// host resumes it with the recorded slot and the keys the wallet derives there. A retry of
    /// the same slot meets the same refusal.
    #[error(
        "Asset lock {out_point} funds the registration of identity slot \
         {recorded_identity_index}, not {requested_identity_index}: resume it with the slot it \
         was built for"
    )]
    AssetLockRegistrationSlotMismatch {
        out_point: dashcore::OutPoint,
        recorded_identity_index: u32,
        requested_identity_index: u32,
    },

    /// The keys of an identity registration resumed from the tracked lock at `out_point` are not
    /// all keys this wallet derives at slot `identity_index`: `key_ids` are those that are not
    /// (derived at another slot or key id, of a type the wallet does not derive, or not from
    /// this wallet's seed). Checked against the wallet's seed before the lock was relayed or
    /// anything was signed, so a funded lock never registers the keys of another slot. The lock
    /// stays tracked and is named as held while a resume can take it on: the host derives the
    /// keys at the lock's slot again and resumes with them. A retry of the same keys meets the
    /// same refusal.
    #[error(
        "The keys {key_ids:?} are not the keys this wallet derives at identity slot \
         {identity_index}, the slot asset lock {out_point} registers; nothing was sent: resume \
         it with the keys derived at that slot"
    )]
    IdentityKeysNotDerivedAtSlot {
        out_point: dashcore::OutPoint,
        identity_index: u32,
        key_ids: Vec<KeyID>,
    },

    /// The keys of a new identity were being stored by the host when their wallet was removed,
    /// or re-created under its id, after the handle they came through was taken.
    #[error(
        "wallet {0} was removed or re-created while the new identity's keys were being stored; \
         no further key was stored"
    )]
    WalletRemovedBeforeKeysStored(String),

    /// The wallet's storage backend does not store and restore `P2pqkh` platform addresses
    /// (`PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES`), so the wallet holds none and
    /// takes no seed to derive any: an address the backend does not store is one a restarted
    /// wallet no longer watches. A retry does not lift it: only a backend that stores them
    /// does.
    #[error(
        "this wallet's storage does not keep post-quantum (P2PQKH) platform addresses, so none \
         was derived"
    )]
    P2pqkhAddressStorageUnsupported,

    /// The store of pending operations (operations sent whose outcome is not known yet) failed.
    /// What depended on it was not done: a wallet whose records could not be removed is not
    /// removed, and an operation that could not be recorded is not sent.
    #[error("pending operation store: {0}")]
    PendingOperationStore(String),

    /// An earlier operation of this wallet was sent and its outcome is not known yet, and this
    /// request is the same operation or spends from a resource the earlier one holds (a Platform
    /// address whose nonce it signed). Nothing was signed or sent for this request. The wallet
    /// looked for the earlier operation's outcome, and sent its bytes again if it may still
    /// execute, before refusing: the request goes through once the earlier one has settled. One
    /// this build cannot read never settles, and the request goes through once the user gives up
    /// on it.
    #[error(
        "an earlier operation ({operation}) is still in progress and its outcome is not known \
         yet; nothing was sent for this request. Try again once it has settled"
    )]
    PendingOperationInProgress {
        /// The id of the earlier operation.
        operation: String,
    },

    /// An earlier request for this same operation, whose outcome was not known, was found to
    /// have executed. Nothing new was signed or sent: the caller asked again without knowing
    /// the first request went through, and sending again would pay twice. The wallet's state
    /// now shows the earlier result; the same request made again is a new operation.
    #[error(
        "the earlier request ({operation}) for this operation was found to have executed; \
         nothing new was sent. Check the result before asking again"
    )]
    EarlierOperationExecuted {
        /// The id of the earlier operation.
        operation: String,
    },

    /// An earlier request for this same operation, whose outcome was not known, was closed while
    /// this request was being admitted with nothing to show whether it executed: what it spends
    /// (the nonces it signed) was used up, and for as long as the wallet kept asking no read
    /// showed whether by that request or by another spend. It may have executed. Nothing new was
    /// signed or sent: the caller asked again without knowing that, and sending again could pay
    /// twice. The refusal is made once: the earlier record is closed, so the same request made
    /// again is a new operation and goes ahead.
    #[error(
        "an earlier request ({operation}) for this operation may have executed: what it spends \
         was used up, and the wallet cannot tell whether by that request. Nothing new was signed \
         or sent. Check the balance, then ask again if it is still needed"
    )]
    EarlierOperationUnattributed {
        /// The id of the earlier operation.
        operation: String,
    },

    /// A pending operation could not be abandoned: the wallet holds no such open operation,
    /// the operation is not one that can be given up on (it is being signed now, or its
    /// outcome is already known), the caller did not acknowledge that the operation may
    /// have executed or may still execute, or the wallet could not write what giving up
    /// leaves in its state. The operation is as it was.
    #[error("pending operation {operation} was not abandoned: {reason}")]
    PendingOperationNotAbandoned {
        /// The id of the operation.
        operation: String,
        /// Why it was not abandoned.
        reason: String,
    },

    /// A Platform Payment-account shield cannot be represented from the
    /// wallet's deterministic address-input set at the requested amount.
    #[error("Platform shield capacity exceeded: available {available}, required {required}")]
    PlatformShieldCapacityExceeded { available: u64, required: u64 },

    #[error("Shielded build error: {0}")]
    ShieldedBuildError(String),

    /// A shielded transition (a shield from Platform addresses, or a spend that consumes notes)
    /// never left the wallet: its broadcast was refused before anything was sent. It can never
    /// execute, so a spend's notes are released, its saved record retired, and the caller may
    /// retry. Once a dispatch may have reached a node the outcome is
    /// [`Self::ShieldedSpendUnconfirmed`] (or [`Self::ShieldedBroadcastUnconfirmed`]) instead.
    ///
    /// A shield from an identity or from Platform addresses that was sent and is proved not to have
    /// executed reads the same. One a block holds with an error paid its fee, so it comes in
    /// [`Self::PaymentAlreadyDispatched`].
    #[error("Shielded broadcast failed: {0}")]
    ShieldedBroadcastFailed(String),

    /// A shielded spend's broadcast failed in a way that does not prove the transition was never
    /// delivered, so it may still execute. None of this crate's spends returns it: a note spend
    /// that may have been delivered reports [`Self::ShieldedSpendUnconfirmed`], its notes and
    /// redrive record kept. A payment a caller makes for a private contact request (the `pay` a
    /// private send or accept takes) may return it, and is then handled as unconfirmed, never as
    /// failed: the request stays pending and its pair held, as for one paid for and not read back,
    /// and the FFI reports it as `ErrorShieldedSpendUnconfirmed` (18), so a host does not pay
    /// again.
    #[error("Shielded broadcast failed, but may have been delivered: {0}")]
    ShieldedBroadcastMaybeDelivered(String),

    /// The shielded identity-create transition was broadcast and accepted by the relay, or may
    /// have been delivered, but the SDK could not confirm its execution result (a broadcast
    /// attempt that failed in transport, an endpoint's refusal or verdict, a result-proof
    /// fetch/verify failure). The identity with `identity_id` may
    /// already exist on chain, so the caller must NOT treat it as unregistered: the slot stays held
    /// against re-submission and the spent notes' reservations are left in place, with the
    /// recovery record saved before the broadcast (kept until a scan sees them spent or
    /// the spend is proved never to execute). `reason` carries the underlying SDK error for
    /// diagnostics, `refusal` a node's refusal as for [`Self::ShieldedSpendUnconfirmed`].
    #[error(
        "Shielded broadcast succeeded but its execution result could not be confirmed; \
         identity {identity_id} may already exist on chain — do not re-submit \
         (a later sync shows it if it was created): {reason}"
    )]
    ShieldedBroadcastUnconfirmed {
        identity_id: Identifier,
        reason: String,
        refusal: Option<Box<ConsensusError>>,
    },

    /// The shielded identity create (Type 20) did not create its identity and can never execute,
    /// as proven reads show: every nullifier it spends is spent at or before
    /// `consumed_by_height`, and the identity `identity_id` is absent at a height at or above it.
    /// The notes stay reserved and the create's recovery record is kept, as for an unconfirmed
    /// create, until a scan sees the notes spent. The error describes what the reads proved, not
    /// what history shows: the activity row stays as for an unconfirmed create, and a scan may
    /// confirm it from the outputs the paid failure path appends. Nothing is to be re-submitted.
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
    #[error(
        "Another shielded tip is being sent, or an earlier shielded payment to this recipient \
         is unresolved; this tip was not sent. Wait for shielded sync, then check whether the \
         earlier payment was made before sending again"
    )]
    ShieldedTipPending,

    /// A shielded transfer, or a payment into the pool for the recipient of one, was refused
    /// before anything was selected, built or sent: an earlier shielded transfer from this wallet
    /// is still on file with its outcome not known (it may have been sent, and may still execute),
    /// another one is being sent, or a saved shielded spend of the wallet does not read, so what
    /// it pays is not known. This call sent nothing. The hold is the wallet's
    /// (`wallet::shielded::transfer_hold`): it ends when a shielded sync sees the earlier transfer
    /// executed or proves it can never execute.
    #[error(
        "An earlier shielded transfer from this wallet is not settled: it is being sent, or it \
         may have been sent and its outcome is not known yet. This payment was not sent. Wait \
         for shielded sync, then check the earlier transfer in the shielded history before \
         sending again"
    )]
    ShieldedTransferUnresolved,

    /// A bounded shielded balance read did not finish within its wait: the wallet's state or its
    /// shielded store was held, by a scan for instance. Nothing failed and nothing changed: the
    /// caller keeps the state it last read and reads again later.
    #[error(
        "The shielded balance could not be read now: the wallet was busy; nothing was read. \
         Read it again later"
    )]
    ShieldedBalanceBusy,

    /// A stored state could not be loaded into the running wallet now: its platform address state
    /// was in use, by a balance sync pass for instance, which holds it for as long as it talks to
    /// the network. The load did not wait for it. Nothing was read into the wallet and nothing
    /// changed: the caller loads again later.
    #[error(
        "The stored platform address state could not be loaded now: the wallet's platform \
         address state was in use, by a balance sync for instance; nothing was loaded. Load \
         it again later"
    )]
    PlatformAddressStateBusy,

    /// A shielded tip was reviewed or sent for a username the caller expects to belong to
    /// `expected` (a saved contact's identity), and the name resolves to `resolved` instead: the
    /// name moved to another identity. Nothing was sent. The user picks the recipient again; a tip
    /// to the name's new owner is started from the name, not from the contact.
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

    /// A contact request was to be sent from a scanned contact code to `expected`, the identity its
    /// user was asked about, and the code's username resolves to `resolved` instead. Nothing was
    /// sent, paid or recorded. The user is asked again, about the identity the name belongs to now.
    #[error(
        "The username of this contact code now belongs to identity {resolved}, not to the expected \
         identity {expected}; the contact request was not sent"
    )]
    ContactCodeRecipientMismatch {
        /// The identity the caller expected the code's username to belong to.
        expected: Identifier,
        /// The identity the username resolves to.
        resolved: Identifier,
    },

    /// A shielded tip was reviewed or sent for `username`, and no DPNS name
    /// of that label exists. Nothing was sent. Not
    /// [`Self::DpnsNameNotFound`], which the name-trading lookups return.
    #[error("The username '{username}' was not found; this tip was not sent")]
    ShieldedTipNameNotFound {
        /// The username as the caller passed it, trimmed.
        username: String,
    },

    /// A shielded tip was reviewed or sent for `username`, and the identity
    /// the name resolves to has no DashPay profile, or its profile publishes
    /// no shielded address or one that is not valid. Proven by the profile
    /// read: a read that failed keeps its own error. Nothing was sent.
    #[error(
        "The username '{username}' has no DashPay profile with a valid shielded address; \
         this tip was not sent"
    )]
    ShieldedTipNoShieldedAddress {
        /// The username as the caller passed it, trimmed.
        username: String,
    },

    /// A shielded tip was sent against a reviewed recipient, and the name now
    /// resolves to another recipient: another identity, another shielded
    /// address, or both. Nothing was sent. The user reviews and confirms the
    /// payment again. When the caller names the identity it expects (a saved
    /// contact's), a name that moved to another identity is
    /// [`Self::ShieldedTipRecipientMismatch`] instead, so this one then means
    /// another address of the same identity.
    ///
    /// Compared with the recipient the user just reviewed, so only a send
    /// returns it. A review compares with the recipient last confirmed for
    /// the name and reports a difference in its result
    /// (`ShieldedTipRecipientChange::Changed`), not as an error.
    #[error(
        "The tip recipient changed; review and confirm the payment again. This tip was not sent"
    )]
    ShieldedTipRecipientChanged,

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
    /// shield from an identity or from Platform addresses spends no notes: it is a pending
    /// operation of the wallet, whose record is closed once proved reads show its outcome.
    /// `reason` carries the underlying SDK error for diagnostics.
    ///
    /// `refusal` is set when the only node the transition was sent to refused it: the reason to
    /// show the user, read through [`Self::consensus_error`]. It is that node's word and not a
    /// proof, so the payment stays `MaybeSent` and its notes stay reserved. A refusal the result
    /// wait reported is in `reason` alone: that transition was admitted and may still execute.
    #[error(
        "Shielded {operation} was submitted but its execution result could not be \
         confirmed; it may already be executed on chain — do not re-submit \
         (a sync can confirm it, but not seeing it yet does not prove it failed): {reason}"
    )]
    ShieldedSpendUnconfirmed {
        operation: &'static str,
        reason: String,
        refusal: Option<Box<ConsensusError>>,
    },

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
    ShieldedSpendNotExecuted { operation: &'static str },

    /// The host's dispatch hook refused a shielded spend before its first
    /// broadcast (`wallet::shielded::dispatch::ShieldedDispatch`). Nothing was
    /// sent: the spend's record was retired and its notes released.
    #[error("Shielded spend was not sent: {reason}")]
    ShieldedDispatchRefused { reason: String },

    /// A masternode (evonode) identity credit withdrawal was broadcast and accepted, or may have
    /// been delivered, but its execution result could not be confirmed (a broadcast attempt that
    /// failed in transport, an endpoint's refusal or consensus verdict, which no proof backs, a
    /// proof of the identity's balance alone, which does not show that the withdrawal executed, a
    /// result-proof fetch/verify failure or a timeout). The claim may already have executed, or may
    /// still execute, and the SDK's identity-nonce cache was bumped for it, so re-submitting could
    /// execute a SECOND withdrawal with the next nonce. Callers must NOT retry until they have
    /// re-read the identity's claimable balance (and the payout) and reconciled the outcome.
    /// `reason` carries the underlying SDK error for diagnostics.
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

    /// A background sync pass did not drain within its quiesce budget, so the operation that
    /// required a "no more persister stores" barrier (manager shutdown, a sync-state
    /// reset) aborted fail-closed. The wedged pass may still fire persistence / event
    /// callbacks; the host must keep its callback context alive and must not commit any wipe it was
    /// about to pair with this call. Also returned by SPV start, stop and storage clear while an
    /// SPV teardown is still running: stop SPV again. And by a platform address sync-state reset
    /// that found a wallet being registered under an id it was to reset, with no handle published
    /// to reset it through yet. In that case, unlike the others, part of the work was done: the
    /// wallets the reset could reach are reset in memory, and in their store where the backend
    /// implements the reset, and that one is not. The host still must not commit its paired wipe,
    /// and resets again once the registration has finished. FFI mirror:
    /// `PlatformWalletFFIResultCode::ErrorShutdownIncomplete`.
    #[error("Background sync did not quiesce: {0}")]
    ShutdownIncomplete(String),

    #[error("Shielded commitment tree update failed: {0}")]
    ShieldedTreeUpdateFailed(String),

    #[error("Shielded store error: {0}")]
    ShieldedStoreError(String),

    /// No checkpoint of the local commitment tree covers a note selected for a
    /// shielded spend yet: the note's position was appended after the latest
    /// checkpoint (a sync pass that appended and stopped before checkpointing),
    /// or a restarted scan has not reached it.
    #[error("Shielded Merkle witness unavailable: {0}")]
    ShieldedMerkleWitnessUnavailable(String),

    /// No Platform-recorded anchor covers the notes selected for a shielded
    /// spend, so the wallet cannot build a proof Platform will accept.
    ///
    /// Platform records one commitment-tree anchor per block, but an index-chunk sync routinely
    /// leaves the wallet's tree mid-block, so the current (depth-0) root is frequently a value
    /// Platform never recorded. This variant is **retryable**: it is returned *before* any
    /// broadcast, the note reservations are released by the caller's generic error path, and the
    /// next shielded sync advances the tree onto a recorded boundary. `0` carries a human-readable
    /// reason.
    #[error("Shielded spend cannot use a Platform-recorded anchor: {0}")]
    ShieldedNoRecordedAnchor(String),

    #[error("Shielded key derivation failed: {0}")]
    ShieldedKeyDerivation(String),

    #[error("Shielded sub-wallet not bound: call bind_shielded first")]
    ShieldedNotBound,

    /// A shielded spend's `*_with_keyset` entry point was handed an Orchard
    /// keyset that does not match `account`'s bound keys, so it was refused
    /// before anything was parsed, built, proven or written. The keyset may
    /// come from another seed, account or network, or be inconsistent in its
    /// own fields: nothing was reserved or recorded, and the spend can be
    /// retried with the account's own keyset.
    #[error("Shielded keyset does not match the bound keys for shielded account {account}")]
    ShieldedKeysetMismatch { account: u32 },

    /// The wallet has no durable store for the batches it signs, so a signed batch would
    /// leave nothing that outlives the process to hold its attempts and nonces until a proof
    /// resolves it. Refused before anything is reserved or signed. Every wallet of a manager
    /// keeps its batches in the shielded store once
    /// `PlatformWalletManager::configure_shielded` has succeeded, with no shielded binding. In
    /// any build, with or without the `shielded` feature, a host can attach a durable store of
    /// its own instead (`PlatformWallet::set_pending_batch_store`).
    #[error(
        "Signing a batch needs a durable pending-batch store, so the signed batch outlives a \
         restart: configure shielded support on the wallet manager or attach a store"
    )]
    PendingBatchStoreUnavailable,

    /// A failed proof check or settlement leaves the earlier signed batch in doubt.
    #[error("{0}")]
    PendingBatchResolution(#[source] Box<PlatformWalletError>),

    /// A shielded spend would need more notes than one transition can spend while it still fits the
    /// protocol's size and action limits. Refused before anything was reserved or proved. Covering
    /// the amount takes fewer, larger notes: a shielded transfer to the wallet itself merges them.
    #[error(
        "Shielded spend needs {required_notes} notes but one transition spends at most \
         {max_notes}: merge notes with a shielded transfer to this wallet first"
    )]
    ShieldedTooManyNotes {
        required_notes: usize,
        max_notes: usize,
    },

    /// This SDK builds and signs at protocol version `sdk_version`, but a verified answer shows the
    /// network runs `network_version`. A transition whose signature binds what a protocol version
    /// binds (a token pool transition paying from the credit pool) is refused by the other, so it
    /// was refused before anything was reserved or proved.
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

    /// The token's configuration could not be read: its contract did not fetch or verify, is not on
    /// Platform, or has no token at the position. Unlike [`Self::TokenShieldedPoolDisabled`] this
    /// says nothing about the token, and a retry may succeed. Refused before anything was reserved.
    #[error("Configuration of token {token_id} could not be read: {reason}")]
    TokenConfigurationUnavailable {
        token_id: Identifier,
        reason: String,
    },

    /// The token's configuration does not let the identity mint into the token's shielded pool by
    /// itself: its manual minting rule names someone else or a group, or the token mints to a fixed
    /// destination only. Both are read from the token's verified configuration with the protocol's
    /// own rule, so the identity is not charged for a mint Platform would refuse. Refused before
    /// anything was reserved or proved.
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

    /// A masternode vote was refused because none of this wallet's `ProviderVotingKeys` has the
    /// hash the masternode registered as its voting key. Raised before anything is signed or sent,
    /// so nothing left the wallet. Not retryable with this wallet: the vote needs the wallet (or
    /// the key) the masternode's voting address belongs to.
    #[error(
        "This wallet does not hold the masternode's voting key (hash160 {}); nothing was signed \
         or sent",
        hex::encode(voting_key_hash)
    )]
    MasternodeVotingKeyNotInWallet { voting_key_hash: [u8; 20] },

    /// A key exchange was not written: the shielded account that would pay
    /// for it (`account`) has no currently spendable notes in its local
    /// ledger, as of a note scan completed in this process (not as of the
    /// chain's tip). One whose unspent notes pending spends have reserved
    /// gives [`Self::ShieldedBalanceHeld`] instead, and one that shows none
    /// before such a scan [`Self::KeyExchangeShieldedBalanceNotKnown`].
    /// Raised before anything is sealed, signed or sent, so nothing left the
    /// wallet. Not retryable as it is: shield funds into the account before
    /// trying again.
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
         be read again yet: {}; nothing was signed or sent",
        not_yet_reopened_reason(*.block_height, *.proved_at_height)
    )]
    KeyExchangeSecretNotYetReopened {
        owner_id: Identifier,
        bucket: u8,
        position: u64,
        block_height: u64,
        proved_at_height: Option<u64>,
    },

    /// The secret of a key exchange `owner_id`'s book does not keep was asked for: the exchange
    /// was handed out (by `IdentityWallet::find_key_exchange`, say) from a book the wallet has
    /// replaced since, the identity removed and loaded again, or the book never kept it. It is
    /// named by where its entry is, never by its id. Raised before the store or the network is
    /// asked, and before anything is sealed, signed or sent. Retryable: once a key exchange
    /// sync has read the new book, find the exchange again.
    #[error(
        "Identity {owner_id} does not keep the key exchange at position {position} of bucket \
         {bucket}; nothing was signed or sent"
    )]
    KeyExchangeNotKept {
        owner_id: Identifier,
        bucket: u8,
        position: u64,
    },

    /// A key exchange was not written: `identity`, the wallet's identity that
    /// would write it, holds no `ECDSA_P384` key that signs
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
    /// the wallet allows, the signing key read is behind another proof
    /// of the send, or it is before the block of an exchange the wallet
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

    /// The writer's signing key was absent, changed or no longer usable at
    /// hand-over, or the recipient's key expired. Nothing was paid or sent.
    /// Retryable: the next send reads the keys again and uses those in force.
    #[error(
        "Key {key_id} of identity {identity} stopped being in force while the key exchange was \
         signed; nothing was sent"
    )]
    KeyExchangeKeyNoLongerInForce { identity: Identifier, key_id: KeyID },

    /// A key exchange was not written: the network turned ECDSA P-384 off
    /// (the `KeyTypeEcdsaP384` emergency switch) in a block of time
    /// `off_since_ms`, and every reader refuses an exchange appended from
    /// that time on, so the entry would be paid for and never accepted.
    /// Raised before anything is paid or sent. Not retryable: off is
    /// latched, and exchanges start again only with a later entry format.
    #[error(
        "ECDSA P-384 was turned off at {off_since_ms}, and no reader accepts a key exchange \
         appended after that; nothing was paid or sent"
    )]
    KeyExchangeSigningTurnedOff { off_since_ms: u64 },

    /// A contact request through a key exchange was not written: `sender` has
    /// sent `recipient` as many as the version in an account reference can
    /// number, so none is left for another one. Raised before anything is
    /// signed or paid. Not retryable: what follows the last version is not
    /// decided. The requests sent before stay as they are.
    #[error(
        "{sender} sent {recipient} every contact request through a key exchange it can: the \
         versions of its account reference are used up; nothing was signed or sent"
    )]
    KeyExchangeRequestsUsedUp {
        sender: Identifier,
        recipient: Identifier,
    },

    /// A key exchange was not written: the `KeyTypeEcdsaP384` emergency
    /// switch was proved, not off, only at `proved_at_height`, a block before
    /// `needed_height`, the latest block anything the send read was proved
    /// at (its identities, and its reading of the key exchange buckets). The
    /// switch may have gone off in between, and an exchange written then is
    /// refused by every reader. The switch was read once more first. Raised
    /// before anything is paid or sent. Retryable: the node that served the
    /// switch is behind.
    #[error(
        "The ECDSA P-384 switch was proved at height {proved_at_height}, before height \
         {needed_height} the send's other reads were proved at; nothing was paid or sent"
    )]
    KeyExchangeSigningCutOffStale {
        proved_at_height: u64,
        needed_height: u64,
    },

    /// The wallet could not prove the ECDSA P-384 switch again after signing.
    /// Nothing was paid or sent. A retry can obtain a new proof.
    #[error("could not refresh the ECDSA P-384 switch before paying for a key exchange: {source}")]
    KeyExchangeSigningCutOffRefreshFailed {
        #[source]
        source: dash_sdk::Error,
    },
}

fn joined(out_points: &[dashcore::OutPoint]) -> String {
    let out_points: Vec<String> = out_points.iter().map(ToString::to_string).collect();
    out_points.join(", ")
}

/// Which read of a lost key exchange copy was behind its block: the owner's identity proof, at
/// `proved_at_height`, or the page of its entry.
fn not_yet_reopened_reason(block_height: u64, proved_at_height: Option<u64>) -> String {
    match proved_at_height {
        Some(height) => format!(
            "the identity is proved only at height {height}, below the exchange's block \
             {block_height}"
        ),
        None => format!("the node serving its entry is behind its block {block_height}"),
    }
}

impl From<InvitationError> for PlatformWalletError {
    fn from(error: InvitationError) -> Self {
        match error {
            // Keeps the SDK's "invalid invitation: " subject.
            invalid @ InvitationError::Invalid(_) => Self::InvalidIdentityData(invalid.to_string()),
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
    pub(crate) fn identity_failure<Source: Display>(
        context: &'static str,
    ) -> impl Fn(Source) -> Self {
        move |error| Self::InvalidIdentityData(format!("{context}: {error}"))
    }

    /// The error a signed write's SDK failure ends with: the SDK error itself when it carries
    /// Platform's verdict, an unconfirmed submission or a signer's key-unavailable report
    /// ([`preserve_platform_verdict_or`]), otherwise `context` and the SDK error as text.
    pub(crate) fn signed_write_failure(context: &'static str) -> impl Fn(dash_sdk::Error) -> Self {
        move |error| preserve_platform_verdict_or(error, Self::identity_failure(context))
    }

    pub(crate) fn persistence_failure<Source: Display>(
        context: &'static str,
    ) -> impl Fn(Source) -> Self {
        move |error| Self::Persistence(format!("{context}: {error}"))
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn shielded_store(error: impl Display) -> Self {
        Self::ShieldedStoreError(error.to_string())
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn shielded_build(error: impl Display) -> Self {
        Self::ShieldedBuildError(error.to_string())
    }

    /// The shielded send `operation` that the first node it reached refused. The host reads it as
    /// possibly sent, and shows the refusal as the reason.
    #[cfg(feature = "shielded")]
    pub(crate) fn shielded_refused_on_arrival(
        operation: &'static str,
        refusal: &dash_sdk::Error,
    ) -> Self {
        Self::ShieldedSpendUnconfirmed {
            operation,
            reason: format!("the node it was sent to refused it: {refusal}"),
            refusal: refusal.consensus_error().cloned().map(Box::new),
        }
    }

    /// This error of the shielded send `operation`. One whose outcome is not known reads as every
    /// shielded send reports it ([`Self::ShieldedSpendUnconfirmed`]): possibly sent, and not to be
    /// sent again. Other errors are kept.
    #[cfg(feature = "shielded")]
    pub(crate) fn of_shielded_send(self, operation: &'static str) -> Self {
        match self {
            Self::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(source)) => {
                Self::ShieldedSpendUnconfirmed {
                    operation,
                    reason: source.to_string(),
                    refusal: None,
                }
            }
            error => error,
        }
    }

    /// A persister `load` failed.
    pub fn from_load_failure(source: crate::changeset::PersistenceError) -> Self {
        Self::PersisterLoad(source)
    }

    /// A persister `store` failed. See [`Self::from_load_failure`] for why no
    /// blanket conversion exists.
    pub fn from_store_failure(source: PersistenceError) -> Self {
        Self::PersisterStore(source)
    }

    /// Restoring persisted platform-address state failed. Boxes `source`, so
    /// callers never write `Box::new`.
    pub fn from_restore_failure(source: PlatformWalletError) -> Self {
        Self::PersisterRestore(Box::new(source))
    }

    /// A token state transition failed in the SDK.
    pub fn token_operation_failed(operation: &'static str, source: dash_sdk::Error) -> Self {
        preserve_signer_key_unavailable_or(source, |source| Self::TokenOperationFailed {
            operation,
            source,
        })
    }

    /// The typed consensus error carried by this error or by the source of its delivery wrapper
    /// ([`Self::PaymentAlreadyDispatched`], [`Self::RefusedBeforeDispatch`]).
    ///
    /// It says why, not whether the payment was sent: under [`PaymentDelivery::MaybeSent`] it can
    /// be one node's unproved refusal. Read [`Self::payment_delivery`] for that.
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
            Self::InvitationVoucherTooSmall { rejection, .. } => claim_verdict(rejection),
            Self::ShieldedSpendUnconfirmed { refusal, .. }
            | Self::ShieldedBroadcastUnconfirmed { refusal, .. } => refusal.as_deref(),
            _ => None,
        }
    }

    /// The SDK error a [`ContextProvider::get_quorum_public_key`] backed by
    /// [`SpvRuntime::get_quorum_public_key`] reports for this lookup failure.
    /// An unavailable list or an unverified key says nothing about the node
    /// that named the quorum.
    ///
    /// [`ContextProvider::get_quorum_public_key`]: dash_sdk::platform::ContextProvider::get_quorum_public_key
    ///
    /// [`SpvRuntime::get_quorum_public_key`]: crate::SpvRuntime::get_quorum_public_key
    pub fn quorum_lookup_context_error(&self) -> ContextProviderError {
        match self {
            Self::QuorumHistoryNotCovered(height) => {
                ContextProviderError::QuorumHistoryNotCovered(*height)
            }
            Self::QuorumNotVerified { .. } | Self::MasternodeListUnavailable(_) => {
                ContextProviderError::QuorumSourceUnavailable(self.to_string())
            }
            _ => ContextProviderError::Generic(self.to_string()),
        }
    }

    /// Whether the payment this error ended may have left the wallet.
    ///
    /// The answer hosts act on after a failed payment (Core asset-lock funding, identity top-up,
    /// Platform address transfer and withdrawal, shielded spend and shield):
    /// [`PaymentDelivery::NotSent`] leaves nothing of this attempt to wait for (an earlier payment
    /// it was refused for may still have to settle), [`PaymentDelivery::MaybeSent`] waits for sync
    /// and never offers a second payment, and [`PaymentDelivery::LockHeld`] names the tracked asset
    /// lock the payment goes on from (resume it, never fund a new one). An error raised before
    /// anything was dispatched is `NotSent` by construction; one raised after a dispatch follows
    /// what the dispatches proved (the crate-private `BroadcastDelivery`), so only "never left the
    /// wallet", or a proof that it can never execute and paid nothing, reads as `NotSent`. A proof
    /// of nonexecution that leaves a payment possible (a shielded identity create whose inputs are
    /// consumed, which Platform's paid failure path may have charged) is `MaybeSent`. A variant
    /// whose producers do not all prove the payment never left — a stringly catch-all reached both
    /// before and after a broadcast, an SDK error, a consensus verdict (no proof backs an
    /// endpoint's answer) — is `MaybeSent`.
    ///
    /// Defined for every variant, so a payment never ends without a class. For an operation that
    /// moves no money the answer is still sound (such operations raise their errors before any
    /// payment) but carries no meaning. Read from the one classification of every variant, the
    /// crate-private `class`: a new variant does not compile until it is given a class there.
    pub fn payment_delivery(&self) -> PaymentDelivery {
        self.class().delivery()
    }

    /// Whether hosts show this error as Platform's refusal: see [`is_platform_refusal`].
    pub fn is_platform_refusal(&self) -> bool {
        is_platform_refusal(self.payment_delivery(), self.consensus_error().is_some())
    }

    /// This error as a refusal proven before the payment's first dispatch: a variant classed as
    /// possibly sent becomes [`Self::RefusedBeforeDispatch`] (`NotSent`, not retryable), keeping
    /// its diagnostic and FFI code. A `NotSent` error is kept, and so is an error that already
    /// records a dispatch ([`Self::PaymentAlreadyDispatched`] or a held lock): this only adds
    /// evidence of non-dispatch, it never erases evidence of one.
    pub(crate) fn before_dispatch(self) -> Self {
        match (&self, self.payment_delivery()) {
            (Self::PaymentAlreadyDispatched { .. }, _)
            | (_, PaymentDelivery::NotSent | PaymentDelivery::LockHeld(_)) => self,
            (_, PaymentDelivery::MaybeSent) => Self::RefusedBeforeDispatch {
                source: Box::new(self),
            },
        }
    }

    pub(crate) fn after_dispatch(self) -> Self {
        match self.payment_delivery() {
            PaymentDelivery::NotSent => Self::PaymentAlreadyDispatched {
                held_lock: None,
                source: Box::new(self),
            },
            PaymentDelivery::MaybeSent | PaymentDelivery::LockHeld(_) => self,
        }
    }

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

    /// The tracked asset lock this error leaves held, when it names one: the lock exists and may be
    /// on the network, and the payment goes on by resuming it rather than by funding a new one.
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
    /// Never where the payment may have left the wallet ([`PaymentDelivery::MaybeSent`]). Never
    /// where it holds a tracked asset lock ([`PaymentDelivery::LockHeld`]) either: running the
    /// operation again would fund a second payment while the first lock stays resumable. That
    /// payment goes on only by resuming [`Self::held_asset_lock`], which a host reads from the
    /// delivery, not from this flag. Under [`PaymentDelivery::NotSent`], only for the failures the
    /// same call can get past by running again: a commitment tree not yet at a recorded anchor, a
    /// shielded broadcast refused before it was sent, a drain that ran out of budget, a
    /// private-contact store read that did not finish, an identity read before signing that
    /// Platform did not answer, and a persister the store calls transiently unavailable. Never for
    /// a request another payment blocks (`NotSent`, but running it again meets the same refusal):
    /// the host waits for the earlier payment to settle.
    pub fn is_retryable(&self) -> bool {
        self.class().is_retryable()
    }
}

/// Whether a failed payment may have left the wallet; see
/// [`PlatformWalletError::payment_delivery`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaymentDelivery {
    /// Nothing was dispatched, or the payment was proved never to execute and to have paid nothing
    /// ([`PlatformWalletError::ShieldedSpendNotExecuted`]). A proof of nonexecution that leaves a
    /// payment possible ([`PlatformWalletError::ShieldedIdentityCreateInputsConsumed`]) is
    /// [`Self::MaybeSent`]. It is about this attempt alone: an earlier payment may still have to
    /// settle. Whether the same call may be run again is [`PlatformWalletError::is_retryable`].
    NotSent,
    /// The payment may have left the wallet and may execute, or already has: reconcile it and do
    /// not offer a second payment. A sync that does not show it yet does not prove it failed.
    MaybeSent,
    /// The payment holds the tracked asset lock at this outpoint: the lock may be on the network
    /// and its funds have left the spendable balance. The payment goes on by resuming this lock,
    /// never by funding a new one, so the failed operation is not retryable: the resume is the way
    /// on. For a new top-up refused beside unfinished locks
    /// ([`PlatformWalletError::UnfinishedAssetLocks`]) it is the earlier top-up's lock.
    LockHeld(dashcore::OutPoint),
}

/// Whether a failed payment of class `delivery` is one hosts show as Platform's refusal: Platform's
/// consensus rules refused it (`refused_by_consensus`: the failure carries a consensus error, which
/// hosts read as its consensus code), and its delivery is [`PaymentDelivery::MaybeSent`].
///
/// The delivery stays `MaybeSent`, so every hold a host keeps for a possibly sent payment still
/// applies: nothing proves the signed transition never reached the network. Either a node refused
/// it as it was sent, which is that node's word only, or Platform refused it in a block, which a
/// proved receipt confirmed and which charged its fee. The SDK's own checks of the same rules before
/// sending (an oversized transition, for example) reach the wallet in the same shape, so they read
/// as a refusal too until the SDK tells them apart; they then become
/// [`PaymentDelivery::NotSent`] and this answer drops for them. An outcome nothing settled
/// carries no consensus error, so it is never a refusal. Hosts show "Platform refused this" with
/// the consensus code, and ask the user to check before trying again.
///
/// The one rule behind [`PlatformWalletError::is_platform_refusal`] and the FFI result's
/// `platform_refusal`: hosts read that value and never derive it.
pub fn is_platform_refusal(delivery: PaymentDelivery, refused_by_consensus: bool) -> bool {
    matches!(delivery, PaymentDelivery::MaybeSent) && refused_by_consensus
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

/// The class of a payment whose wallet call succeeded but whose result a boundary could not hand
/// back (a txid that would not marshal): the payment was dispatched, so it is
/// [`PaymentDelivery::MaybeSent`] and never retryable, since a retry would pay twice. A boundary
/// that fails to hand a payment's result back reports this class; it does not choose its own.
pub fn handback_failure_payment_class() -> (PaymentDelivery, bool) {
    (PaymentDelivery::MaybeSent, false)
}

/// The class of a new payment that a boundary refused before it asked the wallet to make it (a null
/// pointer, an unknown handle, text that does not parse): nothing was built, so it is
/// [`PaymentDelivery::NotSent`], and not retryable, since the same call is refused again. A
/// boundary reports this class for such a refusal; it does not choose its own. Never for a call
/// that continues an earlier payment ([`pending_batch_recovery_failure_payment_class`]).
pub fn refused_before_submission_payment_class() -> (PaymentDelivery, bool) {
    (PaymentDelivery::NotSent, false)
}

/// Why a boundary could not hand the wallet what a new payment is signed with, such as the mnemonic a
/// host keeps ([`signing_material_failure_payment_class`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigningMaterialFailure {
    /// It is presumed to be there, and could not be read this time: the device is locked, or the
    /// user or the host's store denied the read.
    UnavailableNow,
    /// What the host keeps gives no key, however often it is read.
    PermanentlyInvalid,
}

/// The class of a new payment that a boundary did not ask the wallet to make because it could not
/// have what signs it: nothing was built, so it is [`PaymentDelivery::NotSent`]. It is retryable
/// only where the material may be had later. A boundary says which of the two failures it met and
/// reports this class; it does not choose its own. Never for a call that continues an earlier
/// payment ([`pending_batch_recovery_failure_payment_class`]).
pub fn signing_material_failure_payment_class(
    failure: SigningMaterialFailure,
) -> (PaymentDelivery, bool) {
    let (delivery, _) = refused_before_submission_payment_class();
    (delivery, failure == SigningMaterialFailure::UnavailableNow)
}

/// Recovery concerns an already signed batch. Even a boundary failure before the
/// wallet is called cannot rule out execution. Callers must reconcile the original
/// submission before signing again.
pub fn pending_batch_recovery_failure_payment_class() -> (PaymentDelivery, bool) {
    (PaymentDelivery::MaybeSent, false)
}

/// The class of a confirmation of a shielded transfer proposal that did not get as far as its
/// proposal: the wallet is not open, or does not hold the id. This confirmation sent nothing, but
/// an earlier one of the same proposal may have, its answer lost with the process that waited for
/// it, so it is [`PaymentDelivery::MaybeSent`]: anything less invites the host to quote and pay
/// again. A boundary that cannot reach the wallet reports this class; it does not choose its own.
pub fn proposal_confirmation_failure_payment_class() -> (PaymentDelivery, bool) {
    (PaymentDelivery::MaybeSent, false)
}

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
        | dash_sdk::Error::StaleDataContract { .. }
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
        | dash_sdk::Error::DriveCheckTxFailed(_)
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

/// Check whether a platform-wallet error represents a *Core-side* InstantSend lock timeout (the
/// asset-lock manager waited the full timeout for an IS-lock proof and never observed one).
pub fn is_instant_lock_timeout(error: &PlatformWalletError) -> bool {
    error.instant_lock_timeout().is_some()
}

/// Extract the `AddressInvalidNonceError` (DPP consensus code 40603) when Platform rejected an
/// address-funds transition on a stale nonce, exposing `address()`, `provided_nonce()`, and
/// `expected_nonce()` so the caller can retry with the expected value; `None` otherwise.
pub fn as_address_invalid_nonce(error: &dash_sdk::Error) -> Option<&AddressInvalidNonceError> {
    use dpp::consensus::state::state_error::StateError;

    let consensus_error = match error {
        dash_sdk::Error::StateTransitionBroadcastError(broadcast_err) => {
            broadcast_err.cause.as_ref()
        }
        dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(ce)) => Some(ce.as_ref()),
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

/// Extract the `InvalidIdentityRevisionError` (DPP consensus code 40203) when Platform rejected an
/// identity update whose revision is not one above the identity's, exposing `identity_id()` and
/// Drive's `current_revision()`; `None` otherwise.
pub fn as_identity_revision_invalid(
    error: &dash_sdk::Error,
) -> Option<&InvalidIdentityRevisionError> {
    use dpp::consensus::state::state_error::StateError;

    match error.consensus_error() {
        Some(ConsensusError::StateError(StateError::InvalidIdentityRevisionError(e))) => Some(e),
        _ => None,
    }
}

/// Promote a nonce-rejection SDK error to the typed [`PlatformWalletError::AddressNonceMismatch`]
/// so callers can read `expected_nonce`, instead of receiving the rejection flattened to a string.
pub fn promote_address_nonce_error(error: &dash_sdk::Error) -> Option<PlatformWalletError> {
    as_address_invalid_nonce(error).map(|e| PlatformWalletError::AddressNonceMismatch {
        address: *e.address(),
        provided_nonce: e.provided_nonce(),
        expected_nonce: e.expected_nonce(),
    })
}

/// Map an address-funded transition's SDK error to a [`PlatformWalletError`], promoting a nonce
/// rejection to the typed [`PlatformWalletError::AddressNonceMismatch`] and otherwise preserving it
/// under [`PlatformWalletError::Sdk`].
pub fn promote_address_nonce_error_or_sdk(error: dash_sdk::Error) -> PlatformWalletError {
    promote_address_nonce_error(&error).unwrap_or(PlatformWalletError::Sdk(error))
}

/// Promote a document-trade consensus rejection to its typed [`PlatformWalletError`] so callers get
/// structured data instead of a stringified verdict:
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

/// Platform's verdict on an invitation claim, read also through an unconfirmed wrapper, where
/// [`dash_sdk::Error::consensus_error`] gives none because an earlier attempt may have landed.
///
/// Only for a verdict that the voucher is too small. It holds for the earlier attempt too: that
/// one spent the same voucher on the same keys, and had it landed, Platform would answer that the
/// voucher is consumed.
fn claim_verdict(error: &dash_sdk::Error) -> Option<&ConsensusError> {
    match error {
        dash_sdk::Error::StateTransitionResultUnconfirmed(inner)
        | dash_sdk::Error::NoAvailableAddressesToRetry(inner) => claim_verdict(inner),
        other => other.consensus_error(),
    }
}

/// The wallet error for an invitation claim the SDK could not land: Platform's refusal of a
/// voucher that does not pay for the new identity as
/// [`PlatformWalletError::InvitationVoucherTooSmall`], anything else unchanged.
///
/// Platform says so in two ways: the voucher is below the flat floor of an identity create
/// (`IdentityAssetLockTransactionOutPointNotEnoughBalanceError`), or covers that and not the
/// metered fee (`IdentityInsufficientBalanceError`, whose balance is the voucher's, as the
/// identity does not exist yet).
///
/// The verdict counts also when it arrives as unconfirmed, as a ChainLock fallback's always does
/// ([`claim_verdict`]).
pub(crate) fn invitation_claim_sdk_error(error: dash_sdk::Error) -> PlatformWalletError {
    let credits = match claim_verdict(&error) {
        Some(ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(e))) => {
            Some((e.balance(), e.required_balance()))
        }
        Some(ConsensusError::BasicError(
            BasicError::IdentityAssetLockTransactionOutPointNotEnoughBalanceError(e),
        )) => Some((e.credits_left(), e.credits_required())),
        _ => None,
    };
    match credits {
        Some((held, required)) => PlatformWalletError::InvitationVoucherTooSmall {
            amount_duffs: held / CREDITS_PER_DUFF,
            required_duffs: required.div_ceil(CREDITS_PER_DUFF),
            rejection: error,
        },
        None => PlatformWalletError::Sdk(error),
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

/// Map a document-trade transition's SDK error to a [`PlatformWalletError`]: typed trade rejections
/// first ([`promote_document_trade_error`]), then the structured signer-key-unavailable
/// preservation, then the caller's `wrap` fallback. Owned-error `.map_err(...)?` analogue for the
/// set-price / purchase / transfer call sites.
pub fn promote_document_trade_error_or(
    error: dash_sdk::Error,
    wrap: impl FnOnce(dash_sdk::Error) -> PlatformWalletError,
) -> PlatformWalletError {
    if let Some(promoted) = promote_document_trade_error(&error) {
        return promoted;
    }
    preserve_platform_verdict_or(error, wrap)
}

/// The reserved machine prefix that a typed `SigningKeyUnavailable` signer
/// completion stamps at the **start** of its `ProtocolError::Generic` payload.
///
/// Canonically owned by the signer-completion boundary as
/// [`rs_sdk_ffi::DASH_SDK_SIGNER_ERR_KEY_UNAVAILABLE_PREFIX`]. It is mirrored here — rather than
/// imported — because this pure-logic crate must recognize the marker *before* an operation wrapper
/// stringifies the underlying SDK error, yet is deliberately kept free of any dependency on the FFI
/// crate. The two definitions are pinned byte-identical by a compile-time assertion in
/// `platform-wallet-ffi` (`src/error.rs`), so any drift is a build failure rather than a silent
/// code-31 regression.
pub const SIGNER_KEY_UNAVAILABLE_PREFIX: &str = "signer_error:key_unavailable: ";

/// Preserve a structured `SigningKeyUnavailable` signer failure through an operation wrapper that
/// would otherwise flatten it to a string and discard the typed discriminator the FFI boundary
/// restores to code 31 (`ErrorSigningKeyUnavailable`).
///
/// Several public signing paths (token transfer, DPNS registration, document replace, …) wrap every
/// SDK failure in an operation-specific string variant (`TokenError`, `InvalidIdentityData`, …). A
/// genuine key-unavailable completion still leaves the reserved prefix inside those strings, but
/// the resulting variant reaches the FFI's `_` arm and flattens to `ErrorUnknown`, losing the
/// host's key-repair routing. This helper keeps the failure verbatim under
/// [`PlatformWalletError::Sdk`] — the one shape `From<PlatformWalletError> for
/// PlatformWalletFFIResult` maps to code 31. An unconfirmed submission is also preserved under
/// `Sdk`: its diagnostic source must not become a safe-to-retry refusal or be flattened into an
/// operation-specific string. Every other error is handed unchanged to `wrap`, the caller's
/// stringifying wrapper.
///
/// The signer-marker check is **structural and position-0 only** (it must start the nested
/// `ProtocolError::Generic` payload); it is never a substring sniff of the rendered error, so a
/// foreign signer that merely mentions the token is not misrouted into key repair. This mirrors the
/// guarded restore already performed by the FFI conversion.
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

/// [`preserve_signer_key_unavailable_or`] that also keeps Platform's verdict: an SDK error
/// carrying a consensus error stays under [`PlatformWalletError::Sdk`], so the FFI stamps its
/// consensus code beside the result code instead of losing it in an operation-specific string.
/// Its payment class is unchanged: both shapes are `MaybeSent`.
pub(crate) fn preserve_platform_verdict_or(
    error: dash_sdk::Error,
    wrap: impl FnOnce(dash_sdk::Error) -> PlatformWalletError,
) -> PlatformWalletError {
    if error.consensus_error().is_some() {
        PlatformWalletError::Sdk(error)
    } else {
        preserve_signer_key_unavailable_or(error, wrap)
    }
}

/// The text of [`PlatformWalletError::ShieldedBalanceHeld`].
fn shielded_balance_held_message(available: u64, held: u64, required: Option<u64>) -> String {
    let required = required.map_or_else(String::new, |required| format!(", required {required}"));
    format!(
        "Insufficient shielded balance: available {available}{required}; {held} more is held by a \
         payment that is not settled yet, which a shielded sync settles"
    )
}

#[cfg(test)]
mod platform_verdict_tests {
    use super::*;
    use dash_sdk::error::StateTransitionBroadcastError;
    use dpp::consensus::codes::ErrorWithCode;
    use dpp::consensus::state::token::NewTokensDestinationIdentityDoesNotExistError;

    fn missing_destination() -> ConsensusError {
        ConsensusError::from(NewTokensDestinationIdentityDoesNotExistError::new(
            Identifier::from([7u8; 32]),
        ))
    }

    /// A signed write that Platform refused keeps the SDK error, so its consensus code reaches
    /// the host beside the result code; the delivery stays `MaybeSent`, as for the text it had.
    #[test]
    fn should_keep_platform_s_verdict_of_a_signed_write() {
        let cause = missing_destination();
        let refusals = [
            dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
                code: cause.code(),
                message: cause.to_string(),
                cause: Some(cause.clone()),
                receipt: None,
                state_around_block: None,
            }),
            dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(cause.clone()))),
        ];

        for refusal in refusals {
            let error =
                PlatformWalletError::signed_write_failure("Failed to put document")(refusal);

            std::assert_matches!(&error, PlatformWalletError::Sdk(_));
            assert_eq!(
                error.consensus_error().map(ErrorWithCode::code),
                Some(40706)
            );
            assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        }
    }

    /// An SDK error that carries no verdict, phase or signer report keeps its context as text.
    #[test]
    fn should_keep_the_context_of_a_signed_write_failure_without_a_verdict() {
        let error = PlatformWalletError::signed_write_failure("Failed to put document")(
            dash_sdk::Error::Generic("no node answered".to_string()),
        );

        std::assert_matches!(&error, PlatformWalletError::InvalidIdentityData(message)
            if message == "Failed to put document: SDK error: no node answered");
    }

    fn proved_block_refusal() -> dash_sdk::Error {
        let cause = missing_destination();
        dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
            code: cause.code(),
            message: cause.to_string(),
            cause: Some(cause),
            receipt: None,
            state_around_block: None,
        })
    }

    /// A node's refusal as the transition was sent, and a refusal Platform made in a block that a
    /// receipt proved, are Platform's refusals: possibly sent, with a consensus verdict.
    #[test]
    fn should_mark_a_possibly_sent_payment_platform_refused_as_platform_s_refusal() {
        let refusals = [
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
                dpp::ProtocolError::ConsensusError(Box::new(missing_destination())),
            )),
            PlatformWalletError::token_operation_failed("config update", proved_block_refusal()),
            PlatformWalletError::Sdk(proved_block_refusal()).after_dispatch(),
        ];

        for refusal in refusals {
            assert_eq!(
                refusal.payment_delivery(),
                PaymentDelivery::MaybeSent,
                "{refusal:?}"
            );
            assert!(refusal.is_platform_refusal(), "{refusal:?}");
        }
    }

    /// An outcome nothing settled, a refusal before anything was sent, and a failure with no
    /// consensus verdict are not Platform's refusals.
    #[test]
    fn should_not_mark_an_unsettled_unsent_or_verdictless_failure_as_platform_s_refusal() {
        let others = [
            PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                proved_block_refusal(),
            ))),
            PlatformWalletError::Sdk(proved_block_refusal()).before_dispatch(),
            PlatformWalletError::InvalidIdentityData("Failed to put document".to_string()),
            PlatformWalletError::Sdk(dash_sdk::Error::Generic("no node answered".to_string())),
        ];

        for other in others {
            assert!(!other.is_platform_refusal(), "{other:?}");
        }
        assert!(!is_platform_refusal(PaymentDelivery::NotSent, true));
        assert!(!is_platform_refusal(PaymentDelivery::MaybeSent, false));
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

    fn broadcast_rejection(cause: ConsensusError) -> dash_sdk::Error {
        dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
            code: cause.code(),
            message: cause.to_string(),
            cause: Some(cause),
            receipt: None,
            state_around_block: None,
        })
    }

    #[test]
    fn should_keep_the_consensus_error_of_a_rejected_token_operation() {
        let error = PlatformWalletError::token_operation_failed(
            "claim",
            broadcast_rejection(already_claimed()),
        );

        let consensus_error = error.consensus_error().unwrap();
        assert_eq!(consensus_error.code(), 40722);
        std::assert_matches!(
            consensus_error,
            ConsensusError::StateError(
                StateError::TokenOncePerIdentityDistributionAlreadyClaimedError(_)
            )
        );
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
        let propagated = PlatformWalletError::from(broadcast_rejection(already_claimed()));
        assert_eq!(propagated.consensus_error().map(|e| e.code()), Some(40722));
    }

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

        let stringified = PlatformWalletError::TokenError(already_claimed().to_string());
        assert!(stringified.consensus_error().is_none());
    }

    #[test]
    fn should_leave_a_key_unavailable_signer_failure_under_sdk() {
        let error = PlatformWalletError::token_operation_failed(
            "claim",
            dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(format!(
                "{SIGNER_KEY_UNAVAILABLE_PREFIX}no private key stored for 02abcd"
            ))),
        );
        std::assert_matches!(error, PlatformWalletError::Sdk(_));
    }
}

#[cfg(test)]
mod signer_key_unavailable_tests {
    use super::*;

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

    #[test]
    fn substring_marker_is_not_preserved() {
        let error = dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(format!(
            "remote signer reported: {SIGNER_KEY_UNAVAILABLE_PREFIX}oops"
        )));
        let mapped = preserve_signer_key_unavailable_or(
            error,
            PlatformWalletError::identity_failure("Failed to replace document"),
        );
        std::assert_matches!(mapped, PlatformWalletError::InvalidIdentityData(_));
    }

    #[test]
    fn should_start_an_operation_failure_with_its_operation_not_an_identity_prefix() {
        let mapped = PlatformWalletError::signed_write_failure(
            "Failed to put document to platform",
        )(dash_sdk::Error::Generic("boom".to_string()));
        assert_eq!(
            mapped.to_string(),
            "Failed to put document to platform: SDK error: boom"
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
        assert_promoted(promote_identity_insufficient_balance(&err).unwrap());
    }

    #[test]
    fn promotes_the_wait_stream_shape_through_the_or_wrapper() {
        let cause = insufficient_balance();
        let err = dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
            code: cause.code(),
            message: cause.to_string(),
            cause: Some(cause),
            receipt: None,
            state_around_block: None,
        });
        assert_promoted(promote_identity_insufficient_balance_or(err, |_| {
            panic!("a balance refusal must not reach the fallback")
        }));
    }

    #[test]
    fn leaves_other_errors_to_the_fallback() {
        let err = dash_sdk::Error::Generic("boom".to_string());
        assert!(promote_identity_insufficient_balance(&err).is_none());
        let wrapped = promote_identity_insufficient_balance_or(
            err,
            PlatformWalletError::identity_failure("Failed to withdraw credits"),
        );
        std::assert_matches!(wrapped, PlatformWalletError::InvalidIdentityData(_));
    }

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

    #[test]
    fn should_map_each_invitation_error_to_its_wallet_variant() {
        std::assert_matches!(
            PlatformWalletError::from(InvitationError::Invalid("bad link".to_string())),
            PlatformWalletError::InvalidIdentityData(message)
                if message == "invalid invitation: bad link");
        std::assert_matches!(
            PlatformWalletError::from(InvitationError::NotChainLocked {
                message: "later".to_string(),
                after_broadcast: false,
            }),
            PlatformWalletError::AssetLockNotChainLocked {
                message,
                after_broadcast: false,
            } if message == "later");
        std::assert_matches!(
            PlatformWalletError::from(InvitationError::NotChainLocked {
                message: "refused".to_string(),
                after_broadcast: true,
            }),
            PlatformWalletError::AssetLockNotChainLocked {
                after_broadcast: true,
                ..
            }
        );
        std::assert_matches!(
            PlatformWalletError::from(InvitationError::NetworkMismatch {
                invitation: Network::Testnet,
                wallet: Network::Mainnet,
            }),
            PlatformWalletError::InvitationNetworkMismatch {
                invitation: Network::Testnet,
                wallet: Network::Mainnet,
            }
        );
        std::assert_matches!(
            PlatformWalletError::from(InvitationError::Sdk(dash_sdk::Error::Generic(
                "boom".to_string()
            ))),
            PlatformWalletError::Sdk(dash_sdk::Error::Generic(message)) if message == "boom");
    }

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

    #[test]
    fn should_keep_the_identity_a_preflight_outcome_names() {
        let id = Identifier::new([5; 32]);
        let preflight = PlatformWalletError::from(InvitationError::AlreadyClaimed {
            identity_id: id,
            after_broadcast: false,
        });
        std::assert_matches!(
            preflight.dispatched_source(),
            PlatformWalletError::InvitationAlreadyClaimed { identity_id } if *identity_id == id);
        assert_eq!(preflight.payment_delivery(), PaymentDelivery::NotSent);
        assert!(!preflight.is_retryable());
        let after = PlatformWalletError::from(InvitationError::AlreadyClaimed {
            identity_id: id,
            after_broadcast: true,
        });
        std::assert_matches!(
            after,
            PlatformWalletError::InvitationAlreadyClaimed { identity_id } if identity_id == id);
        assert_eq!(after.payment_delivery(), PaymentDelivery::MaybeSent);
        for owner in [Some(id), None] {
            std::assert_matches!(
                PlatformWalletError::from(InvitationError::KeysAlreadyRegistered {
                    identity_id: owner,
                    rejection: None,
                }),
                PlatformWalletError::InvitationKeysAlreadyRegistered { identity_id, .. } if identity_id == owner);
        }
        std::assert_matches!(
            PlatformWalletError::from(InvitationError::NotReady(dash_sdk::Error::Generic(
                "later".to_string()
            ))),
            PlatformWalletError::InvitationNotReady(_)
        );
    }
}

#[cfg(test)]
mod quorum_lookup_context_error_tests {
    use super::*;
    use dashcore::sml::llmq_entry_verification::LLMQEntryVerificationSkipStatus;

    #[test]
    fn should_map_an_unavailable_list_to_quorum_source_unavailable() {
        let error = PlatformWalletError::MasternodeListUnavailable(
            MasternodeListNotCurrentError::NotRunning,
        );
        assert!(matches!(error.quorum_lookup_context_error(),
            ContextProviderError::QuorumSourceUnavailable(reason) if reason == error.to_string()
        ));
    }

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
pub(crate) mod payment_delivery_tests;
