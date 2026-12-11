//! DashPay private contact requests (protocol version 15): send, sync, accept.
//!
//! A private contact request is an entry of DashPay's `privateContactRequest`
//! store, sealed to one of the recipient's DashPay keys and appended by a
//! transition paid from the shielded pool, so nothing on chain names either
//! side. The sender names itself and its encryption key inside, signs it with
//! the identity signer it signs transitions with, and seals with the outgoing
//! viewing key of the encryption key, so a wallet restored from seed recovers
//! what it sent.
//!
//! The wallet keeps a private request as it keeps a public one, a
//! [`ContactRequest`], so contacts establish, rotate and get their DashPay
//! accounts the same way whichever way a request came. The entry carries the
//! compact xpub and the label in the clear; the wallet encrypts them under the
//! pair's DIP-15 shared key, as a `contactRequest` document carries them, with
//! IVs from the entry's commitment so a rescan rebuilds the same record, and at
//! core height 0, which no `contactRequest` document has: that a request came
//! privately is the record's own ([`ContactRequest::came_privately`]), so it
//! holds across restarts. The contact's shielded address, which a
//! `ContactRequest` has no field for, is kept in memory and read with
//! [`PrivateContact`].
//!
//! The store is opened and requests are sealed inside the
//! [`ContactCryptoProvider`], which keeps the key material; requests are signed
//! by the identity signer. Checking an entry needs no secret key.
//!
//! [`PrivateContact`]: crate::wallet::identity::PrivateContact

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::error::StaleNodeError;
use dash_sdk::platform::dashpay::{
    private_contact_request_identities, private_contact_request_signature,
    private_contact_request_signing_data, private_contact_request_signing_keys,
    private_contact_requests_from_scan, recipient_key_purpose_is_valid, PrivateContactRequest,
    ProvedIdentity, RejectedPrivateContactRequest, PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
};
use dash_sdk::platform::private_document_entries::{PrivateDocumentEntries, PrivateDocumentEntry};
use dash_sdk::platform::private_document_scan::{
    PrivateDocumentPageHeights, MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES,
};
use dpp::dashcore::key::rand::rngs::StdRng;
use dpp::dashcore::key::rand::{RngCore, SeedableRng};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::decode_private_document_payload;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::Purpose;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use futures::StreamExt;
use key_wallet::bip32::KeyDerivationType;
use key_wallet_manager::WalletManager;
use platform_encryption::{encrypt_account_label, encrypt_extended_public_key, COMPACT_XPUB_LEN};
use secp256k1::PublicKey;
use tokio::sync::RwLock;
use zeroize::Zeroizing;

use super::contact_requests::{
    ingest_received_requests, ingest_sent_requests, newest_received_per_sender,
    newest_sent_per_recipient, predates, records_or_supersedes, tear_down_stale_external_accounts,
    AutoAcceptProofSource, ContactCryptoProvider, PreparedContactRequest, ReplyOutcome,
};
use super::loading::FoldStoreFailure;
use super::private_documents::PrivateDocumentKeyPaths;
use super::signing_key::{first_available, SigningAttempts};
use super::{dashpay_contract, DashPayView, IdentityWallet};
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{ContactChangeSet, PrivateContactRequestsPosition};
use crate::error::PlatformWalletError;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::types::dashpay::established_contact::EstablishedContact;
use crate::wallet::identity::ManagedIdentity;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

/// What a contact request from one of the wallet's identities waits for, as
/// the wallet decides it ([`DashPayView::private_contact_readiness`]), so a
/// host shows it rather than inferring it from the refusals it got.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrivateContactReadiness {
    /// Whether the reservations of the wallet's private payments are restored
    /// for the identity. While false, its contact requests, sent or accepted,
    /// public or private, are refused with
    /// [`PlatformWalletError::PrivateContactPaymentsNotRestored`]: in a build
    /// with the `shielded` feature, the wallet was published with no shielded
    /// store configured while its persister keeps the private scan state, it
    /// bound a shielded account before it was loaded, or its last restoration
    /// failed or waits for a busy store; in every build, the identity was
    /// loaded marking a private payment that may be unresolved. Configuring
    /// the shielded store, or binding the wallet's shielded account, restores
    /// them, and a contact request retries a failed restoration once; no
    /// private sync does. A build without the `shielded` feature never does.
    pub private_payments_restored: bool,
    /// Whether a private sync read DashPay's private contact request store to
    /// its end for the identity with its current keys. Every contact request
    /// and acceptance reads it again from the cursor before it is decided, and
    /// is refused with [`PlatformWalletError::PrivateContactStoreNotRead`]
    /// while that read cannot finish.
    pub private_store_read: bool,
    /// Whether a private contact request the identity paid for may still be
    /// unresolved: the marker its position record stores
    /// (`PrivateContactRequestsPosition::private_payments_unresolved`), set
    /// while it holds a private request it is paying for or has not read back.
    /// A contact's own pending request is
    /// [`DashPayState::private_reply_pending`](crate::wallet::identity::DashPayState::private_reply_pending).
    /// A payment the shielded store's journal keeps unresolved counts too, as
    /// a send holds its pair (`DashPayView::private_pair_held`).
    pub unresolved_private_payment: bool,
    /// Why the last restoration of the wallet's private payments failed, while
    /// `private_payments_restored` is false for it and none succeeded since:
    /// `None` when none failed, so the payments are only not restored yet.
    pub private_payments_restore_failure: Option<String>,
}

/// What a pass over DashPay's private contact request store did.
#[derive(Clone, Debug, Default)]
pub struct PrivateContactSyncReport {
    /// The store pages read.
    pub pages_read: usize,
    /// The requests this pass recorded, received and sent, as the wallet
    /// records them: new ones and rotations. Not one already tracked, an
    /// ignored sender's, a replay older than the tracked one, or one whose
    /// store failed.
    pub requests: Vec<ContactRequest>,
    /// Entries that opened for one of the wallet's identities but were
    /// refused.
    pub rejected: Vec<RejectedPrivateContactRequest>,
    /// The store position the pass stopped at.
    pub next_position: u64,
    /// Whether the pass read to the store's last entry.
    pub complete: bool,
    /// Identities whose ingest did not reach disk, or one of whose sent
    /// requests could not be rebuilt for want of its recipient: their cursor
    /// stays where it was, so the next pass reads their entries again.
    pub unpersisted_identities: Vec<Identifier>,
    /// Identities this pass read the store to its end for, with their current
    /// keys and nothing held back
    /// (`DashPayState::private_contact_requests_read`). One read to the end
    /// by an earlier pass is not listed.
    pub read_to_end: Vec<Identifier>,
}

/// How many pages of the store a send reads back after paying: one window of
/// pages fetched at once, enough for an identity that synced recently, whose
/// new entry is in the last page or two. A request not read back within them
/// stays pending for a later sync.
const POST_SEND_SYNC_PAGES: usize = MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;

/// How many pages of the store each private sync reads that a contact
/// request or acceptance runs before it is decided
/// ([`DashPayView::read_private_store_before_deciding`]): sixteen windows of
/// pages fetched at once, from the identity's cursor. With the read position
/// kept across restarts, the read is from there to the end.
const PRIVATE_STORE_READ_PAGES: usize = 16 * MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;

/// How many fetched pages a sync scans at once, one key derivation for them
/// all: at most the pages in flight.
const PRIVATE_SCAN_BATCH_PAGES: usize = MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;

/// How many such syncs a contact request or acceptance runs before it
/// refuses with [`PlatformWalletError::PrivateContactStoreNotRead`]: a later
/// call goes on from where they stopped.
const PRIVATE_STORE_READ_PASSES: usize = 4;

/// How many rounds of a store read and a proved fetch of the sender identity
/// a public request or acceptance runs to show the read covers the identity's
/// keys before it refuses
/// ([`DashPayView::read_private_store_before_deciding`]): one when the fetch
/// is proved at or above the pages read and the keys did not change.
const PRIVATE_KEY_COVERAGE_ATTEMPTS: usize = 3;

/// Whether the private store read an identity's decisions rest on covers its
/// keys as a proved fetch shows them.
enum PrivateStoreCoverage {
    /// Read to its end with the keys the fetch shows, every page proved at or
    /// below the fetch; or an identity the private sync does not read for.
    Covered,
    /// Not read to its end with those keys: they changed, or no read finished.
    Unread,
    /// Read with them, but the fetch was proved below a page the read rests
    /// on: a key added in between could have a request sealed to it there.
    IdentityBelow {
        identity_height: u64,
        store_height: u64,
    },
}

/// One of the wallet's identities, as a pass reads the store for it.
struct ScannedIdentity {
    identity_id: Identifier,
    identity_index: u32,
    /// Its cursor when the pass last advanced it; a change under the pass is a
    /// rewind, which the pass leaves alone.
    position: u64,
    /// Its ingest failed this pass: it is not advanced again until the next.
    failed: bool,
    /// Its cursor was rewound under the pass (unignoring a sender, or its
    /// scanning keys changing): it is not advanced again this pass, so the
    /// next reads from the rewound position.
    rewound: bool,
    /// The fingerprint of the keys the pass scans with for it
    /// (`ManagedIdentity::private_scan_key_fingerprint`): progress made
    /// with them holds only while they are still the identity's.
    key_fingerprint: [u8; 32],
}

impl ScannedIdentity {
    /// Advance `managed`'s cursor to `next_position` once a page's ingest for
    /// it reached disk: unless it was rewound under the pass, which stops it
    /// advancing for the rest of the pass, as a later page's advance would
    /// otherwise overwrite the rewind.
    fn advance(&mut self, managed: &mut ManagedIdentity, next_position: u64) {
        if self.failed || self.rewound {
            return;
        }
        // Keys added under the pass opened nothing it read.
        if !self.keys_current(managed) {
            self.rewound = true;
            return;
        }
        if managed.dashpay().private_contact_requests_position() != self.position {
            self.rewound = true;
            return;
        }
        managed.advance_private_contact_requests_position(self.position, next_position);
        self.position = managed.dashpay().private_contact_requests_position();
    }

    /// Whether the keys the pass scans with are still the identity's, and
    /// the ones its read position holds for.
    fn keys_current(&self, managed: &ManagedIdentity) -> bool {
        managed.private_scan_key_fingerprint() == self.key_fingerprint
            && managed
                .private_contact_requests_position_record()
                .key_fingerprint
                == self.key_fingerprint
    }
}

/// Handed to a private request's `pay`, which marks it right before anything
/// it does may reach the network. Until it is marked, a send dropped (a
/// cancelled accept, a timeout) releases its reservation, as nothing was paid
/// and no sync could settle it; once marked, the reservation stays for a
/// sync to settle. A `pay` that awaits anything first, such as resolving its
/// payment source, a spend key or a proof, marks it only after those.
///
/// It also names the request it pays for ([`Self::account_reference`]), so
/// the payment's record can be saved with it and a restart restores the
/// reservation without opening the entry.
///
/// A payment that marked it and then failed keeps the reservation too: its
/// transition may still execute. Only one whose transition provably never
/// left the wallet ([`Self::note_never_delivered`]) releases it.
#[derive(Clone, Debug, Default)]
pub struct PaymentStarted {
    marked: Arc<AtomicBool>,
    never_delivered: Arc<AtomicBool>,
    account_reference: Option<u32>,
    store_position: Option<u64>,
}

impl PaymentStarted {
    /// The payment may reach the network from now on.
    pub fn mark(&self) {
        self.marked.store(true, Ordering::Release);
    }

    /// Whether [`Self::mark`] was called.
    pub fn is_marked(&self) -> bool {
        self.marked.load(Ordering::Acquire)
    }

    /// The payment's transition provably never left the wallet, and the
    /// shielded store's journal record of it is discharged: nothing can
    /// execute it, so its reservation may be released.
    #[cfg(feature = "shielded")]
    pub(crate) fn note_never_delivered(&self) {
        self.never_delivered.store(true, Ordering::Release);
    }

    /// Whether the payment may have reached the network: it was marked
    /// started, and its transition was not shown never to have left.
    pub(crate) fn may_have_reached_network(&self) -> bool {
        self.is_marked() && !self.never_delivered.load(Ordering::Acquire)
    }

    /// The account reference of the private request this payment is for,
    /// when the send handed it over.
    pub fn account_reference(&self) -> Option<u32> {
        self.account_reference
    }

    /// The sender identity's private store read position when the send paid:
    /// its entry is appended at or after it, so the payment's journal record
    /// keeps it for the expiry's read of the store to start there
    /// (`PrivatePaymentRecord::store_position`).
    pub fn store_position(&self) -> Option<u64> {
        self.store_position
    }

    /// The same token, naming the request with `account_reference`, sent from
    /// `store_position`.
    fn for_request(&self, account_reference: u32, store_position: u64) -> Self {
        Self {
            marked: Arc::clone(&self.marked),
            never_delivered: Arc::clone(&self.never_delivered),
            account_reference: Some(account_reference),
            store_position: Some(store_position),
        }
    }
}

/// The reservation one send attempt holds on the private request to a
/// recipient that may be in flight. Dropped before its payment is marked
/// started ([`PaymentStarted`]), it releases the reservation: a send
/// cancelled before it pays leaves nothing pending. Once the payment may
/// have started, or the send kept it, the reservation stays for the sync.
struct PrivateReplyReservation {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    persister: WalletPersister,
    wallet_id: WalletId,
    /// The wallet generation the reservation was taken on: its release acts
    /// only on that generation, so a wallet removed and re-created under its
    /// id since is left alone.
    generation: Arc<WalletGeneration>,
    sender: Identifier,
    recipient: Identifier,
    attempt: u64,
    payment_started: PaymentStarted,
    /// Whether the payment may have reached the network when it returned:
    /// marked by the payment itself and not shown never to have left
    /// ([`PaymentStarted::may_have_reached_network`]).
    payment_may_have_executed: bool,
    kept: bool,
}

impl PrivateReplyReservation {
    /// Leave the reservation for the private sync to settle.
    fn keep(&mut self) {
        self.kept = true;
    }

    /// Release the reservation now, kept or not. Dropped while it waits for
    /// the wallet lock, the guard releases it.
    async fn release(mut self) {
        self.kept = false;
        self.payment_started = PaymentStarted::default();
        let mut wm = self.wallet_manager.write().await;
        release_reservation(
            &mut wm,
            &self.wallet_id,
            &self.generation,
            &self.sender,
            &self.recipient,
            self.attempt,
        );
        store_private_payment_marker(
            &self.persister,
            &wm,
            &self.wallet_id,
            &self.generation,
            &self.sender,
        );
        self.kept = true;
    }
}

impl Drop for PrivateReplyReservation {
    fn drop(&mut self) {
        if self.kept || self.payment_started.is_marked() {
            return;
        }
        let (wallet_id, sender, recipient, attempt) =
            (self.wallet_id, self.sender, self.recipient, self.attempt);
        let persister = self.persister.clone();
        let generation = Arc::clone(&self.generation);
        apply_detached(
            &self.wallet_manager,
            "a cancelled private contact request's reservation",
            move |wm| {
                release_reservation(wm, &wallet_id, &generation, &sender, &recipient, attempt);
                store_private_payment_marker(&persister, wm, &wallet_id, &generation, &sender);
            },
        );
    }
}

/// A stale handle's refusal before anything was paid: its wallet was removed,
/// or re-created under its id, since the handle was taken
/// (`DashPayView::with_managed` reports it as not found).
fn removed_before_send(error: PlatformWalletError) -> PlatformWalletError {
    match error {
        PlatformWalletError::WalletNotFound(wallet_id) => {
            PlatformWalletError::WalletRemovedBeforeSend(wallet_id)
        }
        other => other,
    }
}

/// Run `apply` on the wallet manager, for a guard released on drop, which
/// cannot wait for the lock: now when the lock is free, otherwise on a
/// spawned task. Outside a runtime it is logged, and `what` stays until
/// restart.
pub(super) fn apply_detached(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    what: &'static str,
    apply: impl FnOnce(&mut WalletManager<PlatformWalletInfo>) + Send + 'static,
) {
    if let Ok(mut wm) = wallet_manager.try_write() {
        apply(&mut wm);
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        tracing::warn!(
            what,
            "released on drop outside a runtime; it stays until restart"
        );
        return;
    };
    let wallet_manager = Arc::clone(wallet_manager);
    runtime.spawn(async move {
        let mut wm = wallet_manager.write().await;
        apply(&mut wm);
    });
}

/// `wallet_id`'s wallet in `wm` while it is still `generation`: `None` once
/// the wallet was removed, or re-created under its id, since. A guard that
/// releases what one generation took acts only through this, so it never
/// touches a replacement's state.
pub(super) fn generation_info_mut<'w>(
    wm: &'w mut WalletManager<PlatformWalletInfo>,
    wallet_id: &WalletId,
    generation: &Arc<WalletGeneration>,
) -> Option<&'w mut PlatformWalletInfo> {
    wm.get_wallet_info_mut(wallet_id)
        .filter(|info| Arc::ptr_eq(&info.generation, generation))
}

/// Release the reservation `attempt` holds on `sender`'s private request to
/// `recipient`, on the wallet generation `generation` only.
fn release_reservation(
    wm: &mut WalletManager<PlatformWalletInfo>,
    wallet_id: &WalletId,
    generation: &Arc<WalletGeneration>,
    sender: &Identifier,
    recipient: &Identifier,
    attempt: u64,
) {
    if let Some(managed) = generation_info_mut(wm, wallet_id, generation)
        .and_then(|info| info.identity_manager.managed_identity_mut(sender))
    {
        managed.release_private_reply(recipient, attempt);
    }
}

/// A private contact request payment a restoration reads, from the shielded
/// store's journal or from the redrive record of its spend: (sender,
/// recipient, account reference, the entry's commitment, the sender's read
/// position of the store when it paid, when the journal record kept it).
pub(crate) type JournaledPrivatePayment = (Identifier, Identifier, u32, [u8; 32], Option<u64>);

/// What [`reserve_unresolved_private_payments`] reserved.
#[derive(Debug, Default)]
pub(crate) struct ReservedPrivatePayments {
    /// The (sender, recipient) pairs reserved, each once, in the payments'
    /// order.
    pub(crate) restored: Vec<(Identifier, Identifier)>,
    /// Every payment left unresolved, reserved or with its sender not managed
    /// by the wallet, as (entry commitment, sender, recipient): the wallet's
    /// hold on each pair until its record is discharged.
    #[cfg_attr(not(feature = "shielded"), allow(dead_code))]
    pub(crate) unresolved: Vec<([u8; 32], Identifier, Identifier)>,
    /// The commitments of the payments whose request the sender's tracked
    /// request to its recipient records or supersedes, as a private sync that
    /// read the entry back settled it: their journal records are discharged,
    /// rather than read for again on every launch.
    #[cfg_attr(not(feature = "shielded"), allow(dead_code))]
    pub(crate) settled: Vec<[u8; 32]>,
}

/// The one step every restoration of a private contact request payment's
/// reservation takes, and every retarget of one: reserve the recipient of each
/// of `payments` that may still execute, in `info`, which the caller holds
/// under the wallet manager's write lock.
///
/// Fenced to `generation`, the wallet generation the caller's handle belongs
/// to: a wallet removed, or re-created under its id, since then is refused
/// with [`PlatformWalletError::WalletNotFound`] and nothing is reserved. The
/// check and the reservations are under the one lock a removal takes.
///
/// Left alone:
/// - a payment whose journal record was discharged in this session
///   ([`WalletPersister::private_entry_discharged`]): a restoration that read
///   it before the discharge, and reserves after the reservation was released,
///   would hold a pair no entry ever settles;
/// - one whose request the sender's tracked request to its recipient records
///   or supersedes, as a private sync that recorded it settled it, returned in
///   [`ReservedPrivatePayments::settled`] for its journal record to be
///   discharged;
/// - one whose sender the wallet does not manage, returned in
///   [`ReservedPrivatePayments::unresolved`] for the wallet to hold its pair.
///
/// The pair `paying` is retargeted to the entry of its first payment left to
/// reserve, as the entry about to be paid is not paid for; every other pair
/// keeps the entry it is reserved for, and gets one only when it has none.
pub(crate) fn reserve_unresolved_private_payments(
    info: &mut PlatformWalletInfo,
    generation: &Arc<WalletGeneration>,
    wallet_id: WalletId,
    persister: &WalletPersister,
    payments: &[JournaledPrivatePayment],
    paying: Option<(Identifier, Identifier)>,
) -> Result<ReservedPrivatePayments, PlatformWalletError> {
    if !Arc::ptr_eq(&info.generation, generation) {
        return Err(PlatformWalletError::WalletNotFound(hex::encode(wallet_id)));
    }
    let mut reserved = ReservedPrivatePayments::default();
    for &(sender, recipient, account_reference, commitment, _) in payments {
        if persister.private_entry_discharged(&commitment) {
            continue;
        }
        let Some(managed) = info.identity_manager.managed_identity_mut(&sender) else {
            reserved.unresolved.push((commitment, sender, recipient));
            continue;
        };
        if managed
            .dashpay()
            .outgoing_request(&recipient)
            .is_some_and(|tracked| records_or_supersedes(tracked, account_reference))
        {
            reserved.settled.push(commitment);
            continue;
        }
        reserved.unresolved.push((commitment, sender, recipient));
        let first = !reserved.restored.contains(&(sender, recipient));
        if paying == Some((sender, recipient)) {
            if first {
                managed.retarget_private_reply(recipient, commitment);
            }
        } else {
            managed.restore_private_reply(recipient, commitment);
        }
        if first {
            reserved.restored.push((sender, recipient));
        }
    }
    Ok(reserved)
}

/// The body of [`DashPayView::restore_private_payments`], over the wallet's
/// state alone, so a restoration deferred to a task while the shielded store
/// is busy runs it too.
#[cfg(feature = "shielded")]
pub(crate) async fn restore_journaled_private_payments(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    generation: &Arc<WalletGeneration>,
    persister: &WalletPersister,
    wallet_id: WalletId,
    payments: &[JournaledPrivatePayment],
    journal_authoritative: bool,
) -> Result<(Vec<(Identifier, Identifier)>, Vec<[u8; 32]>), PlatformWalletError> {
    let mut wm = wallet_manager.write().await;
    let info = wm
        .get_wallet_info_mut(&wallet_id)
        .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(wallet_id)))?;
    let ReservedPrivatePayments {
        restored,
        unresolved,
        settled,
    } = reserve_unresolved_private_payments(
        info, generation, wallet_id, persister, payments, None,
    )?;
    // A payment whose request its sender does not track may have had its
    // entry read past while what recorded it was lost (a flush the backend
    // failed for good): the sender's read goes back to where it was when it
    // paid, so the entry is read again, its request recorded, and the record
    // discharged once that is durable. A sender's read already before it
    // stays.
    let untracked: BTreeSet<[u8; 32]> = unresolved
        .iter()
        .map(|(commitment, _, _)| *commitment)
        .collect();
    for &(sender, _, _, commitment, store_position) in payments {
        if !untracked.contains(&commitment) {
            continue;
        }
        if let Some(managed) = info.identity_manager.managed_identity_mut(&sender) {
            managed.rewind_private_store_read_to(store_position.unwrap_or(0));
        }
    }
    // The wallet holds each unresolved payment's pair too, beyond its sender
    // identity, and whether or not it manages the sender, until its record is
    // discharged.
    persister.note_journaled_private_payments(unresolved);
    // Under the same lock, after the reservations: a send that sees an
    // identity's hold gone sees them.
    let identity_ids: Vec<Identifier> = info
        .identity_manager
        .all_identities()
        .iter()
        .map(|identity| identity.id())
        .collect();
    let mut unaccounted = 0usize;
    for identity_id in identity_ids {
        let Some(managed) = info.identity_manager.managed_identity_mut(&identity_id) else {
            continue;
        };
        if !managed.dashpay().private_payments_unrestored() {
            continue;
        }
        if !journal_authoritative && !managed.dashpay().private_replies_pending() {
            unaccounted += 1;
            continue;
        }
        if managed.note_private_payments_restored()
            && persister.persists_private_contact_scan_state()
        {
            store_private_position(
                persister,
                identity_id,
                managed.private_contact_requests_position_record(),
            );
        }
    }
    if unaccounted > 0 {
        return Err(PlatformWalletError::ShieldedRecoveryCorrupted {
            account_index: None,
            reason: format!(
                "{unaccounted} of the wallet's identities were loaded marking a private contact \
                 request payment that may be unresolved, and the shielded store's private \
                 payment journal for the wallet is new, so it cannot show that payment \
                 resolved: their contact requests stay held"
            ),
        });
    }
    Ok((restored, settled))
}

/// Store `owner`'s private read position record again, for a backend that
/// keeps it, as whether a private payment of `owner` may be unresolved
/// (`PrivateContactRequestsPosition::private_payments_unresolved`) may have
/// changed: a reservation was released or settled. Flushed when the backend
/// does not commit a store inline, so a cleared marker does not hold the
/// identity after a restart. A store or flush that fails is logged and
/// leaves the marker set, which holds the identity after a restart only
/// until the next restoration: that one clears it, the shielded store's
/// journal being open by then and showing the payment resolved. Never the
/// other way round.
///
/// A record dropped after it was stored, by a flush that failed for good or
/// by a drain of the backend the wallet did not make, goes the same way. This
/// is never the store that first marks a payment as unresolved: that one is
/// made durable before anything is paid
/// (`store_private_payment_marker_before_paying`). So what is dropped here
/// either repeats a marker the disk already has or clears one, and the note
/// that it was stored is forgotten once the loss is counted
/// (`WalletPersister::store_private_marker_record`), so the next comparison
/// stores it again.
///
/// Only while the wallet is still `generation`: a replacement under the id
/// stores its own records.
fn store_private_payment_marker(
    persister: &WalletPersister,
    wm: &WalletManager<PlatformWalletInfo>,
    wallet_id: &WalletId,
    generation: &Arc<WalletGeneration>,
    owner: &Identifier,
) {
    if !persister.persists_private_contact_scan_state() {
        return;
    }
    if let Some(managed) = wm
        .get_wallet_info(wallet_id)
        .filter(|info| Arc::ptr_eq(&info.generation, generation))
        .and_then(|info| info.identity_manager.managed_identity(owner))
    {
        store_private_position(
            persister,
            *owner,
            managed.private_contact_requests_position_record(),
        );
        if !persister.store_commits_inline() {
            if let Err(error) = persister.flush() {
                // Not known to be stored: the next comparison stores it again.
                persister.note_private_marker_stored(*owner, None);
                tracing::warn!(
                    owner = %owner,
                    %error,
                    "a private payment marker change is not flushed; the next restoration \
                     clears a stale one"
                );
            }
        }
    }
}

/// The changeset recording, for each contact one of `addresses` came from, the
/// shielded address `owner` keeps for it now, or its removal.
fn shielded_address_changeset(
    managed: &ManagedIdentity,
    owner: Identifier,
    addresses: &[(ContactRequest, Option<[u8; 43]>)],
) -> ContactChangeSet {
    let mut changeset = ContactChangeSet::default();
    for (record, _) in addresses {
        let key = (owner, record.sender_id);
        match managed
            .dashpay()
            .private_shielded_address(&record.sender_id)
        {
            Some(address) => {
                changeset.private_shielded_addresses.insert(key, address);
            }
            None => {
                changeset.removed_private_shielded_addresses.insert(key);
            }
        }
    }
    changeset
}

/// `position`, `owner`'s record, marked as holding a private payment that may
/// be unresolved while the wallet's journal keeps one of `owner`'s
/// (`WalletPersister::private_sender_journaled`): a marker is never stored
/// cleared while a payment the identity's own state no longer shows may still
/// execute.
pub(super) fn with_journaled_marker(
    persister: &WalletPersister,
    owner: Identifier,
    mut position: PrivateContactRequestsPosition,
) -> PrivateContactRequestsPosition {
    position.private_payments_unresolved |= persister.private_sender_journaled(&owner).is_some();
    position
}

/// Store `owner`'s private read position. A failed store leaves the cursor
/// advanced in memory: the next launch reads from the last position stored,
/// and ingest is a fixpoint.
fn store_private_position(
    persister: &WalletPersister,
    owner: Identifier,
    position: PrivateContactRequestsPosition,
) {
    let position = with_journaled_marker(persister, owner, position);
    let mut changeset = ContactChangeSet::default();
    changeset
        .private_contact_requests_positions
        .insert(owner, position);
    // Noted as stored only when no flush of the wallet's records failed for
    // good since before the store: one that did may have dropped the record.
    if let Err(error) = persister.store_private_marker_record(
        owner,
        position.private_payments_unresolved,
        changeset.into(),
    ) {
        tracing::warn!(
            owner = %owner, position = position.position, %error,
            "private read position not stored; the next launch reads from the last one stored"
        );
    }
}

/// Whether `managed`'s position record, stored now, would carry another
/// marker than the one `owner`'s record was last stored with in this session
/// (`WalletPersister::private_marker_stored`), for a backend that keeps it:
/// its identity's part and the journal's (`with_journaled_marker`) together,
/// so a journal record discharged after the identity's own reservation
/// settled clears it too. None stored this session counts as another.
fn private_marker_stale(
    persister: &WalletPersister,
    owner: Identifier,
    managed: &ManagedIdentity,
) -> bool {
    persister.persists_private_contact_scan_state()
        && persister.private_marker_stored(&owner)
            != Some(
                with_journaled_marker(
                    persister,
                    owner,
                    managed.private_contact_requests_position_record(),
                )
                .private_payments_unresolved,
            )
}

/// The local record of a private request: a [`ContactRequest`] carrying the
/// request's compact xpub and label encrypted under `shared_key`, the pair's
/// DIP-15 shared key, as a `contactRequest` document carries them. The IVs are
/// the two halves of the entry's `commitment`, so a rescan of the entry
/// rebuilds the same record, and the wallet's comparisons of a contact's
/// encrypted xpub hold across passes. Its core height is 0, which marks it
/// private ([`ContactRequest::came_privately`]); our receiving account for the
/// contact is then scanned from the wallet's birth.
#[allow(clippy::too_many_arguments)]
pub(super) fn private_request_record(
    sender_id: Identifier,
    recipient_id: Identifier,
    sender_key_index: KeyID,
    recipient_key_index: KeyID,
    request: &PrivateContactRequest,
    commitment: &[u8; 32],
    shared_key: &[u8; 32],
    created_at: u64,
) -> ContactRequest {
    let mut xpub_iv = [0u8; 16];
    let mut label_iv = [0u8; 16];
    xpub_iv.copy_from_slice(&commitment[..16]);
    label_iv.copy_from_slice(&commitment[16..]);
    let mut record = ContactRequest::new(
        sender_id,
        recipient_id,
        sender_key_index,
        recipient_key_index,
        request.account_reference,
        encrypt_extended_public_key(shared_key, &xpub_iv, &request.extended_public_key),
        0,
        created_at,
    );
    record.encrypted_account_label = request
        .account_label
        .as_deref()
        .map(|label| encrypt_account_label(shared_key, &label_iv, label));
    record.auto_accept_proof = request.auto_accept_proof.clone();
    record
}

/// Whether `key` is one a private contact request entry can be sealed to,
/// which a private sync scans the store with.
fn scanning_key(key: &IdentityPublicKey) -> bool {
    key.key_type() == KeyType::ECDSA_SECP256K1 && recipient_key_purpose_is_valid(key.purpose())
}

/// Whether a private sync reads DashPay's private contact request store for
/// `managed`: it has an HD index the wallet derives its keys at, and a key an
/// entry can be sealed to (`DashPayView::private_scan_identities`).
fn scans_private_store(managed: &ManagedIdentity) -> bool {
    managed.identity_index.is_some() && managed.identity.public_keys().values().any(scanning_key)
}

/// The public key of `identity`'s key `key_id`.
fn identity_public_key(
    identity: &Identity,
    key_id: KeyID,
) -> Result<PublicKey, PlatformWalletError> {
    let key = identity.public_keys().get(&key_id).ok_or_else(|| {
        PlatformWalletError::InvalidIdentityData(format!(
            "identity {} has no key {key_id}",
            identity.id()
        ))
    })?;
    PublicKey::from_slice(key.data().as_slice()).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!(
            "key {key_id} of identity {} is not a secp256k1 key: {e}",
            identity.id()
        ))
    })
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Send a private contact request from `sender_identity_id` to
    /// `recipient_identity_id`: the request a `contactRequest` document would
    /// carry (our receiving xpub for the pair, the masked account reference,
    /// the label and the auto-accept proof) plus the shielded address the
    /// wallet derives for the recipient
    /// (`IdentityWallet::contact_shielded_address`),
    /// signed by `signer` with one of the sender's signing keys, sealed in the
    /// crypto provider to the recipient's DashPay key, then appended by `pay`,
    /// which pays for it from the shielded pool and returns the metadata of
    /// the proof that it was appended
    /// (`PlatformWallet::send_private_contact_request`).
    ///
    /// The keys and the account reference are chosen as for a document send,
    /// so a later private request to the same recipient rotates past this
    /// one; a later public one is refused
    /// ([`PlatformWalletError::PrivateContactRequestNeedsPrivateReply`]).
    ///
    /// One private request to a recipient is in flight at a time: it is
    /// reserved before sealing, and while it is pending another is refused
    /// with [`PlatformWalletError::PrivateContactRequestPending`], as the store
    /// keeps every entry appended and a second payment could execute too. A
    /// public request to the recipient is refused the same way. While a public
    /// request to the recipient is unconfirmed (its broadcast may have been
    /// delivered, and no proof settled it yet), the send is refused with
    /// [`PlatformWalletError::PublicContactRequestUnconfirmed`] before anything
    /// is reserved or paid.
    ///
    /// The proof `pay` waits for shows the notes spent, not the entry
    /// appended, so a paid request is recorded only once read back: a private
    /// sync of a few pages follows the payment, and records the request from
    /// the store as it records any request the identity sent. If it is not
    /// read back yet, the send returns `PrivateContactRequestPending` and the
    /// request stays pending until a later sync reads it. Any outcome of the
    /// payment keeps it pending the same way, unless its transition provably
    /// never left the wallet, which releases it, as does a send dropped before
    /// its payment started: `pay` gets a [`PaymentStarted`] it marks right
    /// before anything it does may reach the network, after any resolving it
    /// awaits first. `pay` itself may return `PrivateContactRequestPending` to
    /// keep the request pending unpaid. The reservation is in memory; a
    /// payment that may reach the network is first journaled in the shielded
    /// store, whose restoration after a restart holds its pair again
    /// (`PlatformWallet::restore_private_contact_payments`).
    ///
    /// Every contact request reads the store from the identity's cursor to its
    /// end first, with the keys Platform proves the identity holds, which
    /// records a request paid for in an earlier process or on another device;
    /// while that read cannot finish, the send is refused with
    /// [`PlatformWalletError::PrivateContactStoreNotRead`], nothing sealed or
    /// paid.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_private_contact_request<S, C, F, Fut>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
        pay: F,
    ) -> Result<ContactRequest, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = Result<ResponseMetadata, PlatformWalletError>> + Send,
    {
        self.send_private_request(
            sender_identity_id,
            recipient_identity_id,
            account_label,
            auto_accept_proof,
            signer,
            crypto,
            false,
            pay,
        )
        .await?
        .ok_or_else(|| {
            PlatformWalletError::InvalidParameter(
                "no private contact request was sent: only a reply adopts one already sent"
                    .to_string(),
            )
        })
    }

    /// Reply privately to `request`, paid by `pay`: `AlreadyReplied`, with
    /// nothing sealed or paid, when a request to its sender is tracked by the
    /// time the pair is reserved (another accept's reply, recorded in
    /// between), which the accept then adopts.
    pub(super) async fn send_private_reply<S, C, F, Fut>(
        &self,
        request: &ContactRequest,
        signer: &S,
        crypto: &C,
        pay: F,
    ) -> Result<ReplyOutcome, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = Result<ResponseMetadata, PlatformWalletError>> + Send,
    {
        Ok(
            match self
                .send_private_request(
                    &request.recipient_id,
                    &request.sender_id,
                    None,
                    AutoAcceptProofSource::None,
                    signer,
                    crypto,
                    true,
                    pay,
                )
                .await?
            {
                Some(_) => ReplyOutcome::Sent,
                None => ReplyOutcome::AlreadyReplied,
            },
        )
    }

    /// [`Self::send_private_contact_request`], for a reply when
    /// `adopt_reply`: then a request to the recipient tracked once the store
    /// was read and the pair is reserved, in the same lock, is adopted
    /// rather than rotated past, and `None` comes back with nothing paid.
    #[allow(clippy::too_many_arguments)]
    async fn send_private_request<S, C, F, Fut>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
        adopt_reply: bool,
        pay: F,
    ) -> Result<Option<ContactRequest>, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = Result<ResponseMetadata, PlatformWalletError>> + Send,
    {
        // Before anything is read, sealed or paid: a payment no restart could
        // see would leave its pair unheld.
        if !self.persister.persists_private_contact_scan_state() {
            return Err(PlatformWalletError::PrivateContactRecoveryUnsupported);
        }
        // A private payment from an earlier process may hold this pair, which
        // only a restoration from the shielded store's journal shows: until
        // one succeeds, no private request is paid for either.
        if self
            .private_payments_still_unrestored(sender_identity_id)
            .await?
        {
            return Err(PlatformWalletError::PrivateContactPaymentsNotRestored);
        }
        Box::pin(self.read_private_store_and_keys(sender_identity_id, crypto)).await?;
        self.release_discharged_private_requests().await?;
        // A public request to the recipient whose outcome is unconfirmed is
        // settled first where proof allows; while it stands nothing is
        // reserved. Its bytes are not broadcast again from here: this send is
        // about to take the pair privately.
        Box::pin(self.settle_unconfirmed_public_request_logged(
            sender_identity_id,
            recipient_identity_id,
            false,
        ))
        .await;
        // Held beyond the sender identity: a journaled payment's pair outlives
        // the identity's removal, and holds for a sender loaded after it was
        // restored, until its record is discharged.
        let held_by_wallet = self
            .persister
            .private_pair_journaled(sender_identity_id, recipient_identity_id);
        let reserved = self
            .with_managed(sender_identity_id, |managed| {
                if adopt_reply
                    && managed
                        .dashpay()
                        .outgoing_request(recipient_identity_id)
                        .is_some()
                {
                    return None;
                }
                // An earlier public request to the pair blocks this one,
                // refused before anything is reserved or paid (`NotSent`,
                // not retryable until that one settles).
                if managed
                    .dashpay()
                    .public_contact_request_unconfirmed(recipient_identity_id)
                {
                    return Some(Err(PlatformWalletError::PublicContactRequestUnconfirmed(
                        *recipient_identity_id,
                    )
                    .before_dispatch()));
                }
                if held_by_wallet {
                    return Some(Ok(None));
                }
                Some(Ok(managed.reserve_private_reply(*recipient_identity_id)))
            })
            .await
            .map_err(removed_before_send)?;
        let Some(reserved) = reserved else {
            return Ok(None);
        };
        let attempt = reserved?.ok_or(PlatformWalletError::PrivateContactRequestPending(
            *recipient_identity_id,
        ))?;
        let mut reservation = PrivateReplyReservation {
            wallet_manager: Arc::clone(&self.wallet_manager),
            persister: self.persister.clone(),
            wallet_id: self.wallet_id,
            generation: Arc::clone(&self.generation),
            sender: *sender_identity_id,
            recipient: *recipient_identity_id,
            attempt,
            payment_started: PaymentStarted::default(),
            payment_may_have_executed: false,
            kept: false,
        };
        let sent = self
            .send_reserved_private_contact_request(
                sender_identity_id,
                recipient_identity_id,
                account_label,
                auto_accept_proof,
                signer,
                crypto,
                &mut reservation,
                pay,
            )
            .await;
        // A payment that may have executed keeps the request pending, its
        // marker set: one that reached the network and then failed too, as
        // its entry may still be appended, unless its transition provably
        // never left the wallet.
        let keep_pending = reservation.payment_may_have_executed
            || matches!(
                sent.as_ref()
                    .map_err(PlatformWalletError::dispatched_source),
                Err(PlatformWalletError::PrivateContactRequestPending(_)
                    | PlatformWalletError::ShieldedSpendUnconfirmed { .. }
                    | PlatformWalletError::ShieldedBroadcastMaybeDelivered(_))
            );
        if keep_pending {
            reservation.keep();
        } else {
            reservation.release().await;
        }
        sent.map(Some)
    }

    /// Read DashPay's private contact request store for `identity_id` from its
    /// cursor until a pass of this call reaches the store's end, with its
    /// current keys and nothing held back (one proved page at the end when the
    /// cursor is there), before a contact request from it, public or private,
    /// or an acceptance, is decided: a request that landed since the last read,
    /// from another device of the identity or from a contact, then holds the
    /// pair here too. A request that lands after this read is not seen. Runs
    /// private syncs of [`PRIVATE_STORE_READ_PAGES`] pages, at most
    /// [`PRIVATE_STORE_READ_PASSES`] of them, and refuses with
    /// [`PlatformWalletError::PrivateContactStoreNotRead`] when they stop
    /// advancing or run out first. A sync error comes back as it is. Returns
    /// whether the store was read for the identity: one the private sync does
    /// not read, with no HD index or no key an entry can be sealed to or from,
    /// sends no private request and reads nothing, so it is not held.
    async fn read_private_store_to_end<C>(
        &self,
        identity_id: &Identifier,
        crypto: &C,
    ) -> Result<bool, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        // Keys added since the store was read rewind it first.
        self.reconcile_private_scan_keys().await?;
        let (identities, _) = self.private_scan_identities().await?;
        if !identities
            .iter()
            .any(|identity| identity.identity_id == *identity_id)
        {
            return Ok(false);
        }
        let mut position = identities
            .iter()
            .map(|identity| identity.position)
            .min()
            .unwrap_or_default();
        for _ in 0..PRIVATE_STORE_READ_PASSES {
            let report = self
                .sync_private_contact_requests(crypto, PRIVATE_STORE_READ_PAGES)
                .await?;
            if report.read_to_end.contains(identity_id) {
                return Ok(true);
            }
            if report.next_position <= position {
                break;
            }
            position = report.next_position;
        }
        Err(PlatformWalletError::PrivateContactStoreNotRead(
            *identity_id,
        ))
    }

    /// [`Self::read_private_store_to_end`], shown to cover the identity's keys:
    /// after the read, `identity_id` is fetched from Platform, proved, and its
    /// keys folded into the cached identity (`IdentityWallet::refresh_identity`'s
    /// fold). A DashPay encryption or decryption key another device added, to
    /// which a request in the store may be sealed, changes the identity's
    /// scanning keys, which rewinds its read (`Self::reconcile_private_scan_keys`),
    /// and the store is read again with it. A key added at a height is in no
    /// request in a page proved below it, so the read covers the keys once the
    /// fetch is proved at or above every page it read
    /// (`DashPayState::private_store_read_height`); a fetch proved below them,
    /// from a node behind, is made again. Up to [`PRIVATE_KEY_COVERAGE_ATTEMPTS`]
    /// rounds, then refused: with the SDK's stale node error
    /// (`StaleNodeError::Height`) when the fetch stayed below the pages, and
    /// with [`PlatformWalletError::PrivateContactStoreNotRead`] when the keys
    /// kept changing so the read never finished with them. A fetch that fails
    /// refuses as the SDK reported it. Nothing is reserved or sent before. One
    /// proved identity fetch when the first round covers it. Returns whether
    /// the store was read for the identity ([`Self::read_private_store_to_end`]).
    ///
    /// Run before every contact request and acceptance, public or private, so
    /// a reply another device sealed under a key this device had not folded in
    /// yet is adopted rather than paid for again.
    async fn read_private_store_and_keys<C>(
        &self,
        identity_id: &Identifier,
        crypto: &C,
    ) -> Result<bool, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        let mut uncovered = PrivateStoreCoverage::Unread;
        for _ in 0..PRIVATE_KEY_COVERAGE_ATTEMPTS {
            let read = self.read_private_store_to_end(identity_id, crypto).await?;
            let (_, identity_height) = self
                .fetch_and_fold_identity(identity_id, FoldStoreFailure::Log)
                .await?;
            self.reconcile_private_scan_keys().await?;
            match self
                .private_store_coverage(identity_id, identity_height)
                .await?
            {
                PrivateStoreCoverage::Covered => return Ok(read),
                coverage => uncovered = coverage,
            }
        }
        Err(match uncovered {
            PrivateStoreCoverage::IdentityBelow {
                identity_height,
                store_height,
            } => PlatformWalletError::Sdk(dash_sdk::Error::StaleNode(StaleNodeError::Height {
                expected_height: store_height,
                received_height: identity_height,
                tolerance_blocks: 0,
            })),
            PrivateStoreCoverage::Covered | PrivateStoreCoverage::Unread => {
                PlatformWalletError::PrivateContactStoreNotRead(*identity_id)
            }
        })
    }

    /// [`Self::read_private_store_and_keys`], before a public request or reply
    /// from `identity_id` is chosen or sent, so a private request, whether paid
    /// for in an earlier process, on another device, or by a contact, holds the
    /// pair here too. Returns whether the store was read for the identity: the
    /// claim of the pair checks, under the wallet's lifecycle gate, that the
    /// read is still to the end then (a rewind in between refuses).
    ///
    /// A network that serves no private documents yet holds none, so the SDK's
    /// refusal of the read reads as nothing to read, but only once a verified
    /// answer shows the network below the protocol version that serves them
    /// (`Sdk::network_proven_below`): a refusal alone does not say whether the
    /// network or this SDK is below it, and an SDK pinned below it refuses a
    /// store the network has. Without that evidence the refusal comes back as
    /// it is, and nothing is sent.
    ///
    /// Refused first, with nothing read, while the wallet's unconfirmed
    /// private payments may be unrestored
    /// ([`PlatformWalletError::PrivateContactPaymentsNotRestored`]): such a
    /// payment's entry is not in the store until it executes, so no read
    /// shows the pair it holds; only the shielded store's record of it does.
    /// That is so for a wallet a shielded build publishes with no shielded
    /// store configured when its persister keeps the private scan state, for
    /// one it loads with a persisted viewing key, for one whose restoration
    /// failed, and, in every build, for an identity loaded with its position
    /// record marking a private payment that may be unresolved
    /// (`PrivateContactRequestsPosition::private_payments_unresolved`).
    pub(super) async fn read_private_store_before_deciding<C>(
        &self,
        identity_id: &Identifier,
        crypto: &C,
    ) -> Result<bool, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        if self.private_payments_still_unrestored(identity_id).await? {
            return Err(PlatformWalletError::PrivateContactPaymentsNotRestored);
        }
        match Box::pin(self.read_private_store_and_keys(identity_id, crypto)).await {
            Err(PlatformWalletError::Sdk(
                refusal @ dash_sdk::Error::ProtocolVersionNotActive { required, .. },
            )) => match self.sdk.network_proven_below(required).await {
                Ok(true) => Ok(false),
                Ok(false) => Err(PlatformWalletError::Sdk(refusal)),
                Err(error) => {
                    tracing::warn!(
                        %error,
                        "the network's protocol version could not be verified; the private \
                         store is not taken as empty"
                    );
                    Err(PlatformWalletError::Sdk(refusal))
                }
            },
            read => read,
        }
    }

    /// Whether the private store read `identity_id`'s decisions rest on
    /// covers its keys as the fetch proved at `identity_height` shows them
    /// ([`Self::read_private_store_before_deciding`]).
    async fn private_store_coverage(
        &self,
        identity_id: &Identifier,
        identity_height: u64,
    ) -> Result<PrivateStoreCoverage, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let managed = wm
            .get_wallet_info(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?
            .identity_manager
            .managed_identity(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        // No key a request can be sealed to that the wallet derives: the
        // private sync does not read for it, and nothing holds it.
        if !scans_private_store(managed) {
            return Ok(PrivateStoreCoverage::Covered);
        }
        let dashpay = managed.dashpay();
        if !dashpay.private_contact_requests_read() {
            return Ok(PrivateStoreCoverage::Unread);
        }
        Ok(match dashpay.private_store_read_height() {
            Some(store_height) if store_height <= identity_height => PrivateStoreCoverage::Covered,
            Some(store_height) => PrivateStoreCoverage::IdentityBelow {
                identity_height,
                store_height,
            },
            None => PrivateStoreCoverage::Unread,
        })
    }

    /// Rewind the private read position and the read flag of each of the
    /// wallet's identities whose scanning keys changed since they were set
    /// (`ManagedIdentity::reconcile_private_scan_keys`), storing the rewind
    /// for a backend that keeps the position. A refresh that folds in a key
    /// another device added is caught here, before the next scan or send.
    pub(crate) async fn reconcile_private_scan_keys(&self) -> Result<(), PlatformWalletError> {
        let persists_scan_state = self.persister.persists_private_contact_scan_state();
        let mut wm = self.wallet_manager.write().await;
        let info = self.current_wallet_info_mut(&mut wm)?;
        let identity_ids: Vec<Identifier> = info
            .identity_manager
            .all_identities()
            .iter()
            .map(|identity| identity.id())
            .collect();
        for identity_id in identity_ids {
            let Some(managed) = info.identity_manager.managed_identity_mut(&identity_id) else {
                continue;
            };
            if let Some(position) = managed.reconcile_private_scan_keys() {
                if persists_scan_state {
                    store_private_position(&self.persister, identity_id, position);
                }
            }
        }
        Ok(())
    }

    /// Store `owner`'s position record, marking it as holding a private payment
    /// that may be unresolved, durably, before anything is paid
    /// (`WalletPersister::store_durably`): flushed when the backend does not
    /// commit a store inline, and trusted only when no other flush of the
    /// wallet's records can have dropped it. A backend that does not keep the
    /// marker refuses the payment
    /// ([`PlatformWalletError::PrivateContactRecoveryUnsupported`]), and a
    /// store that is not known to be durable refuses it too, with nothing
    /// paid: a payment a restart could not see would leave the pair unheld.
    ///
    /// Clearing the marker once the payment resolves is not flushed: a clear
    /// that is lost only holds the identity after a restart until a
    /// restoration clears it, which fails closed.
    ///
    /// Stored only while the wallet is still this handle's generation, under
    /// the wallet lock a removal takes: a handle whose wallet was removed, or
    /// re-created under its id, since is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], nothing stored or
    /// paid.
    async fn store_private_payment_marker_before_paying(
        &self,
        owner: &Identifier,
        marker: PrivateContactRequestsPosition,
    ) -> Result<(), PlatformWalletError> {
        if !self.persister.persists_private_contact_scan_state() {
            return Err(PlatformWalletError::PrivateContactRecoveryUnsupported);
        }
        let wm = self.wallet_manager.read().await;
        if !wm
            .get_wallet_info(&self.wallet_id)
            .is_some_and(|info| Arc::ptr_eq(&info.generation, &self.generation))
        {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id,
            )));
        }
        let mut changeset = ContactChangeSet::default();
        changeset
            .private_contact_requests_positions
            .insert(*owner, marker);
        // Not known to be stored until it is durable.
        self.persister.note_private_marker_stored(*owner, None);
        self.persister
            .store_durably(changeset.into())
            .map_err(|error| {
                PlatformWalletError::Persistence(format!(
                    "the private contact request's unresolved payment was not stored durably, so \
                     it is not paid for: {error}"
                ))
            })?;
        self.persister
            .note_private_marker_stored(*owner, Some(marker.private_payments_unresolved));
        drop(wm);
        Ok(())
    }

    /// Whether a contact request from `identity_id` waits for the wallet's
    /// private payments to be restored: the wallet is held
    /// (`WalletPersister::private_payments_unrestored`), or the identity was
    /// loaded marking a private payment no restoration has restored since
    /// ([`Self::private_payments_unrestored`]). When it is, one more
    /// restoration runs first, without waiting on the shielded store, once the
    /// wallet built one with a shielded coordinator
    /// (`WalletPersister::retry_private_payment_restore`): a restoration that
    /// failed, or was deferred, lifts at the next send rather than only at a
    /// later configure or bind.
    pub(crate) async fn private_payments_still_unrestored(
        &self,
        identity_id: &Identifier,
    ) -> Result<bool, PlatformWalletError> {
        let held = self.persister.private_payments_unrestored()
            || self.private_payments_unrestored(identity_id).await?;
        #[cfg(feature = "shielded")]
        if held && self.persister.retry_private_payment_restore().await {
            return Ok(self.persister.private_payments_unrestored()
                || self.private_payments_unrestored(identity_id).await?);
        }
        Ok(held)
    }

    /// Whether `identity_id` was loaded with a private contact request payment
    /// that may be unresolved and no restoration has restored it since
    /// ([`DashPayState::private_payments_unrestored`]).
    ///
    /// [`DashPayState::private_payments_unrestored`]: crate::wallet::identity::DashPayState::private_payments_unrestored
    pub(crate) async fn private_payments_unrestored(
        &self,
        identity_id: &Identifier,
    ) -> Result<bool, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let managed = wm
            .get_wallet_info(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?
            .identity_manager
            .managed_identity(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        Ok(managed.dashpay().private_payments_unrestored())
    }

    /// What a contact request from `identity_id` waits for, as the wallet
    /// decides it ([`PrivateContactReadiness`]). Not a pure read: a journal
    /// record discharged since is applied first, under the wallet's write
    /// lock, as a send would see it; then it reads live wallet state.
    pub async fn private_contact_readiness(
        &self,
        identity_id: &Identifier,
    ) -> Result<PrivateContactReadiness, PlatformWalletError> {
        // A discharge reads as a send would see it.
        self.release_discharged_private_requests().await?;
        let wallet_held = self.persister.private_payments_unrestored();
        let journaled = self
            .persister
            .private_sender_journaled(identity_id)
            .is_some();
        let wm = self.wallet_manager.read().await;
        let dashpay = wm
            .get_wallet_info(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?
            .identity_manager
            .managed_identity(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?
            .dashpay();
        let private_payments_restored = !wallet_held && !dashpay.private_payments_unrestored();
        Ok(PrivateContactReadiness {
            private_payments_restored,
            private_store_read: dashpay.private_contact_requests_read(),
            unresolved_private_payment: dashpay.private_payments_unresolved() || journaled,
            private_payments_restore_failure: self
                .persister
                .private_payment_restore_failure()
                .filter(|_| !private_payments_restored),
        })
    }

    /// Whether a contact request from `sender` to `recipient`, public or
    /// private, is held for a private one, as a send decides it: a private
    /// request to the recipient is reserved (being paid for, or paid and not
    /// read back), or a private payment the shielded store's journal keeps
    /// unresolved holds the pair, whether or not the sender identity was
    /// removed and added again since (`WalletPersister::private_pair_journaled`).
    /// A journal record discharged since is applied first, so a discharge reads
    /// as freed with no send or sync in between. The per-contact read a host
    /// shows; `DashPayState::private_reply_pending` reads only the identity's
    /// own reservation.
    pub async fn private_pair_held(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
    ) -> Result<bool, PlatformWalletError> {
        self.release_discharged_private_requests().await?;
        let journaled = self.persister.private_pair_journaled(sender, recipient);
        let wm = self.wallet_manager.read().await;
        let reserved = wm
            .get_wallet_info(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?
            .identity_manager
            .managed_identity(sender)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender))?
            .dashpay()
            .private_reply_pending(recipient);
        Ok(reserved || journaled)
    }

    /// Whether any of the wallet's identities was loaded with a private
    /// contact request payment that may be unresolved and no restoration has
    /// restored it since.
    pub(crate) async fn any_private_payments_unrestored(&self) -> bool {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id).is_some_and(|info| {
            info.identity_manager
                .all_identities()
                .iter()
                .filter_map(|identity| info.identity_manager.managed_identity(&identity.id()))
                .any(|managed| managed.dashpay().private_payments_unrestored())
        })
    }

    /// Release the pending private requests whose payment's journal record
    /// was discharged (`WalletPersister::note_discharged_private_entries`):
    /// one proven expired, its anchor pruned with an input still unspent, can
    /// never be read back. Run before a private request is reserved, before a
    /// public one claims its pair, and by the private sync, so a retry needs
    /// no restart. Each identity's marker, its own part and the journal's, is
    /// stored again when it differs from the one last stored
    /// (`private_marker_stale`): a discharge clears the journal's part also
    /// for an identity whose own reservation a read-back already settled, so
    /// a reload does not hold it on a marker no payment backs. First, the
    /// read-back notices a failed flush kept are retried
    /// (`WalletPersister::note_read_back_once_durable`).
    pub(crate) async fn release_discharged_private_requests(
        &self,
    ) -> Result<(), PlatformWalletError> {
        // Read-back notices a failed flush kept, retried first: their journal
        // records are discharged once noted.
        #[cfg(feature = "shielded")]
        self.persister.note_read_back_once_durable([]);
        if !self.persister.has_unreleased_discharged_private_entries() {
            return Ok(());
        }
        // Taken only once the wallet is locked and found, this handle's
        // generation, and applied with nothing awaited in between.
        let mut wm = self.wallet_manager.write().await;
        let info = self.current_wallet_info_mut(&mut wm)?;
        let discharged = self.persister.take_unreleased_discharged_private_entries();
        let identity_ids: Vec<Identifier> = info
            .identity_manager
            .all_identities()
            .iter()
            .map(|identity| identity.id())
            .collect();
        let mut changed = Vec::new();
        for identity_id in identity_ids {
            if let Some(managed) = info.identity_manager.managed_identity_mut(&identity_id) {
                managed.release_discharged_private_replies(&discharged);
                if private_marker_stale(&self.persister, identity_id, managed) {
                    changed.push(identity_id);
                }
            }
        }
        for identity_id in changed {
            store_private_payment_marker(
                &self.persister,
                &wm,
                &self.wallet_id,
                &self.generation,
                &identity_id,
            );
        }
        Ok(())
    }

    /// Run `f` on the managed identity `identity_id` under the wallet lock.
    async fn with_managed<R>(
        &self,
        identity_id: &Identifier,
        f: impl FnOnce(&mut ManagedIdentity) -> R,
    ) -> Result<R, PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let managed = self
            .current_wallet_info_mut(&mut wm)?
            .identity_manager
            .managed_identity_mut(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        Ok(f(managed))
    }

    /// The body of [`Self::send_private_contact_request`], once the request
    /// to the recipient is reserved by `reservation`, which it keeps right
    /// before paying.
    #[allow(clippy::too_many_arguments)]
    async fn send_reserved_private_contact_request<S, C, F, Fut>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
        reservation: &mut PrivateReplyReservation,
        pay: F,
    ) -> Result<ContactRequest, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = Result<ResponseMetadata, PlatformWalletError>> + Send,
    {
        // A private request is keyed by the secp256k1 key exchange: its keys are
        // those of a classical request.
        let PreparedContactRequest {
            sender_identity,
            identity_index: _,
            sender_key_index,
            sender_enc_path,
            recipient_identity,
            recipient_key_index,
            recipient_enc_pubkey,
            account_index,
            contact_xpub_ext,
            xpub_bytes,
            account_reference,
            auto_accept_proof,
        } = self
            .prepare_contact_request(
                sender_identity_id,
                recipient_identity_id,
                auto_accept_proof,
                crypto,
            )
            .await?;
        let recipient_enc_pubkey = recipient_enc_pubkey.ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(
                "a request keyed by the secp256k1 key exchange was prepared without the \
                 recipient's key"
                    .to_string(),
            )
        })?;
        // Our shielded payment address for this contact, derived as a public
        // request's is (`IdentityWallet::contact_shielded_address`): the address
        // the sender's shielded account gives this request alone, or none.
        let shielded_address = self
            .contact_shielded_address(
                sender_identity_id,
                recipient_identity_id,
                account_reference,
                crypto,
            )
            .await?;
        let extended_public_key: [u8; COMPACT_XPUB_LEN] =
            xpub_bytes.as_slice().try_into().map_err(|_| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "the receiving xpub is {} bytes, not the {COMPACT_XPUB_LEN}-byte compact form",
                    xpub_bytes.len()
                ))
            })?;
        let request = PrivateContactRequest {
            account_reference,
            extended_public_key,
            account_label,
            auto_accept_proof,
            shielded_address: shielded_address.as_ref().map(|derived| derived.address),
        };

        // The request is signed as a public request's transition is: by the
        // first signing key of the sender the signer holds, of those the SDK
        // lets sign it (level, type, contract bounds). A key the signer reports
        // unavailable when asked to sign is passed over and the next one signs
        // (`SigningAttempts`), chosen from the identity as the wallet holds it
        // then, which is also the one the entry is sealed with: the signature is
        // detached, and nothing leaves the wallet before it is sealed below. The
        // first key is chosen before the request's signing data is built, so a
        // sender with no key refuses for that first.
        let contract = dashpay_contract()?;
        let attempts = SigningAttempts::new(signer);
        let signing_identity = std::sync::Mutex::new(sender_identity.clone());
        let select_signing_key = || async {
            let identity = self.sender_identity_now(sender_identity_id).await?;
            let key = first_available(
                private_contact_request_signing_keys(&contract, &identity)?.into_iter(),
                &attempts,
            )?
            .cloned()
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(
                    "the sender identity has no enabled AUTHENTICATION key at HIGH or CRITICAL, \
                     bound to no other contract, to sign a private contact request with"
                        .to_string(),
                )
            })?;
            *signing_identity
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = identity;
            Ok::<_, PlatformWalletError>(key)
        };
        let first_signing_key = select_signing_key().await?;
        let signing_data = private_contact_request_signing_data(
            &contract,
            &sender_identity,
            sender_key_index,
            &recipient_identity,
            recipient_key_index,
            &request,
            self.sdk.version(),
        )?;
        let (signing_key, signature) = attempts
            .sign_with_a_usable_key_after(first_signing_key, select_signing_key, |signing_key| {
                let (attempts, signing_data) = (&attempts, &signing_data);
                async move {
                    let signature =
                        private_contact_request_signature(attempts, &signing_key, signing_data)
                            .await?;
                    Ok((signing_key, signature))
                }
            })
            .await?;
        // The identity the signing key was chosen from, which holds it.
        let signing_identity = signing_identity
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        // Wiped on drop, so a send dropped while the seal is awaited wipes it too.
        let mut esk_seed = Zeroizing::new([0u8; 32]);
        StdRng::try_from_os_rng()
            .map_err(|error| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "the OS RNG failed while sealing a private contact request: {error}"
                ))
            })?
            .fill_bytes(&mut *esk_seed);
        let sealed = crypto
            .seal_private_contact_request(
                &sender_enc_path,
                &contract,
                &signing_identity,
                sender_key_index,
                signing_key.id(),
                &signature,
                &recipient_identity,
                recipient_key_index,
                &request,
                &esk_seed,
                self.sdk.version(),
            )
            .await;
        drop(esk_seed);
        let entry = sealed?;
        // An entry starts with its 32-byte commitment.
        let commitment: [u8; 32] = entry
            .as_slice()
            .get(..32)
            .and_then(|commitment| commitment.try_into().ok())
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(
                    "the provider sealed an entry shorter than its commitment".to_string(),
                )
            })?;
        let marker = self
            .with_managed(sender_identity_id, |managed| {
                managed.note_private_reply_commitment(
                    *recipient_identity_id,
                    reservation.attempt,
                    commitment,
                );
                managed.private_contact_requests_position_record()
            })
            .await
            .map_err(removed_before_send)?;
        // Before anything is paid, the identity is marked as holding a private
        // payment that may be unresolved: a process reopening the wallet before
        // the payment's reservation is restored, or in a build that cannot
        // restore it, holds its public requests until then.
        self.store_private_payment_marker_before_paying(sender_identity_id, marker)
            .await?;
        // What the record read back must carry, computed before paying.
        let shared_secret = crypto
            .ecdh_shared_secret(&sender_enc_path, &recipient_enc_pubkey)
            .await?;
        let expected = private_request_record(
            *sender_identity_id,
            *recipient_identity_id,
            sender_key_index,
            recipient_key_index,
            &request,
            &commitment,
            &shared_secret,
            0,
        );

        // The last step before the request is paid for: its shielded address was
        // derived from the key the account is still bound to, or nothing is paid, the
        // reservation is released as for any refusal before the payment, and the
        // send can be made again. A check, not a fence: a re-key that completes
        // before it is caught; one that completes while the payment is built and
        // broadcast is not, and no lock can be held across the payment, which
        // reads the key map itself.
        if let Some(shielded_address) = &shielded_address {
            self.check_contact_shielded_address(shielded_address)
                .await?;
        }

        // `pay` marks the payment started right before it may reach the
        // network: from then on the reservation is the sync's to settle,
        // whatever happens to this send.
        //
        // Nothing is held across this call, and nothing may be: a payment
        // from the shielded pool (`PlatformWallet::pay_private_contact_request`)
        // takes the wallet generation's lifecycle gate and the shielded
        // coordinator's operation admission itself, in the order a shielded
        // bind takes them, before the shielded store and the wallet manager
        // lock. The gate is write-preferring and not reentrant, so holding
        // it here would deadlock with a removal queued between the two
        // acquisitions; holding the wallet manager lock here would reverse a
        // bind's order. The sections of this send that take either have
        // ended above.
        let paid = pay(
            entry,
            reservation
                .payment_started
                .for_request(account_reference, marker.position),
        )
        .await;
        reservation.payment_may_have_executed =
            reservation.payment_started.may_have_reached_network();
        reservation.payment_started.mark();
        paid?;

        // Recorded only as the store proves it: read it back.
        if let Err(error) = self
            .sync_private_contact_requests(crypto, POST_SEND_SYNC_PAGES)
            .await
        {
            tracing::warn!(
                sender = %sender_identity_id,
                recipient = %recipient_identity_id,
                %error,
                "private contact request paid for; reading it back failed, a later sync reads it"
            );
        }
        // The payment went out, so nothing from here on reports a failure:
        // a handle that can no longer read the request back (its wallet
        // removed, or re-created under its id, or the identity removed,
        // since) reports it pending, as one not read back yet.
        let recorded = self
            .with_managed(sender_identity_id, |managed| {
                managed
                    .dashpay()
                    .outgoing_request(recipient_identity_id)
                    .filter(|tracked| {
                        tracked.account_reference == expected.account_reference
                            && tracked.encrypted_public_key == expected.encrypted_public_key
                    })
                    .cloned()
            })
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(
                    sender = %sender_identity_id,
                    recipient = %recipient_identity_id,
                    %error,
                    "private contact request paid for; it cannot be read back on this handle, \
                     so it is reported pending"
                );
                None
            });
        // Paid for: pending, never `NotSent` (the payment may execute).
        let Some(contact_request) = recorded else {
            return Err(
                PlatformWalletError::PrivateContactRequestPending(*recipient_identity_id)
                    .after_dispatch(),
            );
        };
        if let Err(e) = self
            .register_contact_account(
                sender_identity_id,
                recipient_identity_id,
                account_index,
                contact_xpub_ext,
            )
            .await
        {
            tracing::warn!(
                sender = %sender_identity_id,
                recipient = %recipient_identity_id,
                error = %e,
                "private contact request sent; its receiving account is not registered yet, the \
                 next sync registers it"
            );
        }
        Ok(contact_request)
    }

    /// Accept a contact request that came privately, replying privately: as
    /// [`Self::accept_contact_request_with_external_signer`], with the reply
    /// sent by [`Self::send_private_contact_request`], signed by `signer`
    /// and paid for by `pay`. The address the contact may pay us at
    /// privately is the one the wallet derives for this contact, as for any
    /// request it sends.
    ///
    /// As for the send, refused first for a persister that cannot keep a
    /// private payment's recovery marker
    /// ([`PlatformWalletError::PrivateContactRecoveryUnsupported`]) and while
    /// the wallet's private payments are not restored
    /// ([`PlatformWalletError::PrivateContactPaymentsNotRestored`]); then the
    /// store is read from the cursor to its end with the keys Platform proves
    /// the identity holds (`Self::read_private_store_and_keys`), so a reply
    /// paid for in an earlier process or on another device is adopted rather
    /// than paid for again; while that read cannot finish, the accept is
    /// refused with [`PlatformWalletError::PrivateContactStoreNotRead`]. A
    /// reply whose payment is unconfirmed since before a restart holds the
    /// pair from the moment the wallet's private payments are restored.
    pub async fn accept_private_contact_request<S, C, F, Fut>(
        &self,
        request: &ContactRequest,
        signer: &S,
        crypto: &C,
        pay: F,
    ) -> Result<EstablishedContact, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = Result<ResponseMetadata, PlatformWalletError>> + Send,
    {
        if !self.persister.persists_private_contact_scan_state() {
            return Err(PlatformWalletError::PrivateContactRecoveryUnsupported);
        }
        if self
            .private_payments_still_unrestored(&request.recipient_id)
            .await?
        {
            return Err(PlatformWalletError::PrivateContactPaymentsNotRestored);
        }
        Box::pin(self.read_private_store_and_keys(&request.recipient_id, crypto)).await?;
        Box::pin(
            self.accept_contact_request_replying_with(request, crypto, || {
                self.send_private_reply(request, signer, crypto, pay)
            }),
        )
        .await
    }

    /// Accept `request` replying the way it came: privately, paid by `pay`,
    /// when it came privately and we have sent its sender no request yet
    /// ([`Self::accept_private_contact_request`]); otherwise with a
    /// `contactRequest` document, or by adopting the reply already sent
    /// ([`Self::accept_contact_request_with_external_signer`]). The one accept
    /// a host calls: which reply a request takes is the wallet's decision.
    /// `pay` runs only for a private reply.
    ///
    /// The store is read from the cursor to its end first, before the reply
    /// is chosen, whatever the request: a reply paid for in an earlier process
    /// or on another device, to a public request too, is then adopted, with no
    /// payment and no public reply. While that read cannot finish, the accept
    /// is refused with [`PlatformWalletError::PrivateContactStoreNotRead`].
    /// On a network that serves no private documents yet, nothing is read.
    pub async fn accept_contact_request_replying_in_kind<S, C, F, Fut>(
        &self,
        request: &ContactRequest,
        signer: &S,
        crypto: &C,
        pay: F,
    ) -> Result<EstablishedContact, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = Result<ResponseMetadata, PlatformWalletError>> + Send,
    {
        Box::pin(self.read_private_store_before_deciding(&request.recipient_id, crypto)).await?;
        // Boxed: each accept's future holds a store read and a payment.
        if self.needs_private_reply(request).await {
            Box::pin(self.accept_private_contact_request(request, signer, crypto, pay)).await
        } else {
            Box::pin(self.accept_contact_request_with_external_signer(request, signer, crypto))
                .await
        }
    }

    /// The wallet's identities a pass reads the store for (those with an HD
    /// index, whose keys the signer can derive) and the paths of their keys:
    /// every `ECDSA_SECP256K1` decryption or encryption key, disabled ones
    /// included, as an entry sealed before a key was disabled still opens with
    /// it, and every such encryption key as a sender.
    async fn private_scan_identities(
        &self,
    ) -> Result<(Vec<ScannedIdentity>, PrivateDocumentKeyPaths), PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let info = wm
            .get_wallet_info(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
        let mut identities = Vec::new();
        let mut paths = PrivateDocumentKeyPaths::default();
        for identity in info.identity_manager.all_identities() {
            let identity_id = identity.id();
            let Some(managed) = info.identity_manager.managed_identity(&identity_id) else {
                continue;
            };
            let Some(identity_index) = managed.identity_index else {
                continue;
            };
            let path = |key_id| {
                IdentityWallet::<B>::identity_auth_derivation_path(
                    self.sdk.network,
                    KeyDerivationType::ECDSA,
                    identity_index,
                    key_id,
                )
            };
            let mut recipient_paths = Vec::new();
            for (key_id, key) in managed.identity.public_keys() {
                if !scanning_key(key) {
                    continue;
                }
                recipient_paths.push((*key_id, path(*key_id)?));
                if key.purpose() == Purpose::ENCRYPTION {
                    paths.senders.push((identity_id, *key_id, path(*key_id)?));
                }
            }
            if recipient_paths.is_empty() {
                continue;
            }
            paths.recipients.push((identity_id, recipient_paths));
            identities.push(ScannedIdentity {
                identity_id,
                identity_index,
                position: managed.dashpay().private_contact_requests_position(),
                failed: false,
                rewound: false,
                key_fingerprint: managed.private_scan_key_fingerprint(),
            });
        }
        Ok((identities, paths))
    }

    /// Read DashPay's private contact request store for the wallet's
    /// identities, at most `max_pages` pages from the earliest of their
    /// cursors, and ingest what it holds for them: requests to them, each
    /// checked against the keys of its sender and of the identity it is to,
    /// and requests they sent, recovered from the store alone and checked to
    /// be theirs. Contacts establish, and their DashPay accounts are queued,
    /// as the document sync does. A request older than the one tracked with
    /// the same contact, either way and from either channel, is passed over.
    ///
    /// A request that came privately carries no auto-accept proof into the
    /// wallet: accepting it replies privately, which pays from the shielded
    /// pool, so it is accepted by hand
    /// ([`Self::accept_private_contact_request`]).
    ///
    /// Refused with [`PlatformWalletError::SeedMismatch`], before any page
    /// is read and with no position moved, when `crypto` does not resolve
    /// this wallet's seed ([`IdentityWallet::verify_seed_binds`]): another
    /// seed derives valid but unrelated keys, which open nothing, so its pass
    /// would record as read pages holding requests it never saw, and nothing
    /// rewinds them once the provider is fixed.
    pub async fn sync_private_contact_requests<C>(
        &self,
        crypto: &C,
        max_pages: usize,
    ) -> Result<PrivateContactSyncReport, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        self.release_discharged_private_requests().await?;
        self.reconcile_private_scan_keys().await?;
        let (mut identities, paths) = self.private_scan_identities().await?;
        let mut report = PrivateContactSyncReport::default();
        let Some(start) = identities.iter().map(|identity| identity.position).min() else {
            report.complete = true;
            return Ok(report);
        };
        // Before anything is read or recorded: once a pass, as the keys it
        // scans with all come from the same provider.
        self.verify_seed_binds(crypto).await?;
        let identity_indexes: BTreeMap<Identifier, u32> = identities
            .iter()
            .map(|identity| (identity.identity_id, identity.identity_index))
            .collect();
        let key_path = |identity_id: &Identifier, key_id: KeyID| {
            let identity_index = identity_indexes
                .get(identity_id)
                .copied()
                .ok_or_else(|| PlatformWalletError::IdentityNotFound(*identity_id))?;
            IdentityWallet::<B>::identity_auth_derivation_path(
                self.sdk.network,
                KeyDerivationType::ECDSA,
                identity_index,
                key_id,
            )
        };
        let contract = dashpay_contract()?;
        // Fetched once a pass, and again when a later page's entries are newer
        // than the proof: the senders and the wallet's own identities, whose
        // keys a request is checked against as they were when it was appended.
        let mut proved_identities: BTreeMap<Identifier, ProvedIdentity> = BTreeMap::new();
        // The recipients of the requests the wallet's identities sent, read for
        // the key id of the key a request is sealed to, as they were when it
        // was appended or later.
        let mut recipients: BTreeMap<Identifier, ProvedIdentity> = BTreeMap::new();
        report.next_position = start;
        // The largest store size a page proved, in this pass or an earlier
        // pass or call (`WalletPersister::private_store_size_proved`): the pass
        // reaches the store's end only there. A later page from a node behind,
        // its store ending at that page's end, shows an older end.
        let mut pass_total: u64 = self.persister.private_store_size_proved();
        let persists_scan_state = self.persister.persists_private_contact_scan_state();

        // The pages are fetched many at once while earlier ones are processed,
        // and scanned in batches of those ready, one key derivation a batch.
        let mut batches = std::pin::pin!(self
            .sdk
            .private_document_pages_with_heights(
                contract.id(),
                PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                start,
                MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES,
            )
            .take(max_pages)
            .ready_chunks(PRIVATE_SCAN_BATCH_PAGES));
        while let Some(batch) = batches.next().await {
            // The pages before a failed fetch are processed, then the error
            // ends the pass.
            let mut fetched = Vec::with_capacity(batch.len());
            let mut failure = None;
            for page in batch {
                match page {
                    Ok(page) => fetched.push(page),
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                }
            }
            let scans = if fetched.is_empty() {
                Vec::new()
            } else {
                let pages: Vec<(u64, &PrivateDocumentEntries)> = fetched
                    .iter()
                    .map(|(page, _)| (page.start_position, &page.entries))
                    .collect();
                crypto
                    .scan_private_document_pages(
                        &paths,
                        contract.id(),
                        PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                        &pages,
                    )
                    .await?
            };
            if scans.len() != fetched.len() {
                return Err(PlatformWalletError::InvalidIdentityData(format!(
                    "the crypto provider sorted {} pages into {} scans",
                    fetched.len(),
                    scans.len()
                )));
            }
            let mut reached_end = false;
            // The heights each page's reads were proved at, in the scans' order: no entry a
            // page holds was appended above the highest, nor sealed to a key added above it,
            // and the page shows the store at least as of the lowest.
            let page_heights: Vec<PrivateDocumentPageHeights> =
                fetched.iter().map(|(_, heights)| *heights).collect();
            for (scan, heights) in scans.into_iter().zip(page_heights) {
                report.pages_read += 1;
                let stale: BTreeMap<Identifier, u64> = private_contact_request_identities(&scan)
                    .into_iter()
                    .filter(|(identity_id, height)| {
                        proved_identities
                            .get(identity_id)
                            .is_none_or(|proved| proved.proved_at_height < *height)
                    })
                    .collect();
                proved_identities.extend(
                    self.sdk
                        .fetch_private_contact_request_identities(&stale)
                        .await?,
                );
                let read = private_contact_requests_from_scan(
                    &contract,
                    scan,
                    &proved_identities,
                    self.sdk.version(),
                )?;
                pass_total = pass_total.max(read.total_count);
                self.persister
                    .note_private_store_size_proved(read.total_count);
                let reaches_end = read.next_position >= pass_total;
                // Each recipient is fetched on its own, so one that cannot be read
                // holds back only the identities whose sent requests it is for.
                let mut stale_recipients: BTreeMap<Identifier, u64> = BTreeMap::new();
                for sent in &read.sent {
                    let height = stale_recipients.entry(sent.recipient_id).or_default();
                    *height = (*height).max(sent.block_height);
                }
                stale_recipients.retain(|recipient_id, height| {
                    recipients
                        .get(recipient_id)
                        .is_none_or(|proved| proved.proved_at_height < *height)
                });
                let mut unreadable_recipients = BTreeSet::new();
                for (recipient_id, height) in stale_recipients {
                    match self
                        .sdk
                        .fetch_private_contact_request_identities(&BTreeMap::from([(
                            recipient_id,
                            height,
                        )]))
                        .await
                    {
                        Ok(fetched) => recipients.extend(fetched),
                        Err(error) => {
                            tracing::warn!(
                                recipient = %recipient_id,
                                %error,
                                "the recipient of a sent private contact request could not be read; \
                                 its sender's cursor is held"
                            );
                            unreadable_recipients.insert(recipient_id);
                        }
                    }
                }
                let held: BTreeSet<Identifier> = read
                    .sent
                    .iter()
                    .filter(|sent| unreadable_recipients.contains(&sent.recipient_id))
                    .map(|sent| sent.sender_id)
                    .collect();

                // The wallet's records of the page's requests, under the shared
                // keys the signer computes.
                let mut records: Vec<(Identifier, ContactRequest, bool, Option<[u8; 43]>)> =
                    Vec::new();
                // The entry commitment of each sent request's record: a pending
                // request is settled by it once that record is reconciled.
                let mut sent_commitments: Vec<([u8; 32], ContactRequest)> = Vec::new();
                for received in &read.received {
                    let Some(sender) = proved_identities
                        .get(&received.sender_id)
                        .and_then(|proved| proved.identity.as_ref())
                    else {
                        continue;
                    };
                    let sender_key = identity_public_key(sender, received.sender_key_id)?;
                    let shared_secret = crypto
                        .ecdh_shared_secret(
                            &key_path(&received.recipient_id, received.recipient_key_id)?,
                            &sender_key,
                        )
                        .await?;
                    // Accepting replies privately, by hand: no auto-accept.
                    let mut record = private_request_record(
                        received.sender_id,
                        received.recipient_id,
                        received.sender_key_id,
                        received.recipient_key_id,
                        &received.request,
                        &received.commitment,
                        &shared_secret,
                        received.block_time_ms,
                    );
                    record.auto_accept_proof = None;
                    records.push((
                        received.recipient_id,
                        record,
                        true,
                        received.request.shielded_address,
                    ));
                }
                for sent in &read.sent {
                    if unreadable_recipients.contains(&sent.recipient_id) {
                        continue;
                    }
                    // The recipient's key the entry was sealed to, compared as
                    // a curve point: a key may hold the point compressed or
                    // uncompressed, and the sealer reads both. Only the keys an
                    // entry can be sealed to are matched.
                    let recipient_key_id = recipients
                        .get(&sent.recipient_id)
                        .and_then(|proved| proved.identity.as_ref())
                        .and_then(|recipient| {
                            recipient
                                .public_keys()
                                .iter()
                                .find(|(_, key)| {
                                    key.key_type() == KeyType::ECDSA_SECP256K1
                                        && recipient_key_purpose_is_valid(key.purpose())
                                        && PublicKey::from_slice(key.data().as_slice())
                                            .is_ok_and(|point| point == sent.recipient_public_key)
                                })
                                .map(|(key_id, _)| *key_id)
                        });
                    let Some(recipient_key_id) = recipient_key_id else {
                        tracing::warn!(
                            sender = %sent.sender_id,
                            recipient = %sent.recipient_id,
                            position = sent.position,
                            "sent private contact request is sealed to a key its recipient does not \
                             hold; not recorded"
                        );
                        continue;
                    };
                    let shared_secret = crypto
                        .ecdh_shared_secret(
                            &key_path(&sent.sender_id, sent.sender_key_id)?,
                            &sent.recipient_public_key,
                        )
                        .await?;
                    let record = private_request_record(
                        sent.sender_id,
                        sent.recipient_id,
                        sent.sender_key_id,
                        recipient_key_id,
                        &sent.request,
                        &sent.commitment,
                        &shared_secret,
                        sent.block_time_ms,
                    );
                    sent_commitments.push((sent.commitment, record.clone()));
                    records.push((sent.sender_id, record, false, None));
                }
                for rejected in &read.rejected {
                    tracing::debug!(
                        position = rejected.position,
                        reason = ?rejected.reason,
                        "private contact request refused"
                    );
                }
                report.rejected.extend(read.rejected.iter().cloned());

                // Ingest what the page held for each identity, then advance its
                // cursor past the page if that reached disk.
                let mut candidates = Vec::new();
                {
                    // Fenced to this handle's generation: what the pass read
                    // never lands on a wallet re-created under its id.
                    let mut wm = self.wallet_manager.write().await;
                    let (wallet, info) = self.current_wallet_and_info_mut(&mut wm)?;
                    for identity in identities.iter_mut() {
                        let identity_id = identity.identity_id;
                        let Some(managed) =
                            info.identity_manager.managed_identity_mut(&identity_id)
                        else {
                            continue;
                        };
                        if held.contains(&identity_id) && !identity.failed {
                            identity.failed = true;
                            report.unpersisted_identities.push(identity_id);
                        }
                        let mut received = Vec::new();
                        let mut addresses = Vec::new();
                        let mut sent = Vec::new();
                        for (owner, record, is_received, shielded_address) in &records {
                            if *owner != identity_id {
                                continue;
                            }
                            if *is_received {
                                addresses.push((record.clone(), *shielded_address));
                                received.push(record.clone());
                            } else {
                                // Our receiving account for the contact is
                                // scanned from the wallet's birth.
                                managed.note_sent_request_core_height(record.recipient_id, 0);
                                sent.push(record.clone());
                            }
                        }
                        let mut rotated = Vec::new();
                        let mut ingested = Vec::new();
                        let received_ok = ingest_received_requests(
                            managed,
                            &self.persister,
                            identity_id,
                            newest_received_per_sender(received),
                            &mut rotated,
                            &mut ingested,
                        );
                        let sent_ok = ingest_sent_requests(
                            managed,
                            &self.persister,
                            identity_id,
                            newest_sent_per_recipient(sent),
                            &mut ingested,
                        );
                        report.requests.extend(ingested);
                        // The address of the request tracked from each contact,
                        // once ingest decided which that is.
                        for (record, shielded_address) in &addresses {
                            managed.note_private_shielded_address(record, *shielded_address);
                        }
                        // The addresses are stored before the read position
                        // that covers the entries they came from.
                        let mut stored = received_ok && sent_ok;
                        if stored && persists_scan_state && !addresses.is_empty() {
                            let addresses_changeset =
                                shielded_address_changeset(managed, identity_id, &addresses);
                            if let Err(error) = self.persister.store(addresses_changeset.into()) {
                                tracing::error!(
                                    owner = %identity_id, %error,
                                    "private contacts' shielded addresses not stored; leaving \
                                     the private cursor for retry"
                                );
                                stored = false;
                            }
                        }
                        if stored {
                            let unresolved = managed.dashpay().private_payments_unresolved();
                            // A pending private request is settled once its
                            // entry's record is reconciled: the request tracked
                            // to the recipient is that record, carries its
                            // account reference (another copy of it), or is
                            // newer. An entry whose record was not built, its
                            // recipient unreadable, settles nothing.
                            #[cfg(feature = "shielded")]
                            let mut read_back: Vec<[u8; 32]> = Vec::new();
                            for (commitment, record) in sent_commitments
                                .iter()
                                .filter(|(_, record)| record.sender_id == identity_id)
                            {
                                let reconciled = managed
                                    .dashpay()
                                    .outgoing_request(&record.recipient_id)
                                    .is_some_and(|tracked| {
                                        tracked.account_reference == record.account_reference
                                            || predates(record, tracked)
                                    });
                                if reconciled {
                                    managed.settle_private_reply(&record.recipient_id, commitment);
                                    #[cfg(feature = "shielded")]
                                    read_back.push(*commitment);
                                }
                            }
                            let before = managed.dashpay().private_contact_requests_position();
                            identity.advance(managed, read.next_position);
                            // Read with its keys, from its own cursor: the
                            // height its read rests on rises. Not by a page of
                            // a pass whose keys changed under it, or whose
                            // cursor was rewound under it, which counts for
                            // nothing: the rewind kept the height the read
                            // rested on as the floor a read since must reach
                            // (`ManagedIdentity::rewind_private_store_read`),
                            // and such a page would pass it.
                            if !identity.failed && !identity.rewound {
                                managed.note_private_store_page_read(heights.max);
                            }
                            let after = managed.dashpay().private_contact_requests_position();
                            // Stored once it moved, once the last private
                            // payment it held settled, or once its marker
                            // differs from the one last stored.
                            if persists_scan_state
                                && (after != before
                                    || managed.dashpay().private_payments_unresolved()
                                        != unresolved
                                    || private_marker_stale(&self.persister, identity_id, managed))
                            {
                                store_private_position(
                                    &self.persister,
                                    identity_id,
                                    managed.private_contact_requests_position_record(),
                                );
                            }
                            // The shielded store's journal records of the entries
                            // read back are discharged once what records them is
                            // durable: a record lost with them would leave the
                            // pair unheld while no request of it is recorded.
                            #[cfg(feature = "shielded")]
                            if !read_back.is_empty() {
                                self.persister.note_read_back_once_durable(read_back);
                            }
                        } else if !identity.failed {
                            identity.failed = true;
                            report.unpersisted_identities.push(identity_id);
                        }
                        // Read to the store's end with nothing held back this
                        // pass: every entry was ingested for this identity.
                        // Not once its cursor was rewound under the pass (a
                        // sender unignored): the entries before it were read
                        // with the sender ignored, and the next pass reads
                        // them again.
                        if reaches_end
                            && !identity.failed
                            && !identity.rewound
                            && identity.keys_current(managed)
                            && managed.note_private_contact_requests_read(heights.min)
                        {
                            report.read_to_end.push(identity_id);
                        }
                        tear_down_stale_external_accounts(wallet, info, &identity_id, rotated);
                        candidates.push((
                            identity_id,
                            Self::collect_account_build_candidates(info, &identity_id),
                        ));
                    }
                }
                for (identity_id, identity_candidates) in candidates {
                    for candidate in identity_candidates {
                        self.build_contact_accounts(&identity_id, candidate).await;
                    }
                }

                report.next_position = read.next_position;
                if reaches_end {
                    // A pass whose ingest did not reach disk for an identity is
                    // not complete: that identity reads its entries again.
                    report.complete = report.unpersisted_identities.is_empty();
                    reached_end = true;
                    break;
                }
            }
            if let Some(error) = failure {
                return Err(error.into());
            }
            if reached_end {
                break;
            }
        }
        Ok(report)
    }

    /// Restore, after a restart, the pending private requests whose payment
    /// is unconfirmed: `entries` are those of the signed transitions the
    /// shielded store keeps for unconfirmed spends to DashPay's
    /// `privateContactRequest` store
    /// (`PlatformWallet::restore_pending_private_contact_requests` reads
    /// them). Each opens with the keys of the wallet's identities, and every
    /// one an identity sent reserves its recipient again under the entry's
    /// commitment, so no second request to it is sent, privately or
    /// publicly, until a private sync reads the entry back and settles it.
    /// A recipient already reserved keeps its reservation, which gets the
    /// entry's commitment only when it has none yet. Returns the (sender,
    /// recipient) pairs restored.
    ///
    /// An entry is discharged once its own request or a superseding one is
    /// recorded: it is left alone when the request the sender tracks to its
    /// recipient has the entry's account reference, or a later version. So an
    /// unconfirmed rotation is restored over the request it rotates, and an
    /// entry read back while its spend still waits for confirmation is not.
    ///
    /// An entry whose request does not decode is left alone: no sync could
    /// record it, so its reservation would never settle. A record saved with
    /// the request it pays for is restored without this call when the wallet
    /// binds to its shielded coordinator
    /// (`PlatformWallet::restore_private_contact_payments`); this call stays
    /// for records saved before that.
    pub async fn restore_pending_private_contact_requests<C>(
        &self,
        entries: &[BinaryData],
        crypto: &C,
    ) -> Result<Vec<(Identifier, Identifier)>, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        self.restore_private_reservations(entries, crypto, None)
            .await
    }

    /// Restore, after a restart or a bind, the reservations of the private
    /// contact request payments the shielded store's private payment journal
    /// keeps for this wallet, `payments` being each record's (sender,
    /// recipient, account reference, the entry's commitment), and release the
    /// holds a load set on the wallet's identities, all under one wallet
    /// lock: an identity added in between is either restored and released or
    /// neither. Nothing is opened, so no keys are needed.
    ///
    /// A payment whose request the sender's tracked request to that recipient
    /// records or supersedes is resolved and left alone, as
    /// [`Self::restore_pending_private_contact_requests`] leaves it. One
    /// whose sender the wallet does not manage holds its pair for the sends
    /// of an identity added later, until its record is discharged
    /// (`WalletPersister::private_pair_journaled`).
    ///
    /// An identity loaded marking a private payment that may be unresolved
    /// is released when the journal is authoritative (`journal_authoritative`:
    /// open before this bind, so it keeps every payment the wallet made since)
    /// or holds a restored reservation now. Otherwise the journal cannot
    /// account for its payment, the store being new or replaced: it stays
    /// held, and the restoration fails with
    /// [`PlatformWalletError::ShieldedRecoveryCorrupted`]. Returns the
    /// (sender, recipient) pairs restored.
    #[cfg(all(test, feature = "shielded"))]
    pub(crate) async fn restore_private_payments(
        &self,
        payments: &[JournaledPrivatePayment],
        journal_authoritative: bool,
    ) -> Result<Vec<(Identifier, Identifier)>, PlatformWalletError> {
        restore_journaled_private_payments(
            &self.wallet_manager,
            &self.generation,
            &self.persister,
            self.wallet_id,
            payments,
            journal_authoritative,
        )
        .await
        .map(|(restored, _)| restored)
    }

    /// Whether an earlier private payment from `sender` to `recipient` that
    /// the shielded store's journal keeps, `journaled` being each one's
    /// (account reference, entry commitment), may still execute, neither its
    /// request nor a later one being recorded: then the recipient stays
    /// reserved for that entry instead of the one about to be paid, which
    /// must not be.
    #[cfg(feature = "shielded")]
    pub(crate) async fn hold_for_journaled_private_payment(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        journaled: &[(u32, [u8; 32])],
    ) -> Result<bool, PlatformWalletError> {
        if journaled.is_empty() {
            return Ok(false);
        }
        let payments: Vec<JournaledPrivatePayment> = journaled
            .iter()
            .map(|&(account_reference, commitment)| {
                (*sender, *recipient, account_reference, commitment, None)
            })
            .collect();
        let mut wm = self.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
        if info.identity_manager.managed_identity(sender).is_none() {
            return Err(PlatformWalletError::IdentityNotFound(*sender));
        }
        let reserved = reserve_unresolved_private_payments(
            info,
            &self.generation,
            self.wallet_id,
            &self.persister,
            &payments,
            Some((*sender, *recipient)),
        )?;
        Ok(!reserved.restored.is_empty())
    }

    /// Whether a request from `sender` to `recipient` among `entries`, paid
    /// for before a restart and unconfirmed, may still execute, neither it nor
    /// a later request being recorded (a rotation over the tracked request
    /// counts): then the recipient stays reserved for that entry instead of
    /// the one about to be paid, which must not be. The other entries are
    /// restored as [`Self::restore_pending_private_contact_requests`] restores
    /// them.
    #[cfg(test)]
    pub(crate) async fn hold_for_restored_private_contact_request<C>(
        &self,
        entries: &[BinaryData],
        crypto: &C,
        sender: &Identifier,
        recipient: &Identifier,
    ) -> Result<bool, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        let pair = (*sender, *recipient);
        Ok(self
            .restore_private_reservations(entries, crypto, Some(pair))
            .await?
            .contains(&pair))
    }

    /// Open `entries` as one page of the store and reserve the recipient of
    /// each the wallet's identities sent whose request is neither recorded
    /// nor superseded yet; the pair `paying` is retargeted to its restored
    /// entry instead. Reserved through [`reserve_unresolved_private_payments`],
    /// as a journal restoration reserves: fenced to this handle's wallet
    /// generation, and leaving alone an entry whose payment's journal record
    /// was discharged in this session, though the discharge came while the
    /// entries were opened (checked under the wallet lock).
    async fn restore_private_reservations<C>(
        &self,
        entries: &[BinaryData],
        crypto: &C,
        paying: Option<(Identifier, Identifier)>,
    ) -> Result<Vec<(Identifier, Identifier)>, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let (_, paths) = self.private_scan_identities().await?;
        if paths.senders.is_empty() {
            return Ok(Vec::new());
        }
        let contract = dashpay_contract()?;
        let document_type = contract
            .document_type_for_name(PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME)
            .map_err(|error| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "the bundled DashPay has no {PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME} type: \
                     {error}"
                ))
            })?;
        let page = PrivateDocumentEntries {
            chunk_power: None,
            entries: entries
                .iter()
                .zip(0u64..)
                .map(|(data, position)| PrivateDocumentEntry {
                    position,
                    block_height: 0,
                    block_time_ms: 0,
                    data: data.to_vec(),
                })
                .collect(),
            total_count: entries.len() as u64,
        };
        let scan = crypto
            .scan_private_document_page(
                &paths,
                contract.id(),
                PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                0,
                &page,
            )
            .await?;

        let mut payments: Vec<JournaledPrivatePayment> = Vec::new();
        for sent in scan.sent {
            let sender = sent.sender_identity_id;
            // The wallet's own entries name the identity that sealed them.
            if Identifier::from(*sent.entry.sender_identity_id()) != sender {
                continue;
            }
            let recipient = Identifier::from(*sent.entry.recipient_identity_id());
            let request = decode_private_document_payload(
                document_type,
                sent.entry.payload(),
                self.sdk.version(),
            )
            .map_err(|error| error.to_string())
            .and_then(|properties| {
                PrivateContactRequest::from_properties(properties)
                    .map_err(|error| error.to_string())
            });
            let request = match request {
                Ok(request) => request,
                Err(error) => {
                    tracing::warn!(
                        sender = %sender,
                        recipient = %recipient,
                        %error,
                        "an unconfirmed private contact request does not decode; not restored"
                    );
                    continue;
                }
            };
            payments.push((
                sender,
                recipient,
                request.account_reference,
                *sent.entry.commitment(),
                None,
            ));
        }
        let mut wm = self.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
        // A sender the wallet does not manage is not held here: the journal
        // restoration holds those.
        let reserved = reserve_unresolved_private_payments(
            info,
            &self.generation,
            self.wallet_id,
            &self.persister,
            &payments,
            paying,
        )?;
        Ok(reserved.restored)
    }
}

#[cfg(test)]
mod tests {
    use key_wallet::bip32::ChildIndex;
    /// `result` with its error read through the payment-class wrappers: a
    /// paid request not read back is `PrivateContactRequestPending` under
    /// `PaymentAlreadyDispatched`, a request another one blocks is its
    /// refusal under `RefusedBeforeDispatch`.
    fn source_of<T>(result: &Result<T, PlatformWalletError>) -> Result<&T, &PlatformWalletError> {
        result
            .as_ref()
            .map_err(PlatformWalletError::dispatched_source)
    }

    use super::super::contact_info::contact_info_docs_query;
    use super::super::contact_requests::sent_contact_request_query;
    use super::super::contact_requests::ChannelFaultRequest;
    use super::super::contact_shielded_address::test_hooks::give_every_contact;
    use super::*;
    use crate::changeset::{
        ClientStartState, ClientWalletStartState, IdentityManagerStartState,
        PersistenceCapabilities, PersistenceError, PersistenceErrorKind, PlatformWalletChangeSet,
        PlatformWalletPersistence,
    };
    use crate::events::{EventHandler, PlatformEventHandler};
    use crate::wallet::identity::network::contacts::RegisterExternalError;
    #[cfg(feature = "shielded")]
    use crate::wallet::identity::network::derive_ecdsa_identity_auth_keypair_from_master;
    use crate::wallet::identity::network::identity_auth_derivation_path_for_type;
    use crate::wallet::identity::network::SeedCryptoProvider;
    #[cfg(feature = "shielded")]
    use crate::wallet::identity::network::MASTER_KEY_INDEX;
    #[cfg(feature = "shielded")]
    use crate::wallet::persister::NotDurable;
    use crate::wallet::platform_wallet::{PlatformWallet, WalletId};
    #[cfg(feature = "shielded")]
    use crate::wallet::shielded::coordinator::{
        heightless_tree_bounds, private_payment_journal_snapshot, HeightlessAnchorEvidence,
        PrunedAnchorEvidence,
    };
    #[cfg(feature = "shielded")]
    use crate::wallet::shielded::operations::{
        arm_redrive_before_broadcast, pay_private_document_with_outcome, TestBroadcastOutcome,
    };
    #[cfg(feature = "shielded")]
    use crate::wallet::shielded::{
        shielded_identity_account_index, FileBackedShieldedStore, NetworkShieldedCoordinator,
        OrchardKeySet, PrivateContactPayment, PrivatePaymentRecord, ShieldedNote, ShieldedStore,
        SubwalletId,
    };
    use crate::KeyExchangeKeySlot;
    use crate::PlatformWalletManager;
    use dash_sdk::error::ContextProviderError;
    use dash_sdk::platform::key_exchange::KEY_EXCHANGE_DOCUMENT_TYPE_NAME;
    use dash_sdk::platform::private_document_entries::{
        PrivateDocumentEntriesQuery, PrivateDocumentEntry,
    };
    use dash_sdk::platform::private_document_scan::PrivateDocumentScan;
    use dash_sdk::platform::ContextProvider;
    use dpp::address_funds::AddressWitness;
    use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
    use dpp::data_contract::{DataContract, TokenConfiguration};
    use dpp::document::{Document, DocumentV0};
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{IdentityPublicKey, SecurityLevel};
    use dpp::platform_value::Value;
    use dpp::state_transition::batch_transition::BatchTransition;
    use dpp::state_transition::StateTransition;
    use dpp::version::PlatformVersion;
    use dpp::ProtocolError;
    use key_wallet::account::account_collection::DashpayAccountKey;
    use key_wallet::bip32::DerivationPath;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;
    use platform_encryption::{
        account_reference_version, decrypt_account_label, decrypt_extended_public_key,
    };
    use secp256k1::SecretKey;
    #[cfg(feature = "shielded")]
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;
    use std::time::Duration;
    #[cfg(feature = "shielded")]
    use tokio_util::sync::CancellationToken;

    const ALICE_PHRASE: &str = "abandon abandon abandon abandon abandon abandon abandon abandon \
                                abandon abandon abandon about";
    const BOB_PHRASE: &str =
        "legal winner thank year wave sausage worth useful legal winner thank yellow";
    const ALICE: [u8; 32] = [0xA1; 32];
    const BOB: [u8; 32] = [0xB1; 32];
    const CAROL_PHRASE: &str =
        "letter advice cage absurd amount doctor acoustic avoid letter advice cage above";
    const CAROL: [u8; 32] = [0xC2; 32];
    /// The time of the block that appends the test entries.
    const BLOCK_TIME_MS: u64 = 1_700_000_000_000;
    /// The key ids of each test identity's signing key and DashPay keys.
    const SIGNING_KEY_ID: KeyID = 0;
    const ENCRYPTION_KEY_ID: KeyID = 1;
    const DECRYPTION_KEY_ID: KeyID = 2;
    /// The identity's `ML_KEM_768_ECDH_P384` decryption key, bound to the `keyExchange`
    /// document type, which a key exchange is written to.
    const KEY_EXCHANGE_KEY_ID: KeyID = 4;

    #[derive(Default)]
    /// A backend that keeps nothing, declaring that it keeps the private
    /// contact request scan state and commits each store inline, so private
    /// payments, which need their recovery marker kept, run over it. The tests
    /// using it never reload what it kept.
    struct NoPersistence;

    impl PlatformWalletPersistence for NoPersistence {
        fn persistence_capabilities(&self) -> PersistenceCapabilities {
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART
        }

        fn store_commits_inline(&self) -> bool {
            true
        }

        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    struct NoopEventHandler;
    impl EventHandler for NoopEventHandler {}
    impl PlatformEventHandler for NoopEventHandler {}

    /// A context provider holding the bundled DashPay contract.
    struct DashpayContractProvider(Arc<DataContract>, Option<Arc<DataContract>>);

    impl ContextProvider for DashpayContractProvider {
        fn get_data_contract(
            &self,
            id: &Identifier,
            _platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok([Some(&self.0), self.1.as_ref()]
                .into_iter()
                .flatten()
                .find(|contract| contract.id() == *id)
                .map(Arc::clone))
        }

        fn get_token_configuration(
            &self,
            _token_id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            Err(ContextProviderError::Config(
                "no quorum keys in this test".into(),
            ))
        }

        fn get_platform_activation_height(&self) -> Result<u32, ContextProviderError> {
            Ok(1)
        }
    }

    fn seed(phrase: &str) -> [u8; 64] {
        *Mnemonic::from_phrase(phrase)
            .expect("test mnemonic")
            .to_seed("")
    }

    /// The secret key `key_id` of identity index 0 of `phrase`'s seed.
    fn identity_secret_key(phrase: &str, key_id: KeyID) -> SecretKey {
        let wallet = key_wallet::wallet::Wallet::from_seed_bytes(
            seed(phrase),
            Network::Testnet,
            WalletAccountCreationOptions::None,
        )
        .expect("test wallet");
        let path = identity_auth_derivation_path_for_type(
            Network::Testnet,
            KeyDerivationType::ECDSA,
            0,
            key_id,
        )
        .expect("identity key path");
        let xprv = wallet
            .derive_extended_private_key(&path)
            .expect("identity key");
        SecretKey::from_secret_bytes(*xprv.private_key.to_bytes()).expect("secret key")
    }

    /// The `ML_KEM_768_ECDH_P384` public key the seed of `phrase` derives for key
    /// `key_id` of identity index 0, in the hardened tree.
    fn ml_kem_public_key(phrase: &str, key_id: KeyID) -> Vec<u8> {
        use dpp::identity::identity_public_key::hardened_derivation::derive_seed_tree_identity_private_key;
        use dpp::util::ml_kem_768_ecdh_p384;

        let private_key = derive_seed_tree_identity_private_key(
            &seed(phrase),
            Network::Testnet,
            KeyType::ML_KEM_768_ECDH_P384,
            0,
            key_id,
        )
        .expect("the ML-KEM key derives");
        let private_key: &[u8; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE] = private_key
            .as_slice()
            .try_into()
            .expect("an ML-KEM private key");
        ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(private_key)
            .expect("the encapsulation key")
            .to_vec()
    }

    /// The identity `id` whose keys are those of identity index 0 of
    /// `phrase`'s seed: its HIGH signing key 0, encryption key 1,
    /// decryption key 2 and `ML_KEM_768_ECDH_P384` decryption key 4, bound to
    /// the key exchange contract's `keyExchange` document type.
    fn identity(phrase: &str, id: [u8; 32]) -> Identity {
        let key = |key_id: KeyID, purpose: Purpose, security_level: SecurityLevel| {
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id: key_id,
                purpose,
                security_level,
                contract_bounds: None,
                key_type: KeyType::ECDSA_SECP256K1,
                read_only: false,
                data: BinaryData::new(
                    PublicKey::from_secret_key(&identity_secret_key(phrase, key_id))
                        .serialize()
                        .to_vec(),
                ),
                disabled_at: None,
            })
        };
        let keys = [
            key(SIGNING_KEY_ID, Purpose::AUTHENTICATION, SecurityLevel::HIGH),
            key(
                ENCRYPTION_KEY_ID,
                Purpose::ENCRYPTION,
                SecurityLevel::MEDIUM,
            ),
            key(
                DECRYPTION_KEY_ID,
                Purpose::DECRYPTION,
                SecurityLevel::MEDIUM,
            ),
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id: KEY_EXCHANGE_KEY_ID,
                purpose: Purpose::DECRYPTION,
                security_level: SecurityLevel::MEDIUM,
                contract_bounds: Some(
                    dpp::identity::contract_bounds::ContractBounds::SingleContractDocumentType {
                        id: dpp::data_contracts::SystemDataContract::KeyExchange.id(),
                        document_type_name: KEY_EXCHANGE_DOCUMENT_TYPE_NAME.to_string(),
                    },
                ),
                key_type: KeyType::ML_KEM_768_ECDH_P384,
                read_only: false,
                data: BinaryData::new(ml_kem_public_key(phrase, KEY_EXCHANGE_KEY_ID)),
                disabled_at: None,
            }),
        ];
        Identity::V0(IdentityV0 {
            id: Identifier::from(id),
            public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
            balance: 0,
            revision: 0,
        })
    }

    /// The signer holding `identity`'s signing key, as a host's signer holds
    /// the keys it signs transitions with.
    fn signer(phrase: &str, identity: &Identity) -> simple_signer::signer::SimpleSigner {
        let mut signer = simple_signer::signer::SimpleSigner::default();
        signer.add_identity_public_key(
            identity
                .get_public_key_by_id(SIGNING_KEY_ID)
                .expect("the signing key")
                .clone(),
            identity_secret_key(phrase, SIGNING_KEY_ID).to_secret_bytes(),
        );
        signer
    }

    /// A backend recording every changeset stored, attesting `capabilities`.
    #[derive(Default)]
    struct RecordingPersistence {
        capabilities: PersistenceCapabilities,
        stored: Mutex<Vec<PlatformWalletChangeSet>>,
        /// While set, a store carrying a private read position record fails
        /// and keeps nothing.
        positions_fail: AtomicBool,
        /// While set, a flush fails, transiently: the backend keeps what it
        /// buffered.
        flush_fails: AtomicBool,
        /// While set, a flush fails fatally: the backend drops what it
        /// buffered.
        flush_fails_fatally: AtomicBool,
        /// While set, a store carrying an account registration fails and
        /// keeps nothing.
        accounts_fail: AtomicBool,
        /// Once set, the next flush is overtaken: before it writes, a flush
        /// through this persister fails fatally, as one from another thread
        /// would, dropping what was buffered; the overtaken flush then
        /// succeeds over nothing.
        overtaken_by: Mutex<Option<WalletPersister>>,
    }

    impl RecordingPersistence {
        fn attesting(capabilities: PersistenceCapabilities) -> Arc<Self> {
            Arc::new(Self {
                capabilities,
                stored: Mutex::new(Vec::new()),
                positions_fail: AtomicBool::new(false),
                flush_fails: AtomicBool::new(false),
                flush_fails_fatally: AtomicBool::new(false),
                accounts_fail: AtomicBool::new(false),
                overtaken_by: Mutex::new(None),
            })
        }

        /// The contact changesets stored, in order.
        fn contacts(&self) -> Vec<ContactChangeSet> {
            self.stored
                .lock()
                .expect("stored")
                .iter()
                .filter_map(|changeset| changeset.contacts.clone())
                .collect()
        }
    }

    impl PlatformWalletPersistence for RecordingPersistence {
        fn store(
            &self,
            _wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            if self.positions_fail.load(Ordering::SeqCst)
                && changeset
                    .contacts
                    .as_ref()
                    .is_some_and(|contacts| !contacts.private_contact_requests_positions.is_empty())
            {
                return Err(PersistenceError::backend("the disk is full"));
            }
            if self.accounts_fail.load(Ordering::SeqCst)
                && !changeset.account_registrations.is_empty()
            {
                return Err(PersistenceError::backend("the disk is full"));
            }
            self.stored.lock().expect("stored").push(changeset);
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            // Taken in its own statement: the flush below comes back here.
            let overtaking = self.overtaken_by.lock().expect("overtaken").take();
            if let Some(persister) = overtaking {
                self.flush_fails_fatally.store(true, Ordering::SeqCst);
                let overtook = persister.flush();
                self.flush_fails_fatally.store(false, Ordering::SeqCst);
                assert!(overtook.is_err_and(|error| !error.is_transient()));
                return Ok(());
            }
            if self.flush_fails.load(Ordering::SeqCst) {
                return Err(PersistenceError::backend_with_kind(
                    PersistenceErrorKind::Transient,
                    "the disk is busy",
                ));
            }
            if self.flush_fails_fatally.load(Ordering::SeqCst) {
                return Err(PersistenceError::backend("the database is corrupt"));
            }
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }

        fn persistence_capabilities(&self) -> PersistenceCapabilities {
            self.capabilities
        }
    }

    /// A wallet of `phrase` holding `own` at identity index 0, on a mock SDK that
    /// answers identity fetches with `known` and page 0 of DashPay's private
    /// contact request store with `entries`.
    async fn wallet(
        phrase: &str,
        own: &Identity,
        known: &[&Identity],
        entries: Vec<Vec<u8>>,
    ) -> (PlatformWalletManager<NoPersistence>, Arc<PlatformWallet>) {
        wallet_on(Arc::new(NoPersistence), phrase, own, known, entries).await
    }

    /// The last protocol version whose DashPay takes a new `contactRequest` document. From
    /// 16 the type is closed to new documents and the SDK refuses to build one, so what is
    /// tested of sending a public contact request is tested here.
    fn classical() -> &'static PlatformVersion {
        PlatformVersion::get(15).expect("protocol version 15")
    }

    /// [`wallet`] on a network at [`classical`].
    async fn classical_wallet(
        phrase: &str,
        own: &Identity,
        known: &[&Identity],
        entries: Vec<Vec<u8>>,
    ) -> (PlatformWalletManager<NoPersistence>, Arc<PlatformWallet>) {
        classical_wallet_on(Arc::new(NoPersistence), phrase, own, known, entries).await
    }

    /// [`wallet_on`] on a network at [`classical`].
    async fn classical_wallet_on<P: PlatformWalletPersistence + 'static>(
        persistence: Arc<P>,
        phrase: &str,
        own: &Identity,
        known: &[&Identity],
        entries: Vec<Vec<u8>>,
    ) -> (PlatformWalletManager<P>, Arc<PlatformWallet>) {
        wallet_at(persistence, phrase, own, known, entries, classical(), None).await
    }

    /// [`wallet`] on the backend `persistence`.
    async fn wallet_on<P: PlatformWalletPersistence + 'static>(
        persistence: Arc<P>,
        phrase: &str,
        own: &Identity,
        known: &[&Identity],
        entries: Vec<Vec<u8>>,
    ) -> (PlatformWalletManager<P>, Arc<PlatformWallet>) {
        wallet_at(
            persistence,
            phrase,
            own,
            known,
            entries,
            PlatformVersion::latest(),
            None,
        )
        .await
    }

    /// [`wallet_on`], with its SDK pinned to `platform_version` and holding
    /// DashPay as that version bundles it, which a DashPay fetch also
    /// answers; `verified_network` is the network's version a verified
    /// answer showed, when one did.
    async fn wallet_at<P: PlatformWalletPersistence + 'static>(
        persistence: Arc<P>,
        phrase: &str,
        own: &Identity,
        known: &[&Identity],
        entries: Vec<Vec<u8>>,
        platform_version: &'static PlatformVersion,
        verified_network: Option<u32>,
    ) -> (PlatformWalletManager<P>, Arc<PlatformWallet>) {
        let sdk = dashpay_sdk(known, entries, platform_version, verified_network).await;
        let manager =
            PlatformWalletManager::new(Arc::new(sdk), persistence, Arc::new(NoopEventHandler));
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed(phrase),
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("wallet");
        {
            let iw = wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&wallet.wallet_id())
                .expect("wallet info");
            info.identity_manager
                .add_identity(own.clone(), 0, wallet.wallet_id(), &iw.persister)
                .expect("own identity");
        }
        // As a host that configured an empty shielded store before creating
        // the wallet: a wallet published with none, its persister keeping the
        // private scan state, is otherwise held until one is. The tests of
        // that hold build their wallets without this.
        #[cfg(feature = "shielded")]
        wallet.persister().private_payments_restored();
        (manager, wallet)
    }

    /// The key exchange contract as `platform_version` bundles it, from protocol
    /// version 16.
    fn key_exchange_contract(platform_version: &PlatformVersion) -> Option<Arc<DataContract>> {
        (platform_version.protocol_version
            >= dpp::version::feature_initial_protocol_versions::KEY_EXCHANGE_CONTRACT_INITIAL_PROTOCOL_VERSION)
            .then(|| {
                Arc::new(
                    dpp::system_data_contracts::load_system_data_contract(
                        dpp::data_contracts::SystemDataContract::KeyExchange,
                        platform_version,
                    )
                    .expect("the bundled key exchange contract"),
                )
            })
    }

    /// The phrase of the seed a test identity's keys come from.
    fn phrase_of(identity: &Identity) -> &'static str {
        match identity.id().to_buffer() {
            ALICE => ALICE_PHRASE,
            BOB => BOB_PHRASE,
            CAROL => CAROL_PHRASE,
            other => panic!("no test phrase for identity {other:?}"),
        }
    }

    /// The key exchange `writer` wrote to `other`, as the network holds it, and its secret:
    /// encapsulated to `other`'s key 4 and sealed with the recovery key `writer`'s seed
    /// gives for the pair. `None` when `other` holds no key an exchange is written to. The
    /// same two identities always give the same exchange.
    async fn stored_key_exchange(
        contract: &DataContract,
        writer: &Identity,
        other: &Identity,
    ) -> Option<(Document, zeroize::Zeroizing<[u8; 32]>)> {
        use crate::wallet::identity::network::contact_requests::sender_recovery_derivation_path;
        use dash_sdk::platform::key_exchange::{new_key_exchange, SenderRecovery};
        use dpp::dashcore::key::rand::{rngs::StdRng, SeedableRng};
        use dpp::document::DocumentV0Setters;

        let recovery_key = SeedCryptoProvider::from_seed(seed(phrase_of(writer)), Network::Testnet)
            .key_exchange_sender_recovery_key(
                &sender_recovery_derivation_path(Network::Testnet, 0).expect("the recovery path"),
                &writer.id(),
                &other.id(),
            )
            .await
            .expect("the recovery key");
        let mut built = new_key_exchange(
            contract
                .document_type_for_name(KEY_EXCHANGE_DOCUMENT_TYPE_NAME)
                .expect("keyExchange"),
            writer.id(),
            other,
            KEY_EXCHANGE_KEY_ID,
            &SenderRecovery::Key(recovery_key),
            // Its randomness, and so its id, is the pair's own.
            &mut StdRng::from_seed(other.id().to_buffer()),
        )
        .ok()?;
        built.document.set_created_at(Some(BLOCK_TIME_MS));
        Some((built.document, built.shared_secret))
    }

    /// Have `sdk` answer the read of the key exchanges `owner` wrote to `to` with
    /// `documents`, in place of whatever it answered before.
    async fn expect_key_exchanges_from_to(
        sdk: &mut dash_sdk::Sdk,
        contract: &Arc<DataContract>,
        owner: &Identity,
        to: &Identity,
        documents: Vec<Document>,
    ) {
        use dash_sdk::platform::key_exchange::key_exchanges_from_to_query;
        use dash_sdk::query_types::Documents;
        use dpp::document::DocumentV0Getters;

        let query = key_exchanges_from_to_query(Arc::clone(contract), owner.id(), to.id())
            .expect("the key exchange query");
        sdk.mock()
            .remove_fetch_expectation::<Document, _>(query.clone())
            .await;
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(
                query,
                Some(
                    documents
                        .into_iter()
                        .map(|document| (document.id(), Some(document)))
                        .collect(),
                ),
            )
            .await
            .expect("the key exchange read");
    }

    /// Have `sdk` hold one key exchange between every two of `known`, as a network holds
    /// the one the first of the two to send wrote: written by the earlier of the pair in
    /// `known` to the later, or the other way round when the later holds no key for one,
    /// and none when neither does. It answers the read of the exchanges of a pair in each
    /// direction, and the read of an exchange by its id.
    async fn expect_stored_key_exchanges(
        sdk: &mut dash_sdk::Sdk,
        contract: &Arc<DataContract>,
        known: &[&Identity],
    ) {
        use dash_sdk::platform::key_exchange::key_exchange_query;
        use dpp::document::DocumentV0Getters;

        for (position, one) in known.iter().enumerate() {
            for other in &known[position + 1..] {
                if one.id() == other.id() {
                    continue;
                }
                let forward = stored_key_exchange(contract, one, other).await;
                let backward = match forward {
                    Some(_) => None,
                    None => stored_key_exchange(contract, other, one).await,
                };
                for document in [&forward, &backward].into_iter().flatten() {
                    // `known` may name an identity twice: the read is staged once.
                    sdk.mock()
                        .remove_fetch_expectation::<Document, _>(
                            key_exchange_query(Arc::clone(contract), document.0.id())
                                .expect("the key exchange query"),
                        )
                        .await;
                    sdk.mock()
                        .expect_fetch(
                            key_exchange_query(Arc::clone(contract), document.0.id())
                                .expect("the key exchange query"),
                            Some(document.0.clone()),
                        )
                        .await
                        .expect("the key exchange by id");
                }
                let documents =
                    |stored: Option<(Document, _)>| stored.map(|(document, _)| document);
                expect_key_exchanges_from_to(
                    sdk,
                    contract,
                    one,
                    other,
                    documents(forward).into_iter().collect(),
                )
                .await;
                expect_key_exchanges_from_to(
                    sdk,
                    contract,
                    other,
                    one,
                    documents(backward).into_iter().collect(),
                )
                .await;
            }
        }
    }

    /// The mock SDK of [`wallet_at`]: pinned to `platform_version`, holding
    /// DashPay as that version bundles it, and from protocol version 16 the key
    /// exchange contract and one key exchange between every two of `known`,
    /// answering fetches of `known` and of the private store's first page,
    /// holding `entries`.
    async fn dashpay_sdk(
        known: &[&Identity],
        entries: Vec<Vec<u8>>,
        platform_version: &'static PlatformVersion,
        verified_network: Option<u32>,
    ) -> dash_sdk::Sdk {
        let contract = Arc::new(
            dpp::system_data_contracts::load_system_data_contract(
                dpp::data_contracts::SystemDataContract::Dashpay,
                platform_version,
            )
            .expect("bundled DashPay"),
        );
        let key_exchange_contract = key_exchange_contract(platform_version);
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(platform_version)
            .with_context_provider(DashpayContractProvider(
                Arc::clone(&contract),
                key_exchange_contract.clone(),
            ))
            .build()
            .expect("mock sdk");
        if let Some(key_exchange_contract) = &key_exchange_contract {
            expect_stored_key_exchanges(&mut sdk, key_exchange_contract, known).await;
        }
        if let Some(verified) = verified_network {
            sdk.mock_verified_protocol_version(verified)
                .expect("a mock SDK");
        }
        sdk.mock()
            .expect_fetch(contract.id(), Some((*contract).clone()))
            .await
            .expect("DashPay expectation");
        for identity in known {
            sdk.mock()
                .expect_fetch(identity.id(), Some((*identity).clone()))
                .await
                .expect("identity expectation");
        }
        // The mock proves identities at height 0, which an entry's identities
        // must be proved at or after: every entry is at height 0.
        expect_store_from(&mut sdk, 0, entries).await;
        sdk
    }

    /// A backend handing back, on every load, a wallet as [`snapshot`] or
    /// [`scan_state_snapshot`] took it: the relaunch of a wallet from an
    /// earlier process, with the viewing key its shielded account 0 bound
    /// with, when it bound one. It keeps what the relaunched wallet stores.
    struct SnapshotPersistence {
        wallet: key_wallet::Wallet,
        core: key_wallet::wallet::ManagedWalletInfo,
        identities: BTreeMap<u32, ManagedIdentity>,
        capabilities: PersistenceCapabilities,
        #[cfg(feature = "shielded")]
        viewing_key: Option<[u8; 96]>,
        stored: Mutex<Vec<PlatformWalletChangeSet>>,
        retained: BTreeMap<WalletId, BTreeMap<Identifier, PrivateContactRequestsPosition>>,
    }

    impl SnapshotPersistence {
        /// Whether the last position record stored for `owner` marks a private
        /// payment that may be unresolved, if one was stored.
        #[cfg(feature = "shielded")]
        fn last_marker(&self, owner: &Identifier) -> Option<bool> {
            last_marker(&self.stored.lock().expect("stored"), owner)
        }
    }

    /// Whether the last of `stored` to carry `owner`'s position record marks a
    /// private payment that may be unresolved.
    fn last_marker(stored: &[PlatformWalletChangeSet], owner: &Identifier) -> Option<bool> {
        stored
            .iter()
            .rev()
            .filter_map(|changeset| changeset.contacts.as_ref())
            .find_map(|contacts| contacts.private_contact_requests_positions.get(owner))
            .map(|position| position.private_payments_unresolved)
    }

    impl PlatformWalletPersistence for SnapshotPersistence {
        fn persistence_capabilities(&self) -> PersistenceCapabilities {
            self.capabilities
        }

        fn store(
            &self,
            _wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.stored.lock().expect("stored").push(changeset);
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            let wallet_id = self.wallet.compute_wallet_id();
            let mut wallet_identities = BTreeMap::new();
            wallet_identities.insert(wallet_id, self.identities.clone());
            let mut wallets = BTreeMap::new();
            wallets.insert(
                wallet_id,
                ClientWalletStartState {
                    wallet: self.wallet.clone(),
                    wallet_info: self.core.clone(),
                    identity_manager: IdentityManagerStartState {
                        wallet_identities,
                        ..Default::default()
                    },
                    unused_asset_locks: BTreeMap::new(),
                    unconfirmed_outgoing_txs: Vec::new(),
                    dashpay_backfill: Default::default(),
                    funding_issuance_floors: Default::default(),
                },
            );
            #[allow(unused_mut)]
            let mut state = ClientStartState {
                wallets,
                retained_private_contact_scan_states: self.retained.clone(),
                ..Default::default()
            };
            #[cfg(feature = "shielded")]
            if let Some(viewing_key) = self.viewing_key {
                state
                    .shielded
                    .viewing_keys
                    .insert(SubwalletId::new(wallet_id, 0), viewing_key.to_vec());
            }
            Ok(state)
        }
    }

    /// `wallet`, from `phrase`, with its identity `owner`, as a backend keeps
    /// it once its shielded account 0 is bound.
    #[cfg(feature = "shielded")]
    async fn snapshot(
        wallet: &PlatformWallet,
        owner: &Identifier,
        phrase: &str,
    ) -> SnapshotPersistence {
        let iw = wallet.identity();
        let wm = iw.wallet_manager.read().await;
        let wallet_id = wallet.wallet_id();
        let info = wm.get_wallet_info(&wallet_id).expect("wallet info");
        let mut identities = BTreeMap::new();
        identities.insert(
            0,
            info.identity_manager
                .managed_identity(owner)
                .expect("the owner")
                .clone(),
        );
        SnapshotPersistence {
            wallet: wm.get_wallet(&wallet_id).expect("the wallet").clone(),
            core: info.core_wallet.clone(),
            identities,
            capabilities: PersistenceCapabilities::SHIELDED_FVK_RESTART,
            viewing_key: Some(
                OrchardKeySet::from_seed(&seed(phrase), Network::Testnet, 0)
                    .expect("shielded keys")
                    .viewing_keys()
                    .to_fvk_bytes(),
            ),
            stored: Mutex::default(),
            retained: BTreeMap::new(),
        }
    }

    /// `wallet`, with its identity `owner`, as a backend keeping the private
    /// contact request scan state keeps it, with no shielded viewing key: the
    /// identity's position record marks a private payment that may be
    /// unresolved when `unresolved`, as a process that paid for one and ended
    /// before it resolved stored it.
    async fn scan_state_snapshot(
        wallet: &PlatformWallet,
        owner: &Identifier,
        unresolved: bool,
    ) -> SnapshotPersistence {
        let iw = wallet.identity();
        let wm = iw.wallet_manager.read().await;
        let wallet_id = wallet.wallet_id();
        let info = wm.get_wallet_info(&wallet_id).expect("wallet info");
        let mut managed = info
            .identity_manager
            .managed_identity(owner)
            .expect("the owner")
            .clone();
        managed.apply_private_contact_requests_position(PrivateContactRequestsPosition {
            private_payments_unresolved: unresolved,
            ..managed.private_contact_requests_position_record()
        });
        SnapshotPersistence {
            wallet: wm.get_wallet(&wallet_id).expect("the wallet").clone(),
            core: info.core_wallet.clone(),
            identities: BTreeMap::from([(0, managed)]),
            capabilities: PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
            #[cfg(feature = "shielded")]
            viewing_key: None,
            stored: Mutex::default(),
            retained: BTreeMap::new(),
        }
    }

    /// A process that paid for a private contact request and ended before the
    /// payment resolved stored the identity's position record marking it, in a
    /// build with the `shielded` feature: reloaded, in any build, the identity
    /// sends and accepts no public contact request, with nothing read, signed
    /// or sent, as no reservation holds the pair the payment is for. A build
    /// with the `shielded` feature releases it once the shielded store is
    /// configured, which restores the reservations and stores the record
    /// unmarked, when the store's journal was open before, so it accounts for
    /// the payment: one opened only now (a deleted or replaced store) keeps
    /// the identity held. No private sync releases it, and a build without
    /// the `shielded` feature keeps it.
    #[tokio::test]
    async fn should_hold_an_identity_reloaded_marking_an_unresolved_private_payment() {
        for journal_open_before in [false, true] {
            let alice = identity(ALICE_PHRASE, ALICE);
            let bob = identity(BOB_PHRASE, BOB);
            let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
            let alice_signer = signer(ALICE_PHRASE, &alice);
            let incoming = public_request(&bob, &alice, 3);
            let (_before_manager, before) =
                wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
            add_incoming(&before, ALICE, &incoming).await;
            let kept = Arc::new(scan_state_snapshot(&before, &alice.id(), true).await);

            let manager = PlatformWalletManager::new(
                Arc::new(
                    dashpay_sdk(&[&alice, &bob], vec![], PlatformVersion::latest(), None).await,
                ),
                Arc::clone(&kept),
                Arc::new(NoopEventHandler),
            );
            manager
                .load_from_persistor()
                .await
                .expect("the relaunch loads");
            let restarted = manager
                .get_wallet(&before.wallet_id())
                .await
                .expect("the relaunched wallet");
            assert!(restarted.private_payments_held().await);

            let public = restarted
                .identity()
                .dashpay()
                .send_contact_request_with_external_signer(
                    &alice.id(),
                    &bob.id(),
                    None,
                    AutoAcceptProofSource::None,
                    &alice_signer,
                    &alice_crypto,
                )
                .await;
            assert!(
                matches!(
                    public,
                    Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
                ),
                "{public:?}"
            );
            let accepted = restarted
                .identity()
                .dashpay()
                .accept_contact_request_replying_in_kind(
                    &incoming,
                    &alice_signer,
                    &alice_crypto,
                    no_payment,
                )
                .await;
            assert!(
                matches!(
                    accepted,
                    Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
                ),
                "{accepted:?}"
            );

            // No private request is paid for either.
            let private = restarted
                .identity()
                .dashpay()
                .send_private_contact_request(
                    &alice.id(),
                    &bob.id(),
                    None,
                    AutoAcceptProofSource::None,
                    &alice_signer,
                    &alice_crypto,
                    no_payment,
                )
                .await;
            assert!(
                matches!(
                    private,
                    Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
                ),
                "{private:?}"
            );
            // A private sync reads the store, and restores nothing.
            let view = restarted.identity().dashpay();
            view.sync_private_contact_requests(&alice_crypto, 4)
                .await
                .expect("the private sync");
            assert_eq!(
                view.private_contact_readiness(&alice.id())
                    .await
                    .expect("the readiness"),
                PrivateContactReadiness {
                    private_payments_restored: false,
                    private_store_read: true,
                    unresolved_private_payment: true,
                    private_payments_restore_failure: None,
                }
            );
            assert!(restarted.private_payments_held().await, "still held");

            #[cfg(feature = "shielded")]
            {
                let dir = tempfile::tempdir().expect("temporary shielded store");
                let path = dir.path().join("tree.sqlite");
                if journal_open_before {
                    // An earlier bind's restoration opened the wallet's journal.
                    let mut store =
                        FileBackedShieldedStore::open_path(&path, 100).expect("the store");
                    store
                        .open_private_payment_journal(before.wallet_id())
                        .expect("opened");
                }
                manager
                    .configure_shielded(path)
                    .await
                    .expect("the shielded store is configured");
                if journal_open_before {
                    assert!(!restarted.private_payments_held().await, "restored");
                    assert_eq!(kept.last_marker(&alice.id()), Some(false));
                    assert_eq!(
                        view.private_contact_readiness(&alice.id())
                            .await
                            .expect("the readiness"),
                        PrivateContactReadiness {
                            private_payments_restored: true,
                            private_store_read: true,
                            unresolved_private_payment: false,
                            private_payments_restore_failure: None,
                        }
                    );
                } else {
                    // A journal opened only now, as in a deleted or replaced
                    // store, cannot show the marked payment resolved.
                    assert!(restarted.private_payments_held().await, "still held");
                    assert_ne!(kept.last_marker(&alice.id()), Some(false), "never cleared");
                    let public = restarted
                        .identity()
                        .dashpay()
                        .send_contact_request_with_external_signer(
                            &alice.id(),
                            &bob.id(),
                            None,
                            AutoAcceptProofSource::None,
                            &alice_signer,
                            &alice_crypto,
                        )
                        .await;
                    assert!(
                        matches!(
                            public,
                            Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
                        ),
                        "{public:?}"
                    );
                }
            }
            #[cfg(not(feature = "shielded"))]
            assert!(
                restarted.private_payments_held().await,
                "no shielded store restores it here, journal open before: {journal_open_before}"
            );
        }
    }

    /// A private sync stores an identity's position record whenever its
    /// marker differs from the one last stored in this session, though
    /// nothing moved: one whose store failed is stored by the next sync, and
    /// not again while it is unchanged.
    #[tokio::test]
    async fn should_store_a_marker_that_differs_from_the_one_last_stored() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let persistence = RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        );
        let (_manager, alice_wallet) = wallet_on(
            Arc::clone(&persistence),
            ALICE_PHRASE,
            &alice,
            &[&alice, &bob],
            vec![],
        )
        .await;
        let records = || {
            persistence
                .stored
                .lock()
                .expect("stored")
                .iter()
                .filter_map(|changeset| changeset.contacts.as_ref())
                .filter(|contacts| {
                    contacts
                        .private_contact_requests_positions
                        .contains_key(&alice.id())
                })
                .count()
        };
        let view = alice_wallet.identity().dashpay();
        let before = records();
        persistence.positions_fail.store(true, Ordering::SeqCst);
        view.sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("a private sync whose position stores fail");
        assert_eq!(records(), before, "nothing kept");
        persistence.positions_fail.store(false, Ordering::SeqCst);

        view.sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the next private sync");
        assert_eq!(records(), before + 1, "stored, though nothing moved");
        assert_eq!(
            last_marker(&persistence.stored.lock().expect("stored"), &alice.id()),
            Some(false)
        );
        view.sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("another private sync");
        assert_eq!(records(), before + 1, "unchanged: not stored again");
    }

    /// A read-back whose records' flush fails keeps its notice: the pair stays
    /// held, as the journal record does, and a retry pays nothing. The next
    /// step's flush succeeds and notes it, the coordinator discharges the
    /// record, the pair is freed, and a retry pays.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_keep_a_read_back_notice_whose_flush_failed_until_a_flush_succeeds() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let fixture = ExpiryFixture::new().await;
        let entry = fixture
            .pay_unconfirmed(ExpiryFixture::ANCHOR, ExpiryFixture::ANCHOR_SET_HEIGHT)
            .await;
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        let persister = fixture.wallet.persister();
        assert!(persister.private_pair_journaled(&alice.id(), &bob.id()));

        // Read back while flushes fail: nothing is noted.
        publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
        publish(&fixture.wallet, 1, vec![]).await;
        fixture
            .persistence
            .flush_fails
            .store(true, Ordering::SeqCst);
        let view = fixture.wallet.identity().dashpay();
        view.sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the entry is read back");
        assert!(
            !persister.has_read_back_private_entries(),
            "not durable yet"
        );
        fixture
            .coordinator
            .discharge_read_back_private_payments()
            .await;
        assert_eq!(fixture.journaled().await, 1, "kept");
        assert!(persister.private_pair_journaled(&alice.id(), &bob.id()));
        // A retry, its flush failing again, pays nothing.
        let retry = Arc::new(Mutex::new(Vec::new()));
        let held = fixture.send_again(keep_entry(&retry)).await;
        assert!(
            matches!(
                held,
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "{held:?}"
        );
        assert!(retry.lock().expect("retry").is_empty(), "nothing paid");

        // The next step's flush succeeds: noted, discharged, freed.
        fixture
            .persistence
            .flush_fails
            .store(false, Ordering::SeqCst);
        view.sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the next private sync");
        assert!(persister.has_read_back_private_entries(), "noted");
        fixture
            .coordinator
            .discharge_read_back_private_payments()
            .await;
        assert_eq!(fixture.journaled().await, 0, "discharged");
        assert!(!persister.private_pair_journaled(&alice.id(), &bob.id()));
        let paid = fixture.send_again(keep_entry(&retry)).await;
        assert!(
            matches!(
                source_of(&paid),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "paid, not read back: {paid:?}"
        );
        assert_eq!(retry.lock().expect("retry").len(), 1, "the retry pays");
    }

    /// A read-back whose records' flush fails for good, the backend dropping
    /// what it buffered, drops its notice: the journal record stays, the pair
    /// held, and a later flush that succeeds notes nothing; a restoration in
    /// the same process leaves the record too, the request it finds tracked
    /// being in memory only.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_drop_a_read_back_notice_whose_records_the_backend_dropped() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let fixture = ExpiryFixture::new().await;
        let entry = fixture
            .pay_unconfirmed(ExpiryFixture::ANCHOR, ExpiryFixture::ANCHOR_SET_HEIGHT)
            .await;
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        let persister = fixture.wallet.persister();
        publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
        fixture
            .persistence
            .flush_fails_fatally
            .store(true, Ordering::SeqCst);
        let view = fixture.wallet.identity().dashpay();
        view.sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the entry is read back");
        fixture
            .persistence
            .flush_fails_fatally
            .store(false, Ordering::SeqCst);
        view.sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the next private sync");
        assert!(!persister.has_read_back_private_entries(), "dropped");
        fixture
            .coordinator
            .discharge_read_back_private_payments()
            .await;
        assert_eq!(fixture.journaled().await, 1, "the record stays");
        assert!(persister.private_pair_journaled(&alice.id(), &bob.id()));
        // Nor does a restoration in this process discharge it, though the
        // request is tracked: in memory only, as its flush was lost.
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        assert_eq!(fixture.journaled().await, 1, "kept for the next process");
    }

    /// After a flush failed for good, a rewind that reads the entry again in
    /// the same process finds the request already tracked and notes no
    /// read-back, so the journal record stays. The next process, whose disk
    /// kept a read position past the entry and no record of the request (a
    /// later flush stored the one, the lost flush held the other), restores
    /// the pair, rewinds the sender's read to where the record says it was
    /// when it paid, reads the entry again, records the request durably and
    /// discharges the record.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_hold_a_record_whose_request_a_lost_flush_dropped_until_a_restart_reads_it_again(
    ) {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let fixture = ExpiryFixture::new().await;
        let wallet_id = fixture.wallet.wallet_id();
        // What the disk keeps of Alice: no request to Bob, read past it.
        let mut disk = scan_state_snapshot(&fixture.wallet, &alice.id(), false).await;
        if let Some(managed) = disk.identities.get_mut(&0) {
            let record = managed.private_contact_requests_position_record();
            managed.apply_private_contact_requests_position(PrivateContactRequestsPosition {
                position: 1,
                ..record
            });
        }
        let entry = fixture
            .pay_unconfirmed(ExpiryFixture::ANCHOR, ExpiryFixture::ANCHOR_SET_HEIGHT)
            .await;
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
        let view = fixture.wallet.identity().dashpay();
        fixture
            .persistence
            .flush_fails_fatally
            .store(true, Ordering::SeqCst);
        view.sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the entry is read back");
        fixture
            .persistence
            .flush_fails_fatally
            .store(false, Ordering::SeqCst);
        // A rewind reads the entry again, its request already tracked.
        {
            let iw = fixture.wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&alice.id())
                .expect("Alice");
            let carol = Identifier::from([0xCC; 32]);
            let _ = managed.ignore_sender(&carol);
            let _ = managed.unignore_sender(&carol);
            assert_eq!(managed.dashpay().private_contact_requests_position(), 0);
        }
        view.sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the entry is read again");
        fixture
            .coordinator
            .discharge_read_back_private_payments()
            .await;
        assert_eq!(fixture.journaled().await, 1, "the record stays");

        // The next process.
        let (_dir, db_path) = fixture.exit();
        let manager = PlatformWalletManager::new(
            Arc::new(
                dashpay_sdk(
                    &[&alice, &bob],
                    vec![entry.to_vec()],
                    PlatformVersion::latest(),
                    None,
                )
                .await,
            ),
            Arc::new(disk),
            Arc::new(NoopEventHandler),
        );
        manager
            .load_from_persistor()
            .await
            .expect("the relaunch loads");
        manager
            .configure_shielded(&db_path)
            .await
            .expect("the shielded store is configured");
        let restarted = manager
            .get_wallet(&wallet_id)
            .await
            .expect("the relaunched wallet");
        managed(&restarted, ALICE, |managed| {
            assert_eq!(
                managed.dashpay().private_contact_requests_position(),
                0,
                "rewound to where Alice paid from"
            );
        })
        .await;
        let restarted_view = restarted.identity().dashpay();
        assert!(restarted_view
            .private_pair_held(&alice.id(), &bob.id())
            .await
            .expect("the hold"));
        restarted_view
            .sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the entry is read again");
        managed(&restarted, ALICE, |managed| {
            assert!(managed.dashpay().outgoing_request(&bob.id()).is_some());
        })
        .await;
        let coordinator = manager.shielded_coordinator().await.expect("configured");
        restarted
            .restore_private_contact_payments(&coordinator)
            .await
            .expect("restored again");
        assert!(
            coordinator
                .store()
                .read()
                .await
                .private_payment_journal(wallet_id)
                .expect("the journal")
                .is_empty(),
            "discharged"
        );
        assert!(!restarted_view
            .private_pair_held(&alice.id(), &bob.id())
            .await
            .expect("the hold"));
    }

    /// An entry that only starts with a journal record's commitment, as anyone
    /// who saw the commitment can append, does not show the record's payment
    /// executed: the record expires once its anchor is proven pruned.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_not_take_an_entry_starting_with_a_commitment_as_its_payment() {
        let fixture = ExpiryFixture::new().await;
        let height = ExpiryFixture::ANCHOR_SET_HEIGHT;
        fixture.prove_at(height);
        let entry = fixture.pay_unconfirmed(ExpiryFixture::ANCHOR, height).await;
        let mut forged = entry.to_vec()[..32].to_vec();
        forged.extend_from_slice(&[0xEE; 64]);
        publish(&fixture.wallet, 0, vec![forged]).await;
        let journal = fixture.journal_snapshot().await;
        assert!(
            journal[0].1.entry_hash.is_some(),
            "a new record keeps the hash"
        );
        fixture
            .discharge(&journal, &HashSet::new(), Some(height))
            .await;
        fixture.assert_discharged("forged entry").await;
    }

    /// The expiry's read of the store starts at the sender's read position the
    /// record kept: a store whose earlier pages no longer answer is read from
    /// there, and the record discharged.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_read_the_store_for_an_expiry_from_the_position_the_record_kept() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let fixture = ExpiryFixture::new().await;
        let height = ExpiryFixture::ANCHOR_SET_HEIGHT;
        fixture.prove_at(height);
        let wallet_id = fixture.wallet.wallet_id();
        let record = PrivatePaymentRecord {
            account_index: 0,
            activity_id: [0x71; 32],
            anchor: ExpiryFixture::ANCHOR,
            anchor_height: Some(height),
            commitment: [0x72; 32],
            payment: PrivateContactPayment {
                sender: alice.id().to_buffer(),
                recipient: bob.id().to_buffer(),
                account_reference: 1,
            },
            nullifiers: vec![fixture.input.nullifier],
            entry_hash: Some([0x73; 32]),
            store_position: Some(2),
        };
        fixture
            .coordinator
            .store()
            .write()
            .await
            .journal_private_payments(wallet_id, std::slice::from_ref(&record))
            .expect("journaled");
        let contract = dashpay_contract().expect("bundled DashPay");
        {
            let mut sdk = (*fixture.wallet.identity().sdk).clone();
            sdk.mock()
                .remove_fetch_expectation::<PrivateDocumentEntries, _>(
                    PrivateDocumentEntriesQuery::new(
                        contract.id(),
                        PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                        0,
                    ),
                )
                .await;
        }
        publish(&fixture.wallet, 2, vec![]).await;
        let journal = fixture.journal_snapshot().await;
        fixture
            .discharge(&journal, &HashSet::new(), Some(height))
            .await;
        assert_eq!(
            fixture.journaled().await,
            0,
            "read from position 2, discharged"
        );
    }

    /// A private request read back while its journal record waits for the
    /// shielded sync to discharge it still counts as unresolved, in the
    /// readiness and the pair's hold alike, as a send holds the pair until
    /// the discharge; both clear with it.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_report_a_journaled_payment_unresolved_until_its_record_is_discharged() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let fixture = ExpiryFixture::new().await;
        let entry = fixture
            .pay_unconfirmed(ExpiryFixture::ANCHOR, ExpiryFixture::ANCHOR_SET_HEIGHT)
            .await;
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
        let view = fixture.wallet.identity().dashpay();
        view.sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the entry is read back");
        let readiness = view
            .private_contact_readiness(&alice.id())
            .await
            .expect("the readiness");
        assert!(
            readiness.unresolved_private_payment,
            "its record is not discharged yet"
        );
        assert!(view
            .private_pair_held(&alice.id(), &bob.id())
            .await
            .expect("the hold"));
        fixture
            .coordinator
            .discharge_read_back_private_payments()
            .await;
        let readiness = view
            .private_contact_readiness(&alice.id())
            .await
            .expect("the readiness");
        assert!(!readiness.unresolved_private_payment, "discharged");
        assert!(!view
            .private_pair_held(&alice.id(), &bob.id())
            .await
            .expect("the hold"));
    }

    /// A restoration does not discharge a record its sender's tracked request
    /// settles on the strength of its own flush when another flush failed
    /// for good while it ran: that one dropped what was buffered, the request
    /// among it, and the restoration's flush then succeeded over nothing.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_keep_a_settled_record_when_a_flush_fails_for_good_during_the_restoration() {
        use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let fixture = ExpiryFixture::new().await;
        fixture
            .pay_unconfirmed(ExpiryFixture::ANCHOR, ExpiryFixture::ANCHOR_SET_HEIGHT)
            .await;
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        let reference = fixture.journal_snapshot().await[0]
            .1
            .payment
            .account_reference;
        // A newer request to the pair, buffered: it settles the record.
        {
            let iw = fixture.wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&fixture.wallet.wallet_id())
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&alice.id())
                .expect("Alice")
                .add_sent_contact_request(
                    public_request(
                        &alice,
                        &bob,
                        reference + (1 << ACCOUNT_REFERENCE_VERSION_SHIFT),
                    ),
                    &iw.persister,
                )
                .expect("stored, not flushed");
        }
        *fixture.persistence.overtaken_by.lock().expect("overtaken") =
            Some(fixture.wallet.persister().clone());
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        assert!(
            fixture
                .persistence
                .overtaken_by
                .lock()
                .expect("overtaken")
                .is_none(),
            "the restoration flushed"
        );
        assert!(fixture.wallet.persister().buffered_writes_lost());
        assert_eq!(
            fixture.journaled().await,
            1,
            "kept: the request settling it never reached disk"
        );
    }

    /// A restoration discharges a record its sender's tracked request settles
    /// only once what records that request is durable. A newer request to the
    /// pair, stored but not flushed as a flush fails transiently, leaves the
    /// record; once a flush succeeds the next restoration discharges it. A
    /// read-back whose flush failed transiently is left to its own path, and a
    /// flush that then fails for good leaves the record journaled after a
    /// restart.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_discharge_a_settled_record_only_once_its_request_is_durable() {
        use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);

        // A newer request to the pair, buffered.
        let fixture = ExpiryFixture::new().await;
        fixture
            .pay_unconfirmed(ExpiryFixture::ANCHOR, ExpiryFixture::ANCHOR_SET_HEIGHT)
            .await;
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        let journal = fixture.journal_snapshot().await;
        let reference = journal[0].1.payment.account_reference;
        assert_eq!(platform_encryption::account_reference_version(reference), 0);
        fixture
            .persistence
            .flush_fails
            .store(true, Ordering::SeqCst);
        {
            let iw = fixture.wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&fixture.wallet.wallet_id())
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&alice.id())
                .expect("Alice")
                .add_sent_contact_request(
                    public_request(
                        &alice,
                        &bob,
                        reference + (1 << ACCOUNT_REFERENCE_VERSION_SHIFT),
                    ),
                    &iw.persister,
                )
                .expect("stored, not flushed");
        }
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        assert_eq!(
            fixture.journaled().await,
            1,
            "kept while the request is buffered"
        );
        fixture
            .persistence
            .flush_fails
            .store(false, Ordering::SeqCst);
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        assert_eq!(fixture.journaled().await, 0, "discharged once flushed");

        // A read-back awaiting its flush, which then succeeds.
        let fixture = ExpiryFixture::new().await;
        let entry = fixture
            .pay_unconfirmed(ExpiryFixture::ANCHOR, ExpiryFixture::ANCHOR_SET_HEIGHT)
            .await;
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
        fixture
            .persistence
            .flush_fails
            .store(true, Ordering::SeqCst);
        fixture
            .wallet
            .identity()
            .dashpay()
            .sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the entry is read back");
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        assert_eq!(
            fixture.journaled().await,
            1,
            "its read-back waits for a flush"
        );
        fixture
            .persistence
            .flush_fails
            .store(false, Ordering::SeqCst);
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        assert_eq!(
            fixture.journaled().await,
            0,
            "discharged once its read-back is flushed"
        );

        // A read-back awaiting its flush, which then fails for good.
        let fixture = ExpiryFixture::new().await;
        let entry = fixture
            .pay_unconfirmed(ExpiryFixture::ANCHOR, ExpiryFixture::ANCHOR_SET_HEIGHT)
            .await;
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
        fixture
            .persistence
            .flush_fails
            .store(true, Ordering::SeqCst);
        fixture
            .wallet
            .identity()
            .dashpay()
            .sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the entry is read back");
        assert!(fixture
            .wallet
            .persister()
            .read_back_awaiting_flush(&journal_commitment(&fixture).await));
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        assert_eq!(
            fixture.journaled().await,
            1,
            "its read-back waits for a flush"
        );
        fixture
            .persistence
            .flush_fails
            .store(false, Ordering::SeqCst);
        fixture
            .persistence
            .flush_fails_fatally
            .store(true, Ordering::SeqCst);
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        assert_eq!(fixture.journaled().await, 1, "the buffer was lost");
        let wallet_id = fixture.wallet.wallet_id();
        assert_eq!(
            FileBackedShieldedStore::open_file_view(&fixture.db_path, 100)
                .expect("reopened")
                .private_payment_journal(wallet_id)
                .expect("the journal")
                .len(),
            1,
            "still journaled after a restart"
        );
    }

    /// The commitment of `fixture`'s one journal record.
    #[cfg(feature = "shielded")]
    async fn journal_commitment(fixture: &ExpiryFixture) -> [u8; 32] {
        fixture.journal_snapshot().await[0].1.commitment
    }

    /// A restoration that finds a journal record its sender's tracked request
    /// already records, as a private sync read it back in a process that ended
    /// before the shielded sync discharged it, discharges the record.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_discharge_a_journal_record_a_restoration_finds_settled() {
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let fixture = ExpiryFixture::new().await;
        let entry = fixture
            .pay_unconfirmed(ExpiryFixture::ANCHOR, ExpiryFixture::ANCHOR_SET_HEIGHT)
            .await;
        publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
        fixture
            .wallet
            .identity()
            .dashpay()
            .sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the entry is read back");
        // The process ends before the shielded sync discharges it.
        let _ = fixture.wallet.persister().take_read_back_private_entries();
        assert_eq!(fixture.journaled().await, 1);
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        assert_eq!(
            fixture.journaled().await,
            0,
            "discharged by the restoration"
        );
    }

    /// A public pair's claim checks again, in its lock, that the read the send
    /// made before it still reaches the store's end: one rewound since, as
    /// keys that changed or a sender unignored leave it, refuses it as not
    /// read; one that still stands claims it.
    #[tokio::test]
    async fn should_refuse_claiming_a_public_pair_once_the_read_before_it_is_rewound() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let (_manager, wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let view = wallet.identity().dashpay();
        let refused = view
            .claim_public_pair(&alice.id(), &bob.id(), false, true)
            .await;
        assert!(
            matches!(
                refused,
                Err(PlatformWalletError::PrivateContactStoreNotRead(sender))
                    if sender == alice.id()
            ),
            "{:?}",
            refused.err()
        );
        {
            let iw = wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet.wallet_id())
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&alice.id())
                .expect("managed identity")
                .note_private_contact_requests_read_for_tests();
        }
        let claimed = view
            .claim_public_pair(&alice.id(), &bob.id(), false, true)
            .await;
        assert!(matches!(claimed, Ok(Some(_))), "{:?}", claimed.err());
    }

    /// The store's end as the pass's highest proved total: with chunks of two,
    /// the first page proves five entries at H, and the full second page, from
    /// a node a block behind, proves only four and its own end. The public
    /// request reads on to position 4, where Alice's private request is, and is
    /// refused.
    #[tokio::test]
    async fn should_read_past_a_full_page_from_a_node_behind_before_a_public_request() {
        const H: u64 = 20;
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let (entry, _) = alice_to_bob([0x55; 43]).await;
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![]).await;
        serve_pages(
            &bob_wallet,
            H,
            vec![
                (0, vec![vec![0xA0; 589], vec![0xA1; 589]], 5, H),
                (2, vec![vec![0xA2; 589], vec![0xA3; 589]], 4, H - 1),
                (4, vec![entry], 5, H),
            ],
        )
        .await;
        let public = bob_wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &bob.id(),
                &alice.id(),
                None,
                AutoAcceptProofSource::None,
                &bob_signer,
                &bob_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(sender))
                    if sender == alice.id()
            ),
            "{public:?}"
        );
        managed(&bob_wallet, BOB, |managed| {
            assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
        })
        .await;
    }

    /// After a key rewind with floor H, with chunks of two: a first page at
    /// H - 1 proving six entries, a middle page at H proving seven and a third
    /// page at H - 1 proving six. The read goes on past the third page to the
    /// seven the middle page proved, and position 6 holds Alice's private
    /// request to Bob's new key: the public request is refused. A pass ending
    /// at the third page would not count either, its height below the floor
    /// though the middle page reached it.
    #[tokio::test]
    async fn should_not_end_a_rewound_read_at_an_older_walk_target_before_a_public_request() {
        const H: u64 = 20;
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let (entry, _) = alice_to_bob([0x55; 43]).await;
        let stale = without_key(&bob, DECRYPTION_KEY_ID);
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &bob], vec![]).await;
        let filler = |byte: u8| vec![vec![byte; 589], vec![byte + 1; 589]];
        serve_pages(
            &bob_wallet,
            H,
            vec![
                (0, filler(0xA0), 7, H),
                (2, filler(0xA2), 7, H),
                (4, filler(0xA4), 7, H),
                (6, vec![entry.clone()], 7, H),
                (7, vec![], 7, H),
            ],
        )
        .await;
        let view = bob_wallet.identity().dashpay();
        view.sync_private_contact_requests(&bob_crypto, 16)
            .await
            .expect("Bob reads the store at H with his older keys");
        assert!(store_read(&bob_wallet, BOB).await);

        // The key reaches Bob's identity at the send, which rewinds his read.
        set_identity_known(&bob_wallet, &bob, true).await;
        serve_pages(
            &bob_wallet,
            H,
            vec![
                (0, filler(0xA0), 6, H - 1),
                (2, filler(0xA2), 7, H),
                (4, filler(0xA4), 6, H - 1),
                (6, vec![entry], 7, H),
            ],
        )
        .await;
        let public = view
            .send_contact_request_with_external_signer(
                &bob.id(),
                &alice.id(),
                None,
                AutoAcceptProofSource::None,
                &bob_signer,
                &bob_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(sender))
                    if sender == alice.id()
            ),
            "{public:?}"
        );
        managed(&bob_wallet, BOB, |managed| {
            assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
        })
        .await;
    }

    /// The largest store size a page proved survives the pass it was read in:
    /// with chunks of two, a first pass bounded to one page proves five
    /// entries at H; a second pass, its page from a node at H - 1 proving
    /// four, stops at four and leaves the store not read to its end; a third
    /// reads position 4, Alice's private request, and the store is read.
    #[tokio::test]
    async fn should_carry_the_largest_proved_store_size_across_bounded_passes() {
        const H: u64 = 20;
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let (entry, _) = alice_to_bob([0x55; 43]).await;
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![]).await;
        serve_pages(
            &bob_wallet,
            H,
            vec![
                (0, vec![vec![0xA0; 589], vec![0xA1; 589]], 5, H),
                (2, vec![vec![0xA2; 589], vec![0xA3; 589]], 4, H - 1),
                (4, vec![entry], 5, H),
            ],
        )
        .await;
        let view = bob_wallet.identity().dashpay();
        let first = view
            .sync_private_contact_requests(&bob_crypto, 1)
            .await
            .expect("the first pass");
        assert_eq!(first.next_position, 2, "its page budget");
        let second = view
            .sync_private_contact_requests(&bob_crypto, 16)
            .await
            .expect("the second pass");
        assert_eq!(second.next_position, 4);
        assert!(!second.complete, "short of the five the first pass proved");
        assert!(!store_read(&bob_wallet, BOB).await);
        view.sync_private_contact_requests(&bob_crypto, 16)
            .await
            .expect("the third pass");
        assert!(store_read(&bob_wallet, BOB).await);
        managed(&bob_wallet, BOB, |managed| {
            assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
        })
        .await;
    }

    /// A store size an earlier call proved bounds the read a public request
    /// makes: after a sync bounded to one page proved five entries at H, Bob's
    /// public request to Alice, whose pages from 2 come from a node at H - 1
    /// proving four, reads on to position 4, Alice's private request, and is
    /// refused.
    #[tokio::test]
    async fn should_not_end_a_public_request_s_read_below_a_size_an_earlier_call_proved() {
        const H: u64 = 20;
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let (entry, _) = alice_to_bob([0x55; 43]).await;
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![]).await;
        serve_pages(
            &bob_wallet,
            H,
            vec![
                (0, vec![vec![0xA0; 589], vec![0xA1; 589]], 5, H),
                (2, vec![vec![0xA2; 589], vec![0xA3; 589]], 4, H - 1),
                (4, vec![entry], 5, H),
            ],
        )
        .await;
        let view = bob_wallet.identity().dashpay();
        view.sync_private_contact_requests(&bob_crypto, 1)
            .await
            .expect("a sync bounded to one page");
        let public = view
            .send_contact_request_with_external_signer(
                &bob.id(),
                &alice.id(),
                None,
                AutoAcceptProofSource::None,
                &bob_signer,
                &bob_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(sender))
                    if sender == alice.id()
            ),
            "{public:?}"
        );
    }

    /// `wallet`'s mock answers each page `(start, entries, total, height)` with
    /// those entries, in chunks of two, showing `total` and proved at
    /// `height`; every other response is proved at `base`.
    async fn serve_pages(
        wallet: &PlatformWallet,
        base: u64,
        pages: Vec<(u64, Vec<Vec<u8>>, u64, u64)>,
    ) {
        let contract = dashpay_contract().expect("bundled DashPay");
        let mut sdk = (*wallet.identity().sdk).clone();
        let mut mock = sdk.mock();
        mock.set_response_height(base);
        for (start, entries, total, height) in pages {
            let query = PrivateDocumentEntriesQuery::new(
                contract.id(),
                PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                start,
            );
            let mut page = store_page(start, entries);
            page.chunk_power = Some(1);
            page.total_count = total;
            mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query.clone())
                .await;
            mock.expect_fetch(query.clone(), Some(page))
                .await
                .expect("page expectation");
            mock.set_response_height_for::<PrivateDocumentEntries, _>(query, height);
        }
    }

    /// An identity reloaded from a position record stored with its marker
    /// cleared, as a discharge leaves it, is not held, in any build (in one
    /// with the `shielded` feature once the store is configured, which an
    /// empty journal releases): its public request goes on to be built.
    #[tokio::test]
    async fn should_not_hold_an_identity_reloaded_with_its_marker_cleared() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_before_manager, before) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let kept = Arc::new(scan_state_snapshot(&before, &alice.id(), false).await);
        let manager = PlatformWalletManager::new(
            Arc::new(dashpay_sdk(&[&alice, &bob], vec![], PlatformVersion::latest(), None).await),
            Arc::clone(&kept),
            Arc::new(NoopEventHandler),
        );
        manager
            .load_from_persistor()
            .await
            .expect("the relaunch loads");
        // A host keeping the private scan state configures the shielded store
        // at activation: until then, a loaded wallet is held.
        #[cfg(feature = "shielded")]
        assert!(
            manager
                .get_wallet(&before.wallet_id())
                .await
                .expect("the relaunched wallet")
                .private_payments_held()
                .await,
            "held until the store is configured"
        );
        #[cfg(feature = "shielded")]
        let _store = {
            let dir = tempfile::tempdir().expect("temporary shielded store");
            manager
                .configure_shielded(dir.path().join("tree.sqlite"))
                .await
                .expect("the shielded store is configured");
            dir
        };
        let restarted = manager
            .get_wallet(&before.wallet_id())
            .await
            .expect("the relaunched wallet");
        assert!(!restarted.private_payments_held().await);
        assert!(
            restarted
                .identity()
                .dashpay()
                .private_contact_readiness(&alice.id())
                .await
                .expect("the readiness")
                .private_payments_restored
        );
        // Past the hold, the store read and the claim, the request is built
        // (the mock answers no nonce, which ends it there).
        let public = restarted
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert!(
            !matches!(
                public,
                Err(PlatformWalletError::PrivateContactPaymentsNotRestored
                    | PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "{public:?}"
        );
    }

    /// A private payment is marked unresolved in its identity's position
    /// record before it is paid, for a backend keeping the scan state, and
    /// unmarked once its entry is read back; one released before anything was
    /// paid is unmarked too.
    #[tokio::test]
    async fn should_mark_a_private_payment_unresolved_until_it_resolves() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let attesting = || {
            RecordingPersistence::attesting(
                PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
            )
        };
        let marker = |persistence: &RecordingPersistence| {
            last_marker(&persistence.stored.lock().expect("stored"), &alice.id())
        };

        let persistence = attesting();
        let (_manager, alice_wallet) = wallet_on(
            Arc::clone(&persistence),
            ALICE_PHRASE,
            &alice,
            &[&alice, &bob],
            vec![],
        )
        .await;
        let marked_when_paid = Arc::new(AtomicBool::new(false));
        let kept = Arc::new(Mutex::new(Vec::new()));
        let pay = {
            let paying = append_entry(&alice_wallet, 0, vec![], &kept);
            let (persistence, marked, alice_id) = (
                Arc::clone(&persistence),
                Arc::clone(&marked_when_paid),
                alice.id(),
            );
            move |entry: BinaryData, started: PaymentStarted| {
                let unresolved =
                    last_marker(&persistence.stored.lock().expect("stored"), &alice_id);
                marked.store(unresolved == Some(true), Ordering::SeqCst);
                paying(entry, started)
            }
        };
        alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                pay,
            )
            .await
            .expect("paid and read back");
        assert!(
            marked_when_paid.load(Ordering::SeqCst),
            "marked before paying"
        );
        assert_eq!(marker(&persistence), Some(false), "unmarked once read back");

        let persistence = attesting();
        let (_manager, alice_wallet) = wallet_on(
            Arc::clone(&persistence),
            ALICE_PHRASE,
            &alice,
            &[&alice, &bob],
            vec![],
        )
        .await;
        let marked_when_paid = Arc::new(AtomicBool::new(false));
        let failing = {
            let (persistence, marked, alice_id) = (
                Arc::clone(&persistence),
                Arc::clone(&marked_when_paid),
                alice.id(),
            );
            move |_: BinaryData, _: PaymentStarted| {
                let unresolved =
                    last_marker(&persistence.stored.lock().expect("stored"), &alice_id);
                marked.store(unresolved == Some(true), Ordering::SeqCst);
                std::future::ready(Err::<ResponseMetadata, _>(
                    PlatformWalletError::InvalidParameter("no notes to pay with".to_string()),
                ))
            }
        };
        let refused = alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                failing,
            )
            .await;
        assert!(refused.is_err(), "{refused:?}");
        assert!(
            marked_when_paid.load(Ordering::SeqCst),
            "marked before paying"
        );
        assert_eq!(marker(&persistence), Some(false), "unmarked once released");
    }

    /// A backend that buffers what is stored until a flush makes it durable,
    /// declaring the private contact request scan state. Its flushes fail
    /// once `flush_fails` is set.
    #[derive(Default)]
    struct BufferedPersistence {
        buffered: Mutex<Vec<PlatformWalletChangeSet>>,
        durable: Mutex<Vec<PlatformWalletChangeSet>>,
        flush_fails: AtomicBool,
    }

    impl PlatformWalletPersistence for BufferedPersistence {
        fn persistence_capabilities(&self) -> PersistenceCapabilities {
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART
        }

        fn store(
            &self,
            _wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.buffered.lock().expect("buffered").push(changeset);
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            if self.flush_fails.load(Ordering::SeqCst) {
                return Err(PersistenceError::backend("the disk is full"));
            }
            let mut buffered = self.buffered.lock().expect("buffered");
            self.durable
                .lock()
                .expect("durable")
                .extend(buffered.drain(..));
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    /// A backend that hands back an identity's position record marking an
    /// unresolved private payment without attesting the scan state any more,
    /// as one whose host stopped declaring it, has its scan state read again
    /// from the start, and keeps the hold: the payment may still execute.
    #[tokio::test]
    async fn should_keep_a_restored_hold_for_a_backend_that_no_longer_attests_the_scan_state() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let (_before_manager, before) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let mut kept = scan_state_snapshot(&before, &alice.id(), true).await;
        kept.capabilities = PersistenceCapabilities::NONE;
        let manager = PlatformWalletManager::new(
            Arc::new(dashpay_sdk(&[&alice, &bob], vec![], PlatformVersion::latest(), None).await),
            Arc::new(kept),
            Arc::new(NoopEventHandler),
        );
        manager
            .load_from_persistor()
            .await
            .expect("the relaunch loads");
        let restarted = manager
            .get_wallet(&before.wallet_id())
            .await
            .expect("the relaunched wallet");
        assert!(restarted.private_payments_held().await, "held");
        managed(&restarted, ALICE, |managed| {
            assert_eq!(
                managed.dashpay().private_contact_requests_position(),
                0,
                "read again from the start"
            );
        })
        .await;
    }

    /// A private payment is refused before anything is sealed or paid over a
    /// backend that does not keep the private contact request scan state, as
    /// its recovery marker could not survive a restart; nothing stays
    /// reserved.
    #[tokio::test]
    async fn should_refuse_a_private_payment_over_a_backend_that_keeps_no_marker() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) = wallet_on(
            RecordingPersistence::attesting(PersistenceCapabilities::NONE),
            ALICE_PHRASE,
            &alice,
            &[&alice, &bob],
            vec![],
        )
        .await;
        let refused = alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                no_payment,
            )
            .await;
        assert!(
            matches!(
                refused,
                Err(PlatformWalletError::PrivateContactRecoveryUnsupported)
            ),
            "{refused:?}"
        );
        assert!(!pending_to(&alice_wallet, ALICE, &bob).await);
    }

    /// A private payment is refused, with nothing paid, when another flush of
    /// the wallet's records fails for good while the marker's own flush runs:
    /// that one dropped the buffered marker, so the flush that then succeeded
    /// proves nothing, and a restart would not hold the pair.
    #[tokio::test]
    async fn should_not_pay_for_a_private_request_whose_marker_another_flush_dropped() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let persistence = RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        );
        let (_manager, alice_wallet) = wallet_on(
            Arc::clone(&persistence),
            ALICE_PHRASE,
            &alice,
            &[&alice, &bob],
            vec![],
        )
        .await;
        *persistence.overtaken_by.lock().expect("overtaken") =
            Some(alice_wallet.persister().clone());
        let refused = alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                no_payment,
            )
            .await;
        assert!(
            matches!(&refused, Err(PlatformWalletError::Persistence(message))
                if message.contains("not stored durably")),
            "{refused:?}"
        );
        assert!(
            persistence
                .overtaken_by
                .lock()
                .expect("overtaken")
                .is_none(),
            "a flush was overtaken"
        );
        assert!(!pending_to(&alice_wallet, ALICE, &bob).await);
    }

    /// Over a backend that buffers its stores, a private payment's marker is
    /// flushed before it is paid: a flush that fails refuses the payment, with
    /// nothing paid, and one that succeeds leaves the marker durable before
    /// `pay` runs, so a process reopening the wallet, in a build without the
    /// `shielded` feature too, holds the identity.
    #[tokio::test]
    async fn should_make_a_private_payment_s_marker_durable_before_paying() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);

        let failing = Arc::new(BufferedPersistence::default());
        let (_manager, alice_wallet) = wallet_on(
            Arc::clone(&failing),
            ALICE_PHRASE,
            &alice,
            &[&alice, &bob],
            vec![],
        )
        .await;
        failing.flush_fails.store(true, Ordering::SeqCst);
        let refused = alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                no_payment,
            )
            .await;
        assert!(
            matches!(&refused, Err(PlatformWalletError::Persistence(message))
                if message.contains("not stored durably")),
            "{refused:?}"
        );
        assert!(!pending_to(&alice_wallet, ALICE, &bob).await);

        let buffered = Arc::new(BufferedPersistence::default());
        let (_manager, alice_wallet) = wallet_on(
            Arc::clone(&buffered),
            ALICE_PHRASE,
            &alice,
            &[&alice, &bob],
            vec![],
        )
        .await;
        let durable_when_paid = Arc::new(AtomicBool::new(false));
        let unconfirmed = {
            let (buffered, durable, alice_id) = (
                Arc::clone(&buffered),
                Arc::clone(&durable_when_paid),
                alice.id(),
            );
            move |_: BinaryData, started: PaymentStarted| {
                let marker = last_marker(&buffered.durable.lock().expect("durable"), &alice_id);
                durable.store(marker == Some(true), Ordering::SeqCst);
                started.mark();
                std::future::ready(Err::<ResponseMetadata, _>(
                    PlatformWalletError::ShieldedSpendUnconfirmed {
                        operation: "private document create",
                        reason: "the process ends here".to_string(),
                    },
                ))
            }
        };
        let sent = alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                unconfirmed,
            )
            .await;
        assert!(
            matches!(
                sent,
                Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
            ),
            "{sent:?}"
        );
        assert!(
            durable_when_paid.load(Ordering::SeqCst),
            "durable before paying"
        );

        // The process ends with only what was flushed: reopened from it.
        let unresolved =
            last_marker(&buffered.durable.lock().expect("durable"), &alice.id()) == Some(true);
        let kept = Arc::new(scan_state_snapshot(&alice_wallet, &alice.id(), unresolved).await);
        let manager = PlatformWalletManager::new(
            Arc::new(dashpay_sdk(&[&alice, &bob], vec![], PlatformVersion::latest(), None).await),
            kept,
            Arc::new(NoopEventHandler),
        );
        manager
            .load_from_persistor()
            .await
            .expect("the relaunch loads");
        let reopened = manager
            .get_wallet(&alice_wallet.wallet_id())
            .await
            .expect("the relaunched wallet");
        assert!(reopened.private_payments_held().await, "held");
        let public = reopened
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
            ),
            "{public:?}"
        );
    }

    /// A private payment whose broadcast may have been delivered, an
    /// `Unavailable` answer after the node may have admitted it, keeps its
    /// pair held and its marker set, though its notes are released: its entry
    /// may still be appended. A public send to that recipient is refused.
    #[tokio::test]
    async fn should_keep_the_pair_held_when_a_payment_may_have_been_delivered() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let persistence = RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        );
        let (_manager, alice_wallet) = wallet_on(
            Arc::clone(&persistence),
            ALICE_PHRASE,
            &alice,
            &[&alice, &bob],
            vec![],
        )
        .await;
        let view = alice_wallet.identity().dashpay();
        let delivered = |_: BinaryData, started: PaymentStarted| {
            started.mark();
            std::future::ready(Err::<ResponseMetadata, _>(
                PlatformWalletError::ShieldedBroadcastMaybeDelivered(
                    "status: Unavailable".to_string(),
                ),
            ))
        };
        let sent = view
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                delivered,
            )
            .await;
        assert!(
            matches!(
                sent,
                Err(PlatformWalletError::ShieldedBroadcastMaybeDelivered(_))
            ),
            "{sent:?}"
        );
        assert!(pending_to(&alice_wallet, ALICE, &bob).await, "held");
        assert_eq!(
            last_marker(&persistence.stored.lock().expect("stored"), &alice.id()),
            Some(true),
            "marked"
        );
        let public = view
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                    if recipient == bob.id()
            ),
            "{public:?}"
        );
    }

    /// `identity` with each of its `ECDSA_SECP256K1` keys holding its point
    /// uncompressed, a 65-byte encoding DPP accepts and the sealer reads.
    fn with_uncompressed_keys(identity: &Identity) -> Identity {
        Identity::V0(IdentityV0 {
            id: identity.id(),
            public_keys: identity
                .public_keys()
                .iter()
                .map(|(id, key)| {
                    let mut key = key.clone();
                    if key.key_type() == KeyType::ECDSA_SECP256K1 {
                        let point =
                            PublicKey::from_slice(key.data().as_slice()).expect("a valid point");
                        key.set_data(BinaryData::new(point.serialize_uncompressed().to_vec()));
                    }
                    (*id, key)
                })
                .collect(),
            balance: identity.balance(),
            revision: identity.revision(),
        })
    }

    /// A request sealed to a recipient key holding its point uncompressed is
    /// recovered from the store by its sender restored from seed, as one sealed
    /// to a compressed key is: the key is matched as a curve point. A public
    /// send to that recipient is then refused, the requests having gone
    /// privately.
    #[tokio::test]
    async fn should_recover_a_request_sealed_to_an_uncompressed_recipient_key() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = with_uncompressed_keys(&identity(BOB_PHRASE, BOB));
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let kept = Arc::new(Mutex::new(Vec::new()));
        let sent = alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                keep_entry(&kept),
            )
            .await;
        assert!(
            matches!(
                source_of(&sent),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "paid, not read back: {sent:?}"
        );
        let entry = kept.lock().expect("kept").remove(0);

        let (_restored_manager, restored) =
            wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![entry.to_vec()]).await;
        let view = restored.identity().dashpay();
        view.sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the store is read");
        managed(&restored, ALICE, |managed| {
            assert!(
                managed.dashpay().outgoing_request(&bob.id()).is_some(),
                "recovered"
            );
        })
        .await;
        let public = view
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(recipient))
                    if recipient == bob.id()
            ),
            "{public:?}"
        );
    }

    /// A saved private payment whose redrive record does not read back, its
    /// association with the request it pays for or its signed transition, or
    /// was lost, still holds its pair after a relaunch: the shielded store's
    /// private payment journal restores it. Through a coordinator sync pass, a second
    /// restoration and another relaunch, a private and a public request to
    /// that recipient are refused, while one to anyone else is not held.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_hold_a_pair_from_its_journal_when_its_saved_payment_does_not_read() {
        for damage in [
            "UPDATE shielded_pending_spends SET private_contact_payment = x'01'",
            "UPDATE shielded_pending_spends SET st_bytes = x'0102'",
            // The redrive record lost after the broadcast.
            "DELETE FROM shielded_pending_spends",
        ] {
            let alice = identity(ALICE_PHRASE, ALICE);
            let bob = identity(BOB_PHRASE, BOB);
            let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
            let bob_signer = signer(BOB_PHRASE, &bob);
            let incoming = public_request(&alice, &bob, 3);
            let dir = tempfile::tempdir().expect("temporary shielded store");
            let db_path = dir.path().join("tree.sqlite");

            let store = FileBackedShieldedStore::open_path(&db_path, 100).expect("open the store");
            let before_coordinator = Arc::new(NetworkShieldedCoordinator::new(
                Arc::new(dash_sdk::Sdk::new_mock()),
                Network::Testnet,
                db_path.clone(),
                store,
            ));
            let (_before_manager, before) = wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![]).await;
            add_incoming(&before, BOB, &incoming).await;
            // A backend keeping the viewing key and the private scan state, so a
            // private send reaches the pair's hold.
            let mut kept = snapshot(&before, &bob.id(), BOB_PHRASE).await;
            kept.capabilities = kept
                .capabilities
                .union(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART);
            let kept = Arc::new(kept);
            let subwallet = SubwalletId::new(before.wallet_id(), 0);
            let pay = {
                let store = Arc::clone(before_coordinator.store());
                let (sender, recipient) = (bob.id(), alice.id());
                move |entry: BinaryData, started: PaymentStarted| async move {
                    let transition = private_contact_request_payment(entry);
                    let payment = PrivateContactPayment {
                        sender: sender.to_buffer(),
                        recipient: recipient.to_buffer(),
                        account_reference: started
                            .account_reference()
                            .expect("the send names its request"),
                    };
                    arm_redrive_before_broadcast(
                        &store,
                        subwallet,
                        Some([0x77; 32]),
                        [7; 32],
                        vec![[1; 32]],
                        &transition,
                        "private document create from shielded pool",
                        Some(payment),
                        Some(&started),
                        0,
                    )
                    .await?;
                    Err::<ResponseMetadata, _>(PlatformWalletError::ShieldedSpendUnconfirmed {
                        operation: "private document create",
                        reason: "the result wait timed out".to_string(),
                    })
                }
            };
            let paid = before
                .identity()
                .dashpay()
                .accept_private_contact_request(&incoming, &bob_signer, &bob_crypto, pay)
                .await;
            assert!(
                matches!(
                    paid,
                    Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
                ),
                "{paid:?}"
            );
            drop(before_coordinator);
            rusqlite::Connection::open(&db_path)
                .expect("the store's file")
                .execute(damage, [])
                .expect("the saved payment is damaged");

            for relaunch in 0..2 {
                let restarted_manager = PlatformWalletManager::new(
                    Arc::new(
                        dashpay_sdk(&[&alice, &bob], vec![], PlatformVersion::latest(), None).await,
                    ),
                    Arc::clone(&kept),
                    Arc::new(NoopEventHandler),
                );
                restarted_manager
                    .load_from_persistor()
                    .await
                    .expect("the relaunch loads");
                restarted_manager
                    .configure_shielded(&db_path)
                    .await
                    .expect("the shielded store opens");
                let restarted = restarted_manager
                    .get_wallet(&before.wallet_id())
                    .await
                    .expect("the relaunched wallet");
                let coordinator = restarted_manager
                    .shielded_coordinator()
                    .await
                    .expect("the coordinator");
                for pass in 0..2 {
                    if pass == 1 {
                        // A coordinator pass, whose redrive keeps an undecodable
                        // record, then a second restoration.
                        coordinator.sync(true, &CancellationToken::new()).await;
                        restarted
                            .restore_private_contact_payments(&coordinator)
                            .await
                            .expect("restored again from the journal");
                    }
                    let context = format!("{damage}, relaunch {relaunch}, pass {pass}");
                    assert!(!restarted.private_payments_held().await, "{context}");
                    let view = restarted.identity().dashpay();
                    let public = view
                        .send_contact_request_with_external_signer(
                            &bob.id(),
                            &alice.id(),
                            None,
                            AutoAcceptProofSource::None,
                            &bob_signer,
                            &bob_crypto,
                        )
                        .await;
                    assert!(
                        matches!(
                            public,
                            Err(PlatformWalletError::PrivateContactRequestPending(_))
                        ),
                        "{context}: {public:?}"
                    );
                    let private = view
                        .send_private_contact_request(
                            &bob.id(),
                            &alice.id(),
                            None,
                            AutoAcceptProofSource::None,
                            &bob_signer,
                            &bob_crypto,
                            no_payment,
                        )
                        .await;
                    assert!(
                        matches!(
                            private,
                            Err(PlatformWalletError::PrivateContactRequestPending(_))
                        ),
                        "{context}: {private:?}"
                    );
                    let elsewhere = view
                        .send_contact_request_with_external_signer(
                            &bob.id(),
                            &Identifier::from([0xCC; 32]),
                            None,
                            AutoAcceptProofSource::None,
                            &bob_signer,
                            &bob_crypto,
                        )
                        .await;
                    assert!(
                        !matches!(
                            elsewhere,
                            Err(PlatformWalletError::PrivateContactRequestPending(_)
                                | PlatformWalletError::PrivateContactPaymentsNotRestored)
                        ),
                        "{context}: {elsewhere:?}"
                    );
                }
                // The process exits. A dropped manager's balance emitter holds
                // the store until it sees its cancellation, and the next
                // relaunch opens the store's file, so wait for it to let go.
                let store = Arc::downgrade(coordinator.store());
                drop((coordinator, restarted, restarted_manager));
                tokio::time::timeout(Duration::from_secs(10), async {
                    while store.strong_count() > 0 {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .expect("the dropped manager releases the store");
            }
        }
    }

    /// The page of DashPay's private store from `start`, holding `entries`.
    fn store_page(start: u64, entries: Vec<Vec<u8>>) -> PrivateDocumentEntries {
        let total_count = start + entries.len() as u64;
        PrivateDocumentEntries {
            chunk_power: None,
            entries: entries
                .into_iter()
                .zip(start..)
                .map(|(data, position)| PrivateDocumentEntry {
                    position,
                    block_height: 0,
                    block_time_ms: BLOCK_TIME_MS,
                    data,
                })
                .collect(),
            total_count,
        }
    }

    /// From now on, `wallet`'s mock SDK answers the page from `start`, and
    /// from every position after it to the store's end, with `entries` from
    /// there: the store as it is once they are appended, read from any cursor
    /// in it, its end included (every contact request reads the store from
    /// its cursor first).
    async fn publish(wallet: &PlatformWallet, start: u64, entries: Vec<Vec<u8>>) {
        let mut sdk = (*wallet.identity().sdk).clone();
        expect_store_from(&mut sdk, start, entries).await;
    }

    /// `sdk`'s mock answers the page from `start`, and from every position
    /// after it to the store's end, with `entries` from there
    /// ([`publish`]).
    async fn expect_store_from(sdk: &mut dash_sdk::Sdk, start: u64, entries: Vec<Vec<u8>>) {
        let contract = dashpay_contract().expect("bundled DashPay");
        let mut mock = sdk.mock();
        for offset in 0..=entries.len() {
            let from = start + offset as u64;
            let query = PrivateDocumentEntriesQuery::new(
                contract.id(),
                PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                from,
            );
            mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query.clone())
                .await;
            mock.expect_fetch(query, Some(store_page(from, entries[offset..].to_vec())))
                .await
                .expect("page expectation");
        }
    }

    /// A `pay` that appends the entry to the store `wallet` reads, after
    /// `before` from `start`, and keeps it.
    fn append_entry(
        wallet: &Arc<PlatformWallet>,
        start: u64,
        before: Vec<Vec<u8>>,
        kept: &Arc<Mutex<Vec<BinaryData>>>,
    ) -> impl FnOnce(
        BinaryData,
        PaymentStarted,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = Result<ResponseMetadata, PlatformWalletError>> + Send>,
    > + Send {
        let wallet = Arc::clone(wallet);
        let kept = Arc::clone(kept);
        move |entry, started| {
            started.mark();
            Box::pin(async move {
                let mut entries = before;
                entries.push(entry.to_vec());
                publish(&wallet, start, entries).await;
                kept.lock().expect("kept entries").push(entry);
                Ok(ResponseMetadata {
                    time_ms: BLOCK_TIME_MS,
                    ..Default::default()
                })
            })
        }
    }

    /// A `pay` that keeps the entry instead of paying for it, and answers as
    /// the proof of a block at `BLOCK_TIME_MS` would: the entry never reaches
    /// the store.
    fn keep_entry(
        kept: &Arc<Mutex<Vec<BinaryData>>>,
    ) -> impl FnOnce(
        BinaryData,
        PaymentStarted,
    ) -> std::future::Ready<Result<ResponseMetadata, PlatformWalletError>>
           + Send {
        let kept = Arc::clone(kept);
        move |entry, started| {
            started.mark();
            kept.lock().expect("kept entries").push(entry);
            std::future::ready(Ok(ResponseMetadata {
                time_ms: BLOCK_TIME_MS,
                ..Default::default()
            }))
        }
    }

    async fn managed<R>(
        wallet: &PlatformWallet,
        identity_id: [u8; 32],
        read: impl FnOnce(&crate::wallet::identity::ManagedIdentity) -> R,
    ) -> R {
        let iw = wallet.identity();
        let wm = iw.wallet_manager.read().await;
        let managed = wm
            .get_wallet_info(&wallet.wallet_id())
            .expect("wallet info")
            .identity_manager
            .managed_identity(&Identifier::from(identity_id))
            .expect("managed identity");
        read(managed)
    }

    /// Alice sends Bob a private request; Bob reads it from the store with
    /// Alice checked as its sender, refuses to accept it with a public reply,
    /// and accepts it with a private one, which establishes the contact. The
    /// request Bob records carries Alice's receiving xpub and label as a
    /// document would, under the pair's shared key.
    #[tokio::test]
    async fn should_send_read_and_accept_a_private_contact_request() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let shielded_address = [0x55; 43];

        let (_alice_manager, alice_wallet) =
            wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let kept = Arc::new(Mutex::new(Vec::new()));
        let given = give_every_contact(shielded_address);
        let sent = alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                Some("Alice".to_string()),
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                append_entry(&alice_wallet, 0, vec![], &kept),
            )
            .await
            .expect("Alice sends the request, read back from the store");
        drop(given);
        let entry = kept.lock().expect("kept entries").remove(0);
        assert_eq!(entry.len(), 589, "the entry takes DashPay's entry size");
        assert_eq!(sent.sender_key_index, ENCRYPTION_KEY_ID);
        assert_eq!(sent.recipient_key_index, DECRYPTION_KEY_ID);
        assert_eq!(sent.created_at, BLOCK_TIME_MS);
        assert!(sent.came_privately(), "recorded at core height 0");
        managed(&alice_wallet, ALICE, |managed| {
            assert_eq!(
                managed.dashpay().sent_contact_requests().get(&bob.id()),
                Some(&sent)
            );
            assert!(
                managed
                    .dashpay()
                    .private_contact(&bob.id())
                    .expect("the request went privately")
                    .sent_privately
            );
        })
        .await;
        // Alice's public request to Bob would publish what she sent privately.
        assert!(matches!(
            alice_wallet
                .identity()
                .dashpay()
                .send_contact_request_with_external_signer(
                    &alice.id(),
                    &bob.id(),
                    None,
                    AutoAcceptProofSource::None,
                    &alice_signer,
                    &alice_crypto,
                )
                .await,
            Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(recipient))
                if recipient == bob.id()
        ));

        let (_bob_manager, bob_wallet) =
            wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![entry.to_vec()]).await;
        let bob_view = bob_wallet.identity().dashpay();
        let report = bob_view
            .sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store");
        assert_eq!(report.pages_read, 1);
        assert!(report.complete);
        assert_eq!(report.next_position, 1);
        assert_eq!(report.rejected, vec![]);
        let received = managed(&bob_wallet, BOB, |managed| {
            assert_eq!(managed.dashpay().private_contact_requests_position(), 1);
            let private = managed
                .dashpay()
                .private_contact(&alice.id())
                .expect("noted");
            assert!(private.received_privately);
            assert_eq!(private.shielded_address, Some(shielded_address));
            managed
                .dashpay()
                .incoming_contact_requests()
                .get(&alice.id())
                .cloned()
                .expect("Bob holds Alice's request")
        })
        .await;
        assert_eq!(received.sender_key_index, ENCRYPTION_KEY_ID);
        assert_eq!(received.recipient_key_index, DECRYPTION_KEY_ID);
        assert_eq!(received.account_reference, sent.account_reference);
        assert_eq!(received.created_at, BLOCK_TIME_MS);
        assert!(received.came_privately(), "recorded at core height 0");
        assert_eq!(received.auto_accept_proof, None);
        // The shared key Bob's decryption key and Alice's encryption key agree
        // on opens the xpub and label, as it opens a document's.
        let bob_key_path = identity_auth_derivation_path_for_type(
            Network::Testnet,
            KeyDerivationType::ECDSA,
            0,
            DECRYPTION_KEY_ID,
        )
        .expect("Bob's decryption key path");
        let shared_key = bob_crypto
            .ecdh_shared_secret(
                &bob_key_path,
                &identity_public_key(&alice, ENCRYPTION_KEY_ID).expect("Alice's key"),
            )
            .await
            .expect("shared key");
        assert_eq!(
            decrypt_extended_public_key(&shared_key, &received.encrypted_public_key)
                .expect("the xpub opens"),
            decrypt_extended_public_key(&shared_key, &sent.encrypted_public_key)
                .expect("Alice's record opens with the same key"),
        );
        assert_eq!(
            received.encrypted_public_key, sent.encrypted_public_key,
            "both sides record the same ciphertext"
        );
        assert_eq!(
            decrypt_account_label(
                &shared_key,
                received
                    .encrypted_account_label
                    .as_deref()
                    .expect("a label")
            )
            .expect("the label opens"),
            "Alice"
        );

        // A public reply would publish the relationship.
        assert!(matches!(
            bob_view
                .accept_contact_request_with_external_signer(&received, &bob_signer, &bob_crypto)
                .await,
            Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(sender))
                if sender == alice.id()
        ));

        // The accept a host calls replies the way the request came.
        let reply = Arc::new(Mutex::new(Vec::new()));
        let established = bob_view
            .accept_contact_request_replying_in_kind(
                &received,
                &bob_signer,
                &bob_crypto,
                append_entry(&bob_wallet, 1, vec![], &reply),
            )
            .await
            .expect("Bob accepts privately");
        assert_eq!(established.contact_identity_id, alice.id());
        assert_eq!(established.incoming_request, received);
        assert_eq!(
            reply.lock().expect("reply").len(),
            1,
            "the reply is a private entry"
        );
        managed(&bob_wallet, BOB, |managed| {
            let private = managed
                .dashpay()
                .private_contact(&alice.id())
                .expect("noted");
            assert!(private.received_privately && private.sent_privately);
        })
        .await;
        // Bob can pay Alice: her sending account is registered from the xpub.
        {
            let iw = bob_wallet.identity();
            let wm = iw.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&bob_wallet.wallet_id())
                .expect("wallet info");
            assert!(info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .contains_key(&DashpayAccountKey {
                    index: ChildIndex::ZERO,
                    user_identity_id: BOB,
                    friend_identity_id: ALICE,
                }));
        }

        // Un-ignoring a sender reads the store again from its start, where the
        // requests skipped while it was ignored are.
        {
            let iw = bob_wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&bob_wallet.wallet_id())
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&bob.id())
                .expect("Bob");
            managed.ignore_sender(&alice.id());
            // Past Alice's request and Bob's reply, which the accept read back.
            assert_eq!(managed.dashpay().private_contact_requests_position(), 2);
            managed.unignore_sender(&alice.id());
            assert_eq!(managed.dashpay().private_contact_requests_position(), 0);
        }
    }

    /// A public request from `sender` to `recipient` for `account_reference`,
    /// as a `contactRequest` document is recorded: with its core height.
    fn public_request(
        sender: &Identity,
        recipient: &Identity,
        account_reference: u32,
    ) -> ContactRequest {
        ContactRequest::new(
            sender.id(),
            recipient.id(),
            ENCRYPTION_KEY_ID,
            DECRYPTION_KEY_ID,
            account_reference,
            vec![7; 96],
            100,
            BLOCK_TIME_MS,
        )
    }

    /// The accept a host calls replies to a public request publicly, without
    /// paying: by adopting the reply already sent, or with a document whose
    /// broadcast error comes back as it is. A request the wallet does not
    /// hold is refused either way, and nothing is paid.
    #[tokio::test]
    async fn should_accept_a_public_request_replying_in_kind() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let incoming = public_request(&alice, &bob, 3);
        let add = |wallet: Arc<PlatformWallet>, requests: Vec<(bool, ContactRequest)>| async move {
            let iw = wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&wallet.wallet_id())
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&Identifier::from(BOB))
                .expect("Bob");
            for (incoming, request) in requests {
                if incoming {
                    managed
                        .add_incoming_contact_request(request, &iw.persister)
                        .expect("incoming request");
                } else {
                    managed
                        .add_sent_contact_request(request, &iw.persister)
                        .expect("sent request");
                }
            }
        };

        // Already reciprocated: adopted, no broadcast and no payment.
        let (_manager, reciprocated) = wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![]).await;
        add(
            Arc::clone(&reciprocated),
            vec![
                (true, incoming.clone()),
                (false, public_request(&bob, &alice, 4)),
            ],
        )
        .await;
        let paid = Arc::new(Mutex::new(Vec::new()));
        let established = reciprocated
            .identity()
            .dashpay()
            .accept_contact_request_replying_in_kind(
                &incoming,
                &bob_signer,
                &bob_crypto,
                keep_entry(&paid),
            )
            .await
            .expect("the reply already sent is adopted");
        assert_eq!(established.contact_identity_id, alice.id());
        assert!(paid.lock().expect("paid").is_empty(), "nothing is paid");

        // Not reciprocated: a public reply, whose broadcast this mock refuses.
        let (_manager, fresh) = wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![]).await;
        add(Arc::clone(&fresh), vec![(true, incoming.clone())]).await;
        let paid = Arc::new(Mutex::new(Vec::new()));
        let result = fresh
            .identity()
            .dashpay()
            .accept_contact_request_replying_in_kind(
                &incoming,
                &bob_signer,
                &bob_crypto,
                keep_entry(&paid),
            )
            .await;
        assert!(
            matches!(&result, Err(error)
                if !matches!(error, PlatformWalletError::PrivateContactRequestNeedsPrivateReply(_))),
            "the public reply's error comes back: {result:?}"
        );
        assert!(paid.lock().expect("paid").is_empty(), "nothing is paid");

        // A private request from a sender the wallet holds no request from.
        let carol = identity(ALICE_PHRASE, [0xC1; 32]);
        let mut unknown = public_request(&carol, &bob, 5);
        unknown.core_height_created_at = 0;
        let paid = Arc::new(Mutex::new(Vec::new()));
        assert!(matches!(
            fresh
                .identity()
                .dashpay()
                .accept_contact_request_replying_in_kind(
                    &unknown,
                    &bob_signer,
                    &bob_crypto,
                    keep_entry(&paid),
                )
                .await,
            Err(PlatformWalletError::ContactRequestNotFound(sender)) if sender == carol.id()
        ));
        assert!(paid.lock().expect("paid").is_empty(), "nothing is paid");
    }

    /// A wallet restored from seed recovers the private requests it sent from
    /// the store alone, recording each as it recorded it when sending.
    #[tokio::test]
    async fn should_recover_a_sent_private_contact_request_from_the_store() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);

        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let kept = Arc::new(Mutex::new(Vec::new()));
        let sent = alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                append_entry(&alice_wallet, 0, vec![], &kept),
            )
            .await
            .expect("Alice sends the request");
        let entry = kept.lock().expect("kept entries").remove(0);

        // The restored wallet checks its own identity's keys as on chain.
        let (_restored_manager, restored) =
            wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![entry.to_vec()]).await;
        let report = restored
            .identity()
            .dashpay()
            .sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the restored wallet reads the store");
        assert_eq!(report.requests, vec![sent.clone()]);
        managed(&restored, ALICE, |managed| {
            assert_eq!(
                managed.dashpay().sent_contact_requests().get(&bob.id()),
                Some(&sent)
            );
        })
        .await;
    }

    /// A sync reports the requests it recorded: an ignored sender's request is
    /// opened but not recorded, so not reported; once the sender is no longer
    /// ignored, the store is read again and the request is.
    #[tokio::test]
    async fn should_report_only_the_requests_a_sync_recorded() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let kept = Arc::new(Mutex::new(Vec::new()));
        alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                append_entry(&alice_wallet, 0, vec![], &kept),
            )
            .await
            .expect("Alice sends the request");
        let entry = kept.lock().expect("kept entries").remove(0);

        let (_bob_manager, bob_wallet) =
            wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![entry.to_vec()]).await;
        let set_ignored = |ignored: bool| {
            let bob_wallet = Arc::clone(&bob_wallet);
            let alice_id = alice.id();
            let bob_id = bob.id();
            async move {
                let iw = bob_wallet.identity();
                let mut wm = iw.wallet_manager.write().await;
                let managed = wm
                    .get_wallet_info_mut(&bob_wallet.wallet_id())
                    .expect("wallet info")
                    .identity_manager
                    .managed_identity_mut(&bob_id)
                    .expect("Bob");
                if ignored {
                    managed.ignore_sender(&alice_id);
                } else {
                    managed.unignore_sender(&alice_id);
                }
            }
        };

        set_ignored(true).await;
        let report = bob_wallet
            .identity()
            .dashpay()
            .sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store");
        assert_eq!(report.requests, vec![], "an ignored sender's request");
        assert_eq!(report.rejected, vec![]);

        set_ignored(false).await;
        let report = bob_wallet
            .identity()
            .dashpay()
            .sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store again");
        assert_eq!(report.requests.len(), 1, "{:?}", report.requests);
        assert_eq!(report.requests[0].sender_id, alice.id());
        managed(&bob_wallet, BOB, |managed| {
            assert_eq!(
                managed.dashpay().incoming_request(&alice.id()),
                Some(&report.requests[0])
            );
        })
        .await;
    }

    /// One private request to a recipient is in flight at a time: one paid
    /// for but not read back, or whose payment is unconfirmed, keeps the next
    /// from being sent, until a sync reads it back; one whose payment failed
    /// does not.
    #[tokio::test]
    async fn should_send_one_private_request_to_a_recipient_at_a_time() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let view = alice_wallet.identity().dashpay();
        macro_rules! send {
            ($pay:expr) => {
                view.send_private_contact_request(
                    &alice.id(),
                    &bob.id(),
                    None,
                    AutoAcceptProofSource::None,
                    &alice_signer,
                    &alice_crypto,
                    $pay,
                )
                .await
            };
        }
        let pending = |result: &Result<ContactRequest, PlatformWalletError>| matches!(source_of(result), Err(PlatformWalletError::PrivateContactRequestPending(id)) if *id == bob.id());

        // A payment that definitely failed releases the recipient.
        let failed = send!(|_, _| std::future::ready(Err(
            PlatformWalletError::InvalidIdentityData("no notes".to_string())
        )));
        assert!(!pending(&failed), "{failed:?}");

        // Paid for, but the entry is not in the store yet: pending.
        let kept = Arc::new(Mutex::new(Vec::new()));
        let first = send!(keep_entry(&kept));
        assert!(pending(&first), "{first:?}");
        let entry = kept.lock().expect("kept").remove(0);

        // A second request is refused before anything is paid.
        let paid_again = Arc::new(Mutex::new(Vec::new()));
        let second = send!(keep_entry(&paid_again));
        assert!(pending(&second), "{second:?}");
        assert!(
            paid_again.lock().expect("paid").is_empty(),
            "nothing is paid twice"
        );

        // The store reads the entry back: settled and recorded.
        publish(&alice_wallet, 0, vec![entry.to_vec()]).await;
        view.sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("Alice reads the store");
        managed(&alice_wallet, ALICE, |managed| {
            assert!(!managed.dashpay().private_reply_pending(&bob.id()));
            assert!(managed.dashpay().outgoing_request(&bob.id()).is_some());
        })
        .await;
    }

    /// A payment whose execution is unconfirmed keeps the request pending.
    #[tokio::test]
    async fn should_keep_an_unconfirmed_private_request_pending() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let result = alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                |_, started: PaymentStarted| {
                    started.mark();
                    std::future::ready(Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                        operation: "private document create",
                        reason: "the proof fetch timed out".to_string(),
                    }))
                },
            )
            .await;
        assert!(matches!(
            result,
            Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
        ));
        managed(&alice_wallet, ALICE, |managed| {
            assert!(managed.dashpay().private_reply_pending(&bob.id()));
        })
        .await;
        // A public request now would publish the pair, whose private one may
        // already be on chain.
        assert!(matches!(
            alice_wallet
                .identity()
                .dashpay()
                .send_contact_request_with_external_signer(
                    &alice.id(),
                    &bob.id(),
                    None,
                    AutoAcceptProofSource::None,
                    &alice_signer,
                    &alice_crypto,
                )
                .await,
            Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                if recipient == bob.id()
        ));
    }

    /// A signer whose signatures never come, as a host's prompt the user never
    /// answers: it notes that it was asked.
    #[derive(Debug)]
    struct StalledSigner {
        inner: simple_signer::signer::SimpleSigner,
        asked: Arc<AtomicBool>,
    }

    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for StalledSigner {
        async fn sign(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            self.asked.store(true, Ordering::SeqCst);
            std::future::pending().await
        }

        async fn sign_create_witness(
            &self,
            key: &IdentityPublicKey,
            data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            self.inner.sign_create_witness(key, data).await
        }

        fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
            self.inner.can_sign_with(key)
        }
    }

    /// From now on, `wallet`'s mock SDK answers a fetch of `identity` with it
    /// when `known`, and fails it otherwise.
    async fn set_identity_known(wallet: &PlatformWallet, identity: &Identity, known: bool) {
        let mut sdk = (*wallet.identity().sdk).clone();
        let mut mock = sdk.mock();
        mock.remove_fetch_expectation::<Identity, _>(identity.id())
            .await;
        if known {
            mock.expect_fetch(identity.id(), Some(identity.clone()))
                .await
                .expect("identity expectation");
        }
    }

    /// Whether `wallet`'s identity `identity_id` holds a private request to
    /// `recipient` pending.
    async fn pending_to(
        wallet: &PlatformWallet,
        identity_id: [u8; 32],
        recipient: &Identity,
    ) -> bool {
        managed(wallet, identity_id, |managed| {
            managed.dashpay().private_reply_pending(&recipient.id())
        })
        .await
    }

    /// A signer counting the signatures it makes.
    #[derive(Debug)]
    struct CountingSigner {
        inner: simple_signer::signer::SimpleSigner,
        signed: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for CountingSigner {
        async fn sign(
            &self,
            key: &IdentityPublicKey,
            data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            self.signed.fetch_add(1, Ordering::SeqCst);
            self.inner.sign(key, data).await
        }
        async fn sign_create_witness(
            &self,
            key: &IdentityPublicKey,
            data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            self.inner.sign_create_witness(key, data).await
        }
        fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
            self.inner.can_sign_with(key)
        }
    }

    /// Answer `sender`'s DashPay identity contract nonce reads on `wallet`'s
    /// SDK with `nonce`, in place of an earlier answer.
    async fn expect_dashpay_nonce(wallet: &PlatformWallet, sender: &Identity, nonce: u64) {
        use dash_sdk::query_types::IdentityContractNonceFetcher;

        let mut sdk = (*wallet.identity().sdk).clone();
        let key = (
            sender.id(),
            dashpay_contract().expect("bundled DashPay").id(),
        );
        sdk.mock()
            .remove_fetch_expectation::<IdentityContractNonceFetcher, _>(key)
            .await;
        sdk.mock()
            .expect_fetch(key, Some(IdentityContractNonceFetcher(nonce)))
            .await
            .expect("the nonce read");
    }

    /// Answer the read of `sender`'s identity contract nonce for the key exchange contract
    /// on `wallet`'s SDK with `nonce`, which the key exchange a first contact writes takes.
    async fn expect_key_exchange_nonce(wallet: &PlatformWallet, sender: &Identity, nonce: u64) {
        use dash_sdk::query_types::IdentityContractNonceFetcher;

        let mut sdk = (*wallet.identity().sdk).clone();
        let key = (
            sender.id(),
            dpp::system_data_contracts::key_exchange_contract::ID,
        );
        sdk.mock()
            .remove_fetch_expectation::<IdentityContractNonceFetcher, _>(key)
            .await;
        sdk.mock()
            .expect_fetch(key, Some(IdentityContractNonceFetcher(nonce)))
            .await
            .expect("the nonce read");
    }

    /// Answer the read of the request from `sender` to `recipient` carrying
    /// `account_reference` on `wallet`'s SDK with `document`, `None` proving
    /// there is none.
    async fn expect_sent_request(
        wallet: &PlatformWallet,
        sender: &Identity,
        recipient: &Identity,
        account_reference: u32,
        document: Option<Document>,
    ) {
        use dash_sdk::query_types::Documents;
        use dpp::document::DocumentV0Getters;

        let mut sdk = (*wallet.identity().sdk).clone();
        let mut documents = Documents::new();
        if let Some(document) = document {
            documents.insert(document.id(), Some(document));
        }
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(
                sent_contact_request_query(
                    &sender.id(),
                    &recipient.id(),
                    account_reference,
                    dash_sdk::platform::dashpay::ContactRequestKind::Classical,
                )
                .expect("the query"),
                Some(documents),
            )
            .await
            .expect("the request read");
    }

    /// `sender`'s `contactRequest` document to `recipient` carrying
    /// `account_reference`, as Platform holds it.
    fn sent_request_document(
        sender: &Identity,
        recipient: &Identity,
        account_reference: u32,
    ) -> Document {
        Document::V0(DocumentV0 {
            id: Identifier::from([0x5E; 32]),
            owner_id: sender.id(),
            properties: BTreeMap::from([
                (
                    "toUserId".to_string(),
                    Value::Identifier(recipient.id().to_buffer()),
                ),
                ("senderKeyIndex".to_string(), Value::U32(ENCRYPTION_KEY_ID)),
                (
                    "recipientKeyIndex".to_string(),
                    Value::U32(DECRYPTION_KEY_ID),
                ),
                (
                    "accountReference".to_string(),
                    Value::U32(account_reference),
                ),
                ("encryptedPublicKey".to_string(), Value::Bytes(vec![7; 96])),
            ]),
            created_at: Some(BLOCK_TIME_MS),
            created_at_core_block_height: Some(100),
            ..Default::default()
        })
    }

    /// The unconfirmed public request from `sender` to `recipient` on
    /// `wallet`: its transition and account reference.
    async fn unconfirmed_to(
        wallet: &PlatformWallet,
        sender: [u8; 32],
        recipient: &Identity,
    ) -> Option<(StateTransition, u32)> {
        managed(wallet, sender, |managed| {
            managed
                .dashpay()
                .unconfirmed_public_request(&recipient.id())
                .map(|held| (held.transition.clone(), held.account_reference))
        })
        .await
    }

    /// How many times `transition`'s own bytes were broadcast on `wallet`'s
    /// SDK.
    async fn broadcasts_of(wallet: &PlatformWallet, transition: &StateTransition) -> usize {
        use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;

        let mut sdk = (*wallet.identity().sdk).clone();
        let request = transition
            .broadcast_request_for_state_transition()
            .expect("encodes");
        let count = sdk.mock().request_count(&request).await;
        count
    }

    /// Track `request` as received by its recipient on `wallet`.
    async fn track_incoming(wallet: &PlatformWallet, request: &ContactRequest) {
        let iw = wallet.identity();
        let mut wm = iw.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet.wallet_id())
            .expect("wallet info")
            .identity_manager
            .managed_identity_mut(&request.recipient_id)
            .expect("the recipient")
            .add_incoming_contact_request(request.clone(), &iw.persister)
            .expect("the incoming request");
    }

    /// A public accept whose broadcast may have been delivered reports the
    /// SDK's unconfirmed outcome (FFI code 20) and leaves its pair held as an
    /// unconfirmed public request, which the per-pair read reports apart from
    /// a private request pending. A public sync that cannot read the request
    /// leaves it held, and a second accept is refused with nothing signed.
    /// Proof ends it: the request proved on Platform is recorded as sent and
    /// the pair released; its nonce proved used, with no request on Platform
    /// at or above that height, releases the pair, and a fresh accept signs
    /// and submits again.
    #[tokio::test]
    async fn should_hold_an_unconfirmed_public_accept_until_proof_settles_it() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let signed = Arc::new(AtomicUsize::new(0));
        let alice_signer = CountingSigner {
            inner: signer(ALICE_PHRASE, &alice),
            signed: Arc::clone(&signed),
        };
        let request = public_request(&bob, &alice, 0);

        for recorded in [true, false] {
            let (_manager, alice_wallet) =
                classical_wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
            track_incoming(&alice_wallet, &request).await;
            expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
            let view = alice_wallet.identity().dashpay();

            let accepted = view
                .accept_contact_request_with_external_signer(&request, &alice_signer, &alice_crypto)
                .await;
            assert!(
                matches!(&accepted, Err(PlatformWalletError::Sdk(error))
                    if error.is_state_transition_result_unconfirmed()),
                "{accepted:?}"
            );
            assert!(view
                .public_contact_request_unconfirmed(&alice.id(), &bob.id())
                .await
                .expect("the read"));
            assert!(
                !view
                    .private_pair_held(&alice.id(), &bob.id())
                    .await
                    .expect("the read"),
                "no private request is pending"
            );
            let (_, reference) = unconfirmed_to(&alice_wallet, ALICE, &bob)
                .await
                .expect("held");

            // The sync cannot read the request: still held.
            let _ = view.sync_contact_requests_reporting().await;
            assert!(view
                .public_contact_request_unconfirmed(&alice.id(), &bob.id())
                .await
                .expect("the read"));
            let signatures = signed.load(Ordering::SeqCst);
            let again = view
                .accept_contact_request_with_external_signer(&request, &alice_signer, &alice_crypto)
                .await;
            assert!(
                matches!(source_of(&again), Err(PlatformWalletError::PublicContactRequestUnconfirmed(recipient))
                    if *recipient == bob.id()),
                "{again:?}"
            );
            assert_eq!(
                signed.load(Ordering::SeqCst),
                signatures,
                "nothing is signed"
            );

            if recorded {
                expect_sent_request(
                    &alice_wallet,
                    &alice,
                    &bob,
                    reference,
                    Some(sent_request_document(&alice, &bob, reference)),
                )
                .await;
                let _ = view.sync_contact_requests_reporting().await;
                assert!(!view
                    .public_contact_request_unconfirmed(&alice.id(), &bob.id())
                    .await
                    .expect("the read"));
                managed(&alice_wallet, ALICE, |managed| {
                    assert_eq!(
                        managed
                            .dashpay()
                            .outgoing_request(&bob.id())
                            .map(|request| request.account_reference),
                        Some(reference),
                        "recorded as sent"
                    );
                })
                .await;
            } else {
                // The nonce it took (4) is used, and no request is on Platform.
                expect_dashpay_nonce(&alice_wallet, &alice, 4).await;
                expect_sent_request(&alice_wallet, &alice, &bob, reference, None).await;
                let _ = view.sync_contact_requests_reporting().await;
                assert!(!view
                    .public_contact_request_unconfirmed(&alice.id(), &bob.id())
                    .await
                    .expect("the read"));
                managed(&alice_wallet, ALICE, |managed| {
                    assert!(managed.dashpay().outgoing_request(&bob.id()).is_none());
                })
                .await;
                let fresh = view
                    .accept_contact_request_with_external_signer(
                        &request,
                        &alice_signer,
                        &alice_crypto,
                    )
                    .await;
                assert!(
                    signed.load(Ordering::SeqCst) > signatures,
                    "a fresh accept signs: {fresh:?}"
                );
                assert!(
                    matches!(&fresh, Err(PlatformWalletError::Sdk(error))
                        if error.is_state_transition_result_unconfirmed()),
                    "this mock answers no broadcast: {fresh:?}"
                );
            }
        }
    }

    /// While an unconfirmed public request may still execute, a sync
    /// broadcasts its own signed bytes again and signs nothing. A nonce proved
    /// used above the height the read that missed its document was proved at
    /// does not release it: the request may have executed in between. Once
    /// that read is at or above the nonce's height, it does.
    #[tokio::test]
    async fn should_broadcast_an_unconfirmed_public_request_again_as_its_own_bytes() {
        use dash_sdk::query_types::{Documents, IdentityContractNonceFetcher};

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let signed = Arc::new(AtomicUsize::new(0));
        let alice_signer = CountingSigner {
            inner: signer(ALICE_PHRASE, &alice),
            signed: Arc::clone(&signed),
        };
        let (_manager, alice_wallet) =
            classical_wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
        let view = alice_wallet.identity().dashpay();
        let sent = view
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert!(
            matches!(&sent, Err(PlatformWalletError::Sdk(error))
                if error.is_state_transition_result_unconfirmed()),
            "{sent:?}"
        );
        let signatures = signed.load(Ordering::SeqCst);
        let (transition, reference) = unconfirmed_to(&alice_wallet, ALICE, &bob)
            .await
            .expect("held");
        expect_sent_request(&alice_wallet, &alice, &bob, reference, None).await;

        let before = broadcasts_of(&alice_wallet, &transition).await;
        assert!(before > 0, "the send broadcast it");
        let _ = view.sync_contact_requests_reporting().await;
        let after = broadcasts_of(&alice_wallet, &transition).await;
        assert!(after > before, "broadcast again");
        assert_eq!(signed.load(Ordering::SeqCst), signatures, "nothing signed");
        assert_eq!(
            unconfirmed_to(&alice_wallet, ALICE, &bob).await,
            Some((transition.clone(), reference)),
            "the same request stays held"
        );

        // Its nonce used at 10, the request read missing at 9 (within the
        // SDK's one-block tolerance, so not refused as stale): held, as the
        // request may have executed at 10, and as the nonce is used, not
        // broadcast again.
        expect_dashpay_nonce(&alice_wallet, &alice, 4).await;
        let mut sdk = (*alice_wallet.identity().sdk).clone();
        sdk.mock()
            .set_response_height_of::<IdentityContractNonceFetcher>(10)
            .set_response_height_of::<Documents>(9);
        let _ = view.sync_contact_requests_reporting().await;
        assert!(view
            .public_contact_request_unconfirmed(&alice.id(), &bob.id())
            .await
            .expect("the read"));
        assert_eq!(broadcasts_of(&alice_wallet, &transition).await, after);

        sdk.mock().set_response_height_of::<Documents>(10);
        let _ = view.sync_contact_requests_reporting().await;
        assert!(!view
            .public_contact_request_unconfirmed(&alice.id(), &bob.id())
            .await
            .expect("the read"));
    }

    /// An unconfirmed public request from Alice to Bob on a fresh wallet of
    /// hers, as a send whose broadcast may have been delivered leaves it: the
    /// wallet, its transition and its account reference.
    async fn unconfirmed_public_request(
        alice: &Identity,
        bob: &Identity,
        signer: &impl Signer<IdentityPublicKey>,
        crypto: &SeedCryptoProvider,
    ) -> (
        PlatformWalletManager<NoPersistence>,
        Arc<PlatformWallet>,
        StateTransition,
        u32,
    ) {
        unconfirmed_public_request_on(Arc::new(NoPersistence), alice, bob, signer, crypto).await
    }

    /// [`unconfirmed_public_request`] on the backend `persistence`.
    async fn unconfirmed_public_request_on<P: PlatformWalletPersistence + 'static>(
        persistence: Arc<P>,
        alice: &Identity,
        bob: &Identity,
        signer: &impl Signer<IdentityPublicKey>,
        crypto: &SeedCryptoProvider,
    ) -> (
        PlatformWalletManager<P>,
        Arc<PlatformWallet>,
        StateTransition,
        u32,
    ) {
        let (manager, alice_wallet) =
            classical_wallet_on(persistence, ALICE_PHRASE, alice, &[alice, bob], vec![]).await;
        expect_dashpay_nonce(&alice_wallet, alice, 3).await;
        let sent = alice_wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                signer,
                crypto,
            )
            .await;
        assert!(
            matches!(&sent, Err(PlatformWalletError::Sdk(error))
                if error.is_state_transition_result_unconfirmed()),
            "{sent:?}"
        );
        let (transition, reference) = unconfirmed_to(&alice_wallet, ALICE, bob)
            .await
            .expect("held");
        (manager, alice_wallet, transition, reference)
    }

    /// The bytes of an unconfirmed public request are broadcast again only
    /// where a public request to its recipient would still go out, and never
    /// by a private send: not once the recipient's request came privately,
    /// and not while the sender's read of the private store is rewound. The
    /// request stays held, and once that read reaches the store's end again
    /// its bytes go out.
    #[tokio::test]
    async fn should_broadcast_an_unconfirmed_public_request_again_only_while_its_pair_is_clear() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);

        for came_privately in [true, false] {
            let (_manager, alice_wallet, transition, reference) =
                unconfirmed_public_request(&alice, &bob, &alice_signer, &alice_crypto).await;
            // Not on Platform, and its nonce not used: it may still execute.
            expect_sent_request(&alice_wallet, &alice, &bob, reference, None).await;
            let view = alice_wallet.identity().dashpay();
            let sent_once = broadcasts_of(&alice_wallet, &transition).await;
            assert!(sent_once > 0, "the send broadcast it");

            // As a private send settles it: what proof allows, and no bytes.
            view.settle_unconfirmed_public_request(&alice.id(), &bob.id(), false)
                .await
                .expect("the reads");
            assert_eq!(
                broadcasts_of(&alice_wallet, &transition).await,
                sent_once,
                "a private send broadcasts nothing"
            );

            if came_privately {
                // Bob's request, read from the private store since.
                track_incoming(
                    &alice_wallet,
                    &ContactRequest::new(
                        bob.id(),
                        alice.id(),
                        ENCRYPTION_KEY_ID,
                        DECRYPTION_KEY_ID,
                        0,
                        vec![7; 96],
                        0,
                        BLOCK_TIME_MS,
                    ),
                )
                .await;
            } else {
                // A sender unignored since: the store is read again from 0.
                let iw = alice_wallet.identity();
                let mut wm = iw.wallet_manager.write().await;
                let managed = wm
                    .get_wallet_info_mut(&alice_wallet.wallet_id())
                    .expect("wallet info")
                    .identity_manager
                    .managed_identity_mut(&alice.id())
                    .expect("Alice");
                let carol = Identifier::from([9; 32]);
                managed.ignore_sender(&carol);
                managed.unignore_sender(&carol);
                assert!(managed.dashpay().private_store_read_rewound());
            }
            let _ = view.sync_contact_requests_reporting().await;
            assert_eq!(
                broadcasts_of(&alice_wallet, &transition).await,
                sent_once,
                "not broadcast again ({came_privately})"
            );
            assert_eq!(
                unconfirmed_to(&alice_wallet, ALICE, &bob).await,
                Some((transition.clone(), reference)),
                "the request stays held ({came_privately})"
            );

            if !came_privately {
                view.sync_private_contact_requests(&alice_crypto, 4)
                    .await
                    .expect("the store is read to its end again");
                let _ = view.sync_contact_requests_reporting().await;
                assert!(
                    broadcasts_of(&alice_wallet, &transition).await > sent_once,
                    "broadcast again once the read is at the store's end"
                );
            }
        }
    }

    /// One public send holds a pair at a time: while one is being sent, a
    /// second to the same recipient is refused with nothing signed, and the
    /// first's release frees the pair.
    #[tokio::test]
    async fn should_refuse_a_second_public_send_while_one_is_being_sent() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let signed = Arc::new(AtomicUsize::new(0));
        let alice_signer = CountingSigner {
            inner: signer(ALICE_PHRASE, &alice),
            signed: Arc::clone(&signed),
        };
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
        let view = alice_wallet.identity().dashpay();

        let first = view
            .claim_public_pair(&alice.id(), &bob.id(), false, false)
            .await
            .expect("claimed")
            .expect("a claim");
        let second = view
            .claim_public_pair(&alice.id(), &bob.id(), false, false)
            .await;
        assert!(
            matches!(
                source_of(&second),
                Err(PlatformWalletError::PublicContactRequestUnconfirmed(recipient))
                    if *recipient == bob.id()
            ),
            "{:?}",
            second.err()
        );
        // The earlier send blocks this one: nothing was signed for it, so it
        // is `NotSent`, and not retryable until the earlier one settles.
        let blocked = second.as_ref().err().expect("refused");
        assert_eq!(blocked.payment_delivery(), crate::PaymentDelivery::NotSent);
        assert!(!blocked.is_retryable());
        let sent = view
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert!(
            matches!(
                source_of(&sent),
                Err(PlatformWalletError::PublicContactRequestUnconfirmed(recipient))
                    if *recipient == bob.id()
            ),
            "{sent:?}"
        );
        assert_eq!(signed.load(Ordering::SeqCst), 0, "nothing is signed");
        managed(&alice_wallet, ALICE, |managed| {
            assert!(
                managed.dashpay().public_contact_request_claimed(&bob.id()),
                "the first send's claim stays"
            );
        })
        .await;

        first.release().await;
        let third = view
            .claim_public_pair(&alice.id(), &bob.id(), false, false)
            .await;
        assert!(
            matches!(third, Ok(Some(_))),
            "the pair is free once the first send ends: {:?}",
            third.err()
        );
    }

    /// The DashPay contract read that prepares a public request fails before a
    /// key is chosen or anything is signed, so the request was not sent.
    #[tokio::test]
    async fn should_class_a_failed_dashpay_contract_read_as_not_sent() {
        /// Holds DashPay for the private store read, the first lookup, and
        /// fails every lookup after it.
        struct FailsAfterTheStoreRead {
            dashpay: Arc<DataContract>,
            answered: AtomicBool,
        }
        impl ContextProvider for FailsAfterTheStoreRead {
            fn get_data_contract(
                &self,
                _id: &Identifier,
                _platform_version: &PlatformVersion,
            ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
                if self.answered.swap(true, Ordering::SeqCst) {
                    Err(ContextProviderError::Generic(
                        "contract store offline".into(),
                    ))
                } else {
                    Ok(Some(Arc::clone(&self.dashpay)))
                }
            }

            fn get_token_configuration(
                &self,
                _token_id: &Identifier,
            ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
                Ok(None)
            }

            fn get_quorum_public_key(
                &self,
                _quorum_type: u32,
                _quorum_hash: [u8; 32],
                _core_chain_locked_height: u32,
            ) -> Result<[u8; 48], ContextProviderError> {
                Err(ContextProviderError::Config(
                    "no quorum keys in this test".into(),
                ))
            }

            fn get_platform_activation_height(&self) -> Result<u32, ContextProviderError> {
                Ok(1)
            }
        }

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let signed = Arc::new(AtomicUsize::new(0));
        let alice_signer = CountingSigner {
            inner: signer(ALICE_PHRASE, &alice),
            signed: Arc::clone(&signed),
        };
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        alice_wallet
            .identity()
            .sdk
            .set_context_provider(FailsAfterTheStoreRead {
                dashpay: dashpay_contract().expect("bundled DashPay"),
                answered: AtomicBool::new(false),
            })
            .expect("a mock SDK takes any provider");

        let error = alice_wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::Sdk(dash_sdk::Error::ContextProviderError(
                    ContextProviderError::Generic(_)
                ))
            ),
            "{error:?}"
        );
        assert_eq!(
            error.payment_delivery(),
            crate::PaymentDelivery::NotSent,
            "{error:?}"
        );
        assert_eq!(signed.load(Ordering::SeqCst), 0, "nothing is signed");
    }

    /// A send retried after an unconfirmed outcome, once its request is on
    /// Platform, records that request and returns it as the one sent, with
    /// nothing signed or broadcast: it does not build a request past the one
    /// it just recorded.
    #[tokio::test]
    async fn should_return_the_unconfirmed_request_a_retry_finds_on_platform() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let signed = Arc::new(AtomicUsize::new(0));
        let alice_signer = CountingSigner {
            inner: signer(ALICE_PHRASE, &alice),
            signed: Arc::clone(&signed),
        };
        let (_manager, alice_wallet, transition, reference) =
            unconfirmed_public_request(&alice, &bob, &alice_signer, &alice_crypto).await;
        let view = alice_wallet.identity().dashpay();
        let signatures = signed.load(Ordering::SeqCst);
        let broadcasts = broadcasts_of(&alice_wallet, &transition).await;

        expect_sent_request(
            &alice_wallet,
            &alice,
            &bob,
            reference,
            Some(sent_request_document(&alice, &bob, reference)),
        )
        .await;
        let retried = view
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await
            .expect("the request it sent");
        assert_eq!(retried.account_reference, reference);
        assert_eq!(
            signed.load(Ordering::SeqCst),
            signatures,
            "nothing is signed"
        );
        assert_eq!(
            broadcasts_of(&alice_wallet, &transition).await,
            broadcasts,
            "nothing is broadcast"
        );
        assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());
        managed(&alice_wallet, ALICE, |managed| {
            assert_eq!(
                managed
                    .dashpay()
                    .outgoing_request(&bob.id())
                    .map(|request| request.account_reference),
                Some(reference),
                "recorded as sent"
            );
        })
        .await;
    }

    /// A settle that found its request on Platform records it only while its
    /// own hold still stands. One whose reads came back after another settle
    /// of the hold recorded the request and released it records nothing: it
    /// answers that request while it is the one tracked, and nothing once a
    /// request sent since is, which the older one is not recorded over.
    #[tokio::test]
    async fn should_record_nothing_from_a_settle_whose_hold_was_settled_meanwhile() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);

        for sent_since in [true, false] {
            let (_manager, alice_wallet, _transition, reference) =
                unconfirmed_public_request(&alice, &bob, &alice_signer, &alice_crypto).await;
            expect_sent_request(
                &alice_wallet,
                &alice,
                &bob,
                reference,
                Some(sent_request_document(&alice, &bob, reference)),
            )
            .await;
            let view = alice_wallet.identity().dashpay();

            // Its reads done, the settle waits at the lifecycle gate, here
            // held as a removal holds it: what follows happens between its
            // reads and its recording.
            let gate = alice_wallet.generation().teardown_guard().await;
            let (alice_id, bob_id) = (alice.id(), bob.id());
            let mut settling =
                Box::pin(view.settle_unconfirmed_public_request(&alice_id, &bob_id, true));
            assert!(
                tokio::time::timeout(Duration::from_millis(300), &mut settling)
                    .await
                    .is_err(),
                "the settle waits at the gate"
            );
            {
                let iw = alice_wallet.identity();
                let mut wm = iw.wallet_manager.write().await;
                let managed = wm
                    .get_wallet_info_mut(&alice_wallet.wallet_id())
                    .expect("wallet info")
                    .identity_manager
                    .managed_identity_mut(&alice_id)
                    .expect("the sender");
                let attempt = managed
                    .dashpay()
                    .unconfirmed_public_request(&bob_id)
                    .expect("held")
                    .attempt;
                // As another settle of the hold leaves it.
                managed
                    .add_sent_contact_request(
                        public_request(&alice, &bob, reference),
                        &iw.persister,
                    )
                    .expect("recorded");
                managed.settle_unconfirmed_public_request(&bob_id, attempt);
                if sent_since {
                    // As a send since leaves it: a rotation past that request.
                    managed
                        .add_sent_contact_request(
                            public_request(&alice, &bob, reference + 1),
                            &iw.persister,
                        )
                        .expect("recorded");
                }
            }
            drop(gate);

            let settled = settling.await.expect("the reads");
            let tracked = if sent_since { reference + 1 } else { reference };
            assert_eq!(
                settled.map(|request| request.account_reference),
                (!sent_since).then_some(reference),
                "sent since: {sent_since}"
            );
            managed(&alice_wallet, ALICE, |managed| {
                assert_eq!(
                    managed
                        .dashpay()
                        .outgoing_request(&bob_id)
                        .map(|request| request.account_reference),
                    Some(tracked),
                    "sent since: {sent_since}"
                );
            })
            .await;
        }
    }

    /// A settle that finds its held request on Platform does not record it
    /// over a newer request the wallet tracks, as a sweep read in one that
    /// another device of the identity sent while the hold stood: the hold is
    /// released, the newer request stays tracked, and nothing is answered as
    /// recorded.
    #[tokio::test]
    async fn should_keep_a_newer_tracked_request_when_a_settle_finds_the_held_one() {
        use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet, _transition, reference) =
            unconfirmed_public_request(&alice, &bob, &alice_signer, &alice_crypto).await;
        expect_sent_request(
            &alice_wallet,
            &alice,
            &bob,
            reference,
            Some(sent_request_document(&alice, &bob, reference)),
        )
        .await;
        // As a sweep reads in a rotation past the held request.
        let newer = reference + (1 << ACCOUNT_REFERENCE_VERSION_SHIFT);
        {
            let iw = alice_wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&alice_wallet.wallet_id())
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&alice.id())
                .expect("the sender")
                .add_sent_contact_request(public_request(&alice, &bob, newer), &iw.persister)
                .expect("recorded");
        }
        assert!(
            unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_some(),
            "the older request is held still"
        );

        let settled = alice_wallet
            .identity()
            .dashpay()
            .settle_unconfirmed_public_request(&alice.id(), &bob.id(), true)
            .await
            .expect("the reads");

        assert_eq!(settled, None, "nothing recorded");
        assert!(
            unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none(),
            "the hold is released"
        );
        managed(&alice_wallet, ALICE, |managed| {
            assert_eq!(
                managed
                    .dashpay()
                    .outgoing_request(&bob.id())
                    .map(|request| request.account_reference),
                Some(newer),
                "the newer request stays tracked"
            );
        })
        .await;
    }

    /// A request recorded as sent is not recorded over a newer one the wallet
    /// tracks for the pair, as a sweep read in one that another device of the
    /// identity sent while this one was being looked up or broadcast: the
    /// newer request stays tracked and is answered as the request sent. One
    /// that is not older is recorded.
    #[tokio::test]
    async fn should_keep_a_newer_tracked_request_when_an_older_one_is_recorded_as_sent() {
        use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let manager = manager_on(Arc::new(NoPersistence)).await;
        let wallet = create_holding(&manager, ALICE_PHRASE, &alice).await;
        let xpub = alice_crypto
            .receiving_xpub(&"m/9'/1'/15'/0'".parse::<DerivationPath>().expect("a path"))
            .await
            .expect("an xpub");
        let older = 7;
        let newer = older + (1 << ACCOUNT_REFERENCE_VERSION_SHIFT);
        let newest = older + (2 << ACCOUNT_REFERENCE_VERSION_SHIFT);
        // As a sweep reads in a rotation past the request being recorded.
        {
            let iw = wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet.wallet_id())
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&alice.id())
                .expect("the sender")
                .add_sent_contact_request(public_request(&alice, &bob, newer), &iw.persister)
                .expect("recorded");
        }
        let tracked = |wallet: Arc<PlatformWallet>| async move {
            managed(&wallet, ALICE, |managed| {
                managed
                    .dashpay()
                    .outgoing_request(&Identifier::from(BOB))
                    .map(|request| request.account_reference)
            })
            .await
        };
        let view = wallet.identity().dashpay();

        let answered = view
            .record_sent_contact_request(
                &alice.id(),
                &bob.id(),
                public_request(&alice, &bob, older),
                0,
                xpub,
            )
            .await
            .expect("answered");
        assert_eq!(
            answered.account_reference, newer,
            "the tracked request is the request sent"
        );
        assert_eq!(
            tracked(Arc::clone(&wallet)).await,
            Some(newer),
            "the newer request stays tracked"
        );

        let answered = view
            .record_sent_contact_request(
                &alice.id(),
                &bob.id(),
                public_request(&alice, &bob, newest),
                0,
                xpub,
            )
            .await
            .expect("recorded");
        assert_eq!(answered.account_reference, newest);
        assert_eq!(
            tracked(wallet).await,
            Some(newest),
            "one that is not older is recorded"
        );
    }

    /// Every flush of the records under a wallet id is counted in one place,
    /// whichever handle makes it: one through the handle of a wallet removed
    /// since, failing for good, drops what its same-id successor had
    /// buffered, and the successor then vouches for nothing it stored. A
    /// wallet created under the id after that starts from what is on disk.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_count_a_removed_wallets_flush_against_its_successor() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let persistence = RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        );
        let manager = manager_on(Arc::clone(&persistence)).await;
        let first = create_holding(&manager, ALICE_PHRASE, &alice).await;
        let wallet_id = first.wallet_id();
        manager.remove_wallet(&wallet_id).await.expect("removed");
        let successor = create_holding(&manager, ALICE_PHRASE, &alice).await;
        assert_eq!(successor.wallet_id(), wallet_id);
        assert!(!successor.persister().buffered_writes_lost());

        persistence
            .flush_fails_fatally
            .store(true, Ordering::SeqCst);
        assert!(first.flush_persist().is_err());
        persistence
            .flush_fails_fatally
            .store(false, Ordering::SeqCst);

        assert!(
            successor.persister().buffered_writes_lost(),
            "the flush dropped the one buffer the id's records share"
        );
        assert!(matches!(
            successor.persister().flush_durably(),
            Err(NotDurable::Lost)
        ));

        manager.remove_wallet(&wallet_id).await.expect("removed");
        let later = create_holding(&manager, ALICE_PHRASE, &alice).await;
        assert!(!later.persister().buffered_writes_lost());
        assert!(later.persister().flush_durably().is_ok());
    }

    /// A handle taken before its wallet was removed and created again under
    /// its id registers no contact account on the replacement, whose own
    /// handle does.
    #[tokio::test]
    async fn should_register_no_contact_account_on_a_replacement_from_a_stale_handle() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let manager = manager_on(Arc::new(NoPersistence)).await;
        let first = create_holding(&manager, ALICE_PHRASE, &alice).await;
        let wallet_id = first.wallet_id();
        let stale = first.identity().dashpay();
        manager.remove_wallet(&wallet_id).await.expect("removed");
        let again = create_holding(&manager, ALICE_PHRASE, &alice).await;
        assert_eq!(again.wallet_id(), wallet_id);
        let xpub = alice_crypto
            .receiving_xpub(&"m/9'/1'/15'/0'".parse::<DerivationPath>().expect("a path"))
            .await
            .expect("an xpub");
        let registered = |wallet: Arc<PlatformWallet>| async move {
            let iw = wallet.identity();
            let wm = iw.wallet_manager.read().await;
            wm.get_wallet_info(&wallet.wallet_id())
                .expect("wallet info")
                .core_wallet
                .accounts
                .dashpay_receival_accounts
                .contains_key(&DashpayAccountKey {
                    index: ChildIndex::ZERO,
                    user_identity_id: ALICE,
                    friend_identity_id: BOB,
                })
        };

        let refused = stale
            .register_contact_account(&alice.id(), &bob.id(), 0, xpub)
            .await;
        assert!(
            matches!(refused, Err(PlatformWalletError::WalletNotFound(_))),
            "{refused:?}"
        );
        assert!(
            !registered(Arc::clone(&again)).await,
            "the replacement is given no account"
        );

        again
            .identity()
            .dashpay()
            .register_contact_account(&alice.id(), &bob.id(), 0, xpub)
            .await
            .expect("registered by its own handle");
        assert!(registered(again).await);
    }

    /// A private request paid for on a wallet removed, and created again
    /// under its id, before the send read it back is reported pending, not
    /// failed: the payment went out.
    #[tokio::test]
    async fn should_report_a_paid_private_request_pending_once_its_wallet_is_replaced() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let persistence = RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        );
        let manager = manager_on(Arc::clone(&persistence)).await;
        #[cfg(feature = "shielded")]
        let _store = {
            let dir = tempfile::tempdir().expect("temporary shielded store");
            manager
                .configure_shielded(dir.path().join("tree.sqlite"))
                .await
                .expect("the shielded store is configured");
            dir
        };
        let first = create_holding(&manager, ALICE_PHRASE, &alice).await;
        let wallet_id = first.wallet_id();
        // The payment goes out, and the wallet is replaced before it returns.
        let replacing = |_entry: BinaryData, started: PaymentStarted| {
            let (manager, alice) = (&manager, &alice);
            async move {
                started.mark();
                manager.remove_wallet(&wallet_id).await.expect("removed");
                let again = create_holding(manager, ALICE_PHRASE, alice).await;
                assert_eq!(again.wallet_id(), wallet_id);
                Ok(ResponseMetadata {
                    time_ms: BLOCK_TIME_MS,
                    ..Default::default()
                })
            }
        };
        let sent = first
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                replacing,
            )
            .await;
        assert!(
            matches!(
                source_of(&sent),
                Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                    if *recipient == bob.id()
            ),
            "{sent:?}"
        );
        // Paid for, so never `NotSent`: the payment may execute.
        let pending = sent.as_ref().expect_err("pending");
        assert_eq!(
            pending.payment_delivery(),
            crate::PaymentDelivery::MaybeSent
        );
        assert!(!pending.is_retryable());
    }

    /// A send retried after an unconfirmed outcome, whose request is on
    /// Platform but whose receiving account cannot be registered, still
    /// returns the request it recorded, with nothing signed or broadcast: the
    /// account is left to the next sync, and is no reason to send again.
    #[tokio::test]
    async fn should_return_the_recorded_request_when_its_receiving_account_is_not_registered() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let signed = Arc::new(AtomicUsize::new(0));
        let alice_signer = CountingSigner {
            inner: signer(ALICE_PHRASE, &alice),
            signed: Arc::clone(&signed),
        };
        let persistence = RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        );
        let (_manager, alice_wallet, transition, reference) = unconfirmed_public_request_on(
            Arc::clone(&persistence),
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
        )
        .await;
        let view = alice_wallet.identity().dashpay();
        let signatures = signed.load(Ordering::SeqCst);
        let broadcasts = broadcasts_of(&alice_wallet, &transition).await;

        expect_sent_request(
            &alice_wallet,
            &alice,
            &bob,
            reference,
            Some(sent_request_document(&alice, &bob, reference)),
        )
        .await;
        persistence.accounts_fail.store(true, Ordering::SeqCst);
        let retried = view
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await
            .expect("the request it recorded");
        assert_eq!(retried.account_reference, reference);
        assert_eq!(
            signed.load(Ordering::SeqCst),
            signatures,
            "nothing is signed"
        );
        assert_eq!(
            broadcasts_of(&alice_wallet, &transition).await,
            broadcasts,
            "nothing is broadcast"
        );
        assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());
        let iw = alice_wallet.identity();
        let wm = iw.wallet_manager.read().await;
        assert!(
            !wm.get_wallet_info(&alice_wallet.wallet_id())
                .expect("wallet info")
                .core_wallet
                .accounts
                .dashpay_receival_accounts
                .contains_key(&DashpayAccountKey {
                    index: ChildIndex::ZERO,
                    user_identity_id: ALICE,
                    friend_identity_id: BOB,
                }),
            "its account waits for the next sync"
        );
    }

    /// While its wallet is being removed, an unconfirmed public request is
    /// not broadcast again: the settling takes the wallet generation's
    /// lifecycle gate before it checks that the request may go out, and
    /// keeps it through the dispatch.
    #[tokio::test]
    async fn should_not_broadcast_a_held_request_again_while_its_wallet_is_being_removed() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet, transition, reference) =
            unconfirmed_public_request(&alice, &bob, &alice_signer, &alice_crypto).await;
        expect_sent_request(&alice_wallet, &alice, &bob, reference, None).await;
        let view = alice_wallet.identity().dashpay();
        let sent_once = broadcasts_of(&alice_wallet, &transition).await;

        // As a removal holds it.
        let removal = alice_wallet.generation().teardown_guard().await;
        let (alice_id, bob_id) = (alice.id(), bob.id());
        let mut settling =
            Box::pin(view.settle_unconfirmed_public_request(&alice_id, &bob_id, true));
        assert!(
            tokio::time::timeout(Duration::from_millis(300), &mut settling)
                .await
                .is_err(),
            "the settling waits for the removal"
        );
        assert_eq!(
            broadcasts_of(&alice_wallet, &transition).await,
            sent_once,
            "nothing is broadcast while the wallet is being removed"
        );

        drop(removal);
        settling.await.expect("the reads");
        assert!(
            broadcasts_of(&alice_wallet, &transition).await > sent_once,
            "broadcast again once the gate is free"
        );
    }

    /// A hold on unrestored private payments that is being raised while an
    /// unconfirmed public request's repeat broadcast is in flight waits for
    /// that broadcast, and a repeat broadcast that begins once the raise is
    /// waiting waits for the hold and then finds it: its bytes do not go out.
    /// So no repeat broadcast is decided while the hold is down and
    /// dispatched once it is up.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_not_broadcast_a_held_request_again_once_a_hold_being_raised_stands() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet, transition, reference) =
            unconfirmed_public_request(&alice, &bob, &alice_signer, &alice_crypto).await;
        expect_sent_request(&alice_wallet, &alice, &bob, reference, None).await;
        let view = alice_wallet.identity().dashpay();
        let persister = alice_wallet.persister().clone();
        persister.private_payments_restored();
        let sent_once = broadcasts_of(&alice_wallet, &transition).await;

        // As another held request's repeat broadcast, mid-dispatch.
        let dispatching = persister.held_request_dispatch().await;
        let mut raising = Box::pin(persister.hold_until_private_payments_restored());
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut raising)
                .await
                .is_err(),
            "the raise waits for the dispatch in flight"
        );
        assert!(!persister.private_payments_unrestored());

        // A repeat broadcast that begins now is ordered after the raise.
        let (alice_id, bob_id) = (alice.id(), bob.id());
        let mut settling =
            Box::pin(view.settle_unconfirmed_public_request(&alice_id, &bob_id, true));
        assert!(
            tokio::time::timeout(Duration::from_millis(300), &mut settling)
                .await
                .is_err(),
            "the settling waits for the hold being raised"
        );
        assert_eq!(broadcasts_of(&alice_wallet, &transition).await, sent_once);

        drop(dispatching);
        raising.await;
        assert!(persister.private_payments_unrestored(), "the hold stands");
        settling.await.expect("the reads");
        assert_eq!(
            broadcasts_of(&alice_wallet, &transition).await,
            sent_once,
            "nothing is broadcast once the hold stands"
        );
    }

    /// An accept whose wallet is removed and created again under its id
    /// while the accept derives its receiving key, after it adopted the
    /// request on its own generation, answers that its wallet is gone. It
    /// does not answer with the contact the replacement holds for the pair.
    #[tokio::test]
    async fn should_not_answer_an_accept_with_a_replacement_wallets_contact() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let incoming = public_request(&alice, &bob, 3);
        let reciprocated = |wallet: Arc<PlatformWallet>| {
            let (incoming, reply) = (incoming.clone(), public_request(&bob, &alice, 4));
            async move {
                let iw = wallet.identity();
                let mut wm = iw.wallet_manager.write().await;
                let managed = wm
                    .get_wallet_info_mut(&wallet.wallet_id())
                    .expect("wallet info")
                    .identity_manager
                    .managed_identity_mut(&Identifier::from(BOB))
                    .expect("Bob");
                managed
                    .add_incoming_contact_request(incoming, &iw.persister)
                    .expect("incoming request");
                managed
                    .add_sent_contact_request(reply, &iw.persister)
                    .expect("sent request");
            }
        };
        let (manager, first) = wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![]).await;
        let wallet_id = first.wallet_id();
        reciprocated(Arc::clone(&first)).await;

        let reached = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        // The second derivation, the one for the receiving account, which
        // follows the adoption on the accept's own generation: the first
        // checks the provider's seed before the store is read.
        let mut pausing = HookedCrypto::new(BOB_PHRASE);
        pausing.before_receiving_xpub =
            Some(pause_on_call(2, Arc::clone(&reached), Arc::clone(&release)));

        let view = first.identity().dashpay();
        let accept =
            view.accept_contact_request_with_external_signer(&incoming, &bob_signer, &pausing);
        let replace = async {
            reached.notified().await;
            manager.remove_wallet(&wallet_id).await.expect("removed");
            let again = create_holding(&manager, BOB_PHRASE, &bob).await;
            assert_eq!(again.wallet_id(), wallet_id);
            // The replacement holds the same contact.
            reciprocated(Arc::clone(&again)).await;
            release.notify_one();
            again
        };
        let (accepted, again) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(accept, replace)
        })
        .await
        .expect("the accept reaches its receiving key");

        managed(&again, BOB, |managed| {
            assert!(
                managed
                    .dashpay()
                    .established_contacts()
                    .contains_key(&alice.id()),
                "the replacement holds the contact"
            );
        })
        .await;
        assert!(
            matches!(accepted, Err(PlatformWalletError::WalletNotFound(_))),
            "{accepted:?}"
        );
    }

    /// A handle taken before its wallet was removed and created again under
    /// its id completes no external account registration on the replacement:
    /// it stamps no outbound-account marker, stores no label, and its
    /// registration is refused as not found before anything is read from the
    /// replacement's accounts. The replacement's own handle does all three.
    #[tokio::test]
    async fn should_complete_no_external_account_on_a_replacement_from_a_stale_handle() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let manager = manager_on(RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        ))
        .await;
        let first = create_holding(&manager, ALICE_PHRASE, &alice).await;
        let wallet_id = first.wallet_id();
        let stale = first.identity().dashpay();
        manager.remove_wallet(&wallet_id).await.expect("removed");
        let again = create_holding(&manager, ALICE_PHRASE, &alice).await;
        assert_eq!(again.wallet_id(), wallet_id);

        // Bob is a contact of the replacement, his request carrying a label.
        let shared = [0x55u8; 32];
        let mut incoming = public_request(&bob, &alice, 0);
        incoming.encrypted_account_label = Some(platform_encryption::encrypt_account_label(
            &shared,
            &[0x11u8; 16],
            "Main wallet",
        ));
        let payload = incoming.encrypted_public_key.clone();
        {
            let iw = again.identity();
            let mut wm = iw.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&alice.id())
                .expect("Alice");
            managed
                .add_sent_contact_request(public_request(&alice, &bob, 0), &iw.persister)
                .expect("sent request");
            managed
                .add_incoming_contact_request(incoming, &iw.persister)
                .expect("incoming request");
        }
        let completed = |wallet: Arc<PlatformWallet>| async move {
            managed(&wallet, ALICE, |managed| {
                let contact = managed
                    .dashpay()
                    .established_contacts()
                    .get(&Identifier::from(BOB))
                    .expect("established");
                (
                    contact.external_account_reference,
                    contact.contact_account_label.clone(),
                )
            })
            .await
        };

        stale
            .note_external_account_registered(&alice.id(), &bob.id(), &payload)
            .await;
        stale
            .store_contact_account_label(&alice.id(), &bob.id(), &shared)
            .await;
        assert_eq!(
            completed(Arc::clone(&again)).await,
            (None, None),
            "the replacement keeps its own marker and label"
        );
        let refused = stale
            .register_external_contact_account(
                &alice.id(),
                &bob,
                &payload,
                zeroize::Zeroizing::new(shared),
            )
            .await;
        assert!(
            matches!(
                refused,
                Err(RegisterExternalError::Transient(
                    PlatformWalletError::WalletNotFound(_)
                ))
            ),
            "refused before the payload is opened"
        );

        let live = again.identity().dashpay();
        live.note_external_account_registered(&alice.id(), &bob.id(), &payload)
            .await;
        live.store_contact_account_label(&alice.id(), &bob.id(), &shared)
            .await;
        assert_eq!(
            completed(again).await,
            (Some(0), Some("Main wallet".to_string())),
            "completed by its own handle"
        );
    }

    /// A handle taken before its wallet was removed and created again under
    /// its id breaks no payment channel on the replacement: the fault its
    /// work found was found for the wallet it was taken from. The
    /// replacement's own handle does.
    #[tokio::test]
    async fn should_break_no_channel_on_a_replacement_from_a_stale_handle() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let manager = manager_on(RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        ))
        .await;
        let first = create_holding(&manager, ALICE_PHRASE, &alice).await;
        let wallet_id = first.wallet_id();
        let stale = first.identity().dashpay();
        manager.remove_wallet(&wallet_id).await.expect("removed");
        let again = create_holding(&manager, ALICE_PHRASE, &alice).await;
        assert_eq!(again.wallet_id(), wallet_id);

        // Bob is a contact of the replacement.
        {
            let iw = again.identity();
            let mut wm = iw.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&alice.id())
                .expect("Alice");
            managed
                .add_sent_contact_request(public_request(&alice, &bob, 0), &iw.persister)
                .expect("sent request");
            managed
                .add_incoming_contact_request(public_request(&bob, &alice, 0), &iw.persister)
                .expect("incoming request");
        }
        let incoming = public_request(&bob, &alice, 0);
        let raised_for = ChannelFaultRequest {
            encrypted_public_key: &incoming.encrypted_public_key,
            sender_key_index: incoming.sender_key_index,
            recipient_key_index: incoming.recipient_key_index,
            key_exchange_id: incoming.key_exchange_id,
        };
        let broken = |wallet: Arc<PlatformWallet>| async move {
            managed(&wallet, ALICE, |managed| {
                managed
                    .dashpay()
                    .established_contacts()
                    .get(&Identifier::from(BOB))
                    .expect("established")
                    .payment_channel_broken
            })
            .await
        };

        stale
            .mark_contact_channel_broken(&alice.id(), &bob.id(), raised_for)
            .await;
        assert!(
            !broken(Arc::clone(&again)).await,
            "the replacement's channel is its own to judge"
        );

        again
            .identity()
            .dashpay()
            .mark_contact_channel_broken(&alice.id(), &bob.id(), raised_for)
            .await;
        assert!(broken(again).await, "broken by its own handle");
    }

    /// A fault found on a request the contact has since replaced (a late
    /// failure opening an old key exchange, after a newer request was
    /// installed and built) does not mark the newer request's channel broken.
    /// A fault found on the current request does.
    #[tokio::test]
    async fn should_break_no_channel_for_a_fault_of_a_replaced_request() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let manager = manager_on(RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        ))
        .await;
        let wallet = create_holding(&manager, ALICE_PHRASE, &alice).await;
        let wallet_id = wallet.wallet_id();
        let old = {
            let mut request = public_request(&bob, &alice, 0);
            request.key_exchange_id = Some(Identifier::from([0x41; 32]));
            request
        };
        let newer = {
            let mut request = public_request(&bob, &alice, 1);
            request.encrypted_public_key = vec![8; 96];
            request.key_exchange_id = Some(Identifier::from([0x42; 32]));
            request
        };
        {
            let iw = wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&alice.id())
                .expect("Alice");
            managed
                .add_sent_contact_request(public_request(&alice, &bob, 0), &iw.persister)
                .expect("sent request");
            managed
                .add_incoming_contact_request(old.clone(), &iw.persister)
                .expect("incoming request");
            // The contact replaced its request while a drain of the old one
            // was still opening the old exchange
            managed
                .established_contact_mut(&bob.id())
                .expect("established")
                .incoming_request = newer.clone();
        }
        let broken = || async {
            managed(&wallet, ALICE, |managed| {
                managed
                    .dashpay()
                    .established_contacts()
                    .get(&Identifier::from(BOB))
                    .expect("established")
                    .payment_channel_broken
            })
            .await
        };
        let dashpay = wallet.identity().dashpay();

        dashpay
            .mark_contact_channel_broken(
                &alice.id(),
                &bob.id(),
                ChannelFaultRequest {
                    encrypted_public_key: &old.encrypted_public_key,
                    sender_key_index: old.sender_key_index,
                    recipient_key_index: old.recipient_key_index,
                    key_exchange_id: old.key_exchange_id,
                },
            )
            .await;
        assert!(!broken().await, "the old request's fault is dropped");

        dashpay
            .mark_contact_channel_broken(
                &alice.id(),
                &bob.id(),
                ChannelFaultRequest {
                    encrypted_public_key: &newer.encrypted_public_key,
                    sender_key_index: newer.sender_key_index,
                    recipient_key_index: newer.recipient_key_index,
                    key_exchange_id: newer.key_exchange_id,
                },
            )
            .await;
        assert!(
            broken().await,
            "the current request's fault marks it broken"
        );
    }

    /// A classical request corrected by a newer one that keeps its ciphertext
    /// and changes only a key index is another request: a late fault found on
    /// the old request's key index does not mark the corrected request's
    /// channel broken.
    #[tokio::test]
    async fn should_break_no_channel_for_a_fault_of_a_classical_request_corrected_in_its_key_index()
    {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let manager = manager_on(RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        ))
        .await;
        let wallet = create_holding(&manager, ALICE_PHRASE, &alice).await;
        let wallet_id = wallet.wallet_id();
        let old = public_request(&bob, &alice, 0);
        let corrected = {
            let mut request = old.clone();
            request.sender_key_index = old.sender_key_index + 1;
            request
        };
        assert_eq!(old.encrypted_public_key, corrected.encrypted_public_key);
        assert_eq!(old.key_exchange_id, None);
        {
            let iw = wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&alice.id())
                .expect("Alice");
            managed
                .add_sent_contact_request(public_request(&alice, &bob, 0), &iw.persister)
                .expect("sent request");
            managed
                .add_incoming_contact_request(old.clone(), &iw.persister)
                .expect("incoming request");
            managed
                .established_contact_mut(&bob.id())
                .expect("established")
                .incoming_request = corrected.clone();
        }
        let broken = || async {
            managed(&wallet, ALICE, |managed| {
                managed
                    .dashpay()
                    .established_contacts()
                    .get(&Identifier::from(BOB))
                    .expect("established")
                    .payment_channel_broken
            })
            .await
        };
        let dashpay = wallet.identity().dashpay();

        dashpay
            .mark_contact_channel_broken(
                &alice.id(),
                &bob.id(),
                ChannelFaultRequest {
                    encrypted_public_key: &old.encrypted_public_key,
                    sender_key_index: old.sender_key_index,
                    recipient_key_index: old.recipient_key_index,
                    key_exchange_id: old.key_exchange_id,
                },
            )
            .await;
        assert!(!broken().await, "the fault of the old key index is dropped");

        dashpay
            .mark_contact_channel_broken(
                &alice.id(),
                &bob.id(),
                ChannelFaultRequest {
                    encrypted_public_key: &corrected.encrypted_public_key,
                    sender_key_index: corrected.sender_key_index,
                    recipient_key_index: corrected.recipient_key_index,
                    key_exchange_id: corrected.key_exchange_id,
                },
            )
            .await;
        assert!(broken().await, "a fault of the corrected request marks it");
    }

    /// A handle taken before its wallet was removed and created again under
    /// its id settles nothing of the replacement's unconfirmed public request,
    /// whatever the proofs show, and claims nothing on its pair.
    #[tokio::test]
    async fn should_leave_a_replacement_s_unconfirmed_public_request_to_it() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let manager = manager_at(Arc::new(NoPersistence), classical()).await;
        #[cfg(feature = "shielded")]
        let _store = {
            let dir = tempfile::tempdir().expect("temporary shielded store");
            manager
                .configure_shielded(dir.path().join("tree.sqlite"))
                .await
                .expect("the shielded store is configured");
            dir
        };
        let first = create_holding(&manager, ALICE_PHRASE, &alice).await;
        let wallet_id = first.wallet_id();
        let stale = first.identity().dashpay();
        manager.remove_wallet(&wallet_id).await.expect("removed");
        let again = create_holding(&manager, ALICE_PHRASE, &alice).await;
        assert_eq!(again.wallet_id(), wallet_id);
        expect_dashpay_nonce(&again, &alice, 3).await;
        let sent = again
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert!(
            matches!(&sent, Err(PlatformWalletError::Sdk(error))
                if error.is_state_transition_result_unconfirmed()),
            "{sent:?}"
        );
        let (transition, reference) = unconfirmed_to(&again, ALICE, &bob).await.expect("held");

        // Proofs that would settle it, as recorded: the stale handle acts on
        // none of it.
        expect_sent_request(
            &again,
            &alice,
            &bob,
            reference,
            Some(sent_request_document(&alice, &bob, reference)),
        )
        .await;
        stale
            .settle_unconfirmed_public_request(&alice.id(), &bob.id(), true)
            .await
            .expect("nothing to settle");
        assert_eq!(
            unconfirmed_to(&again, ALICE, &bob).await,
            Some((transition, reference)),
            "the replacement's request stays held"
        );
        managed(&again, ALICE, |managed| {
            assert!(managed.dashpay().outgoing_request(&bob.id()).is_none());
        })
        .await;
        let claimed = stale
            .claim_public_pair(&alice.id(), &bob.id(), false, false)
            .await;
        assert!(
            matches!(
                claimed,
                Err(PlatformWalletError::WalletRemovedBeforeSend(_))
            ),
            "{:?}",
            claimed.err()
        );

        // The replacement's own handle settles it.
        again
            .identity()
            .dashpay()
            .settle_unconfirmed_public_request(&alice.id(), &bob.id(), true)
            .await
            .expect("settled");
        assert!(unconfirmed_to(&again, ALICE, &bob).await.is_none());
    }

    /// A process that starts afresh holds no unconfirmed public request: a
    /// request the earlier process broadcast, and that executed after it
    /// ended, is found by the proved read before a new one is signed, and
    /// adopted as sent with nothing signed or broadcast.
    #[tokio::test]
    async fn should_adopt_a_request_already_on_platform_instead_of_sending_another() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let signed = Arc::new(AtomicUsize::new(0));
        let alice_signer = CountingSigner {
            inner: signer(ALICE_PHRASE, &alice),
            signed: Arc::clone(&signed),
        };
        // The earlier process: its request is unconfirmed when it ends.
        let reference = {
            let (_manager, earlier) =
                classical_wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
            expect_dashpay_nonce(&earlier, &alice, 3).await;
            let _ = earlier
                .identity()
                .dashpay()
                .send_contact_request_with_external_signer(
                    &alice.id(),
                    &bob.id(),
                    None,
                    AutoAcceptProofSource::None,
                    &alice_signer,
                    &alice_crypto,
                )
                .await;
            unconfirmed_to(&earlier, ALICE, &bob).await.expect("held").1
        };

        // The new process, the request on Platform.
        let (_manager, restarted) =
            classical_wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        expect_dashpay_nonce(&restarted, &alice, 4).await;
        expect_sent_request(
            &restarted,
            &alice,
            &bob,
            reference,
            Some(sent_request_document(&alice, &bob, reference)),
        )
        .await;
        let signatures = signed.load(Ordering::SeqCst);
        let adopted = restarted
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await
            .expect("adopted");
        assert_eq!(adopted.account_reference, reference);
        assert_eq!(signed.load(Ordering::SeqCst), signatures, "nothing signed");
        assert!(unconfirmed_to(&restarted, ALICE, &bob).await.is_none());
        managed(&restarted, ALICE, |managed| {
            assert_eq!(
                managed
                    .dashpay()
                    .outgoing_request(&bob.id())
                    .map(|request| request.account_reference),
                Some(reference)
            );
        })
        .await;
    }

    /// An unconfirmed public request holds its pair against a private request
    /// too, by its own refusal and with nothing paid, and keeps its sender
    /// from being removed, which would drop the hold.
    #[tokio::test]
    async fn should_refuse_a_private_request_and_a_removal_while_a_public_one_is_unconfirmed() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let persistence = RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        );
        let manager = manager_on(Arc::clone(&persistence)).await;
        #[cfg(feature = "shielded")]
        let _store = {
            let dir = tempfile::tempdir().expect("temporary shielded store");
            manager
                .configure_shielded(dir.path().join("tree.sqlite"))
                .await
                .expect("the shielded store is configured");
            dir
        };
        let alice_wallet = create_holding(&manager, ALICE_PHRASE, &alice).await;
        let contact_xpub = alice_crypto
            .receiving_xpub(&"m/9'/1'/15'/0'".parse::<DerivationPath>().expect("a path"))
            .await
            .expect("an xpub");
        {
            let iw = alice_wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&alice_wallet.wallet_id())
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&alice.id())
                .expect("Alice")
                .hold_unconfirmed_public_request(
                    bob.id(),
                    StateTransition::Batch(BatchTransition::V0(Default::default())),
                    0,
                    0,
                    contact_xpub,
                );
        }
        let paid = Arc::new(Mutex::new(Vec::new()));
        let sent = alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                keep_entry(&paid),
            )
            .await;
        assert!(
            matches!(source_of(&sent), Err(PlatformWalletError::PublicContactRequestUnconfirmed(recipient))
                if *recipient == bob.id()),
            "{sent:?}"
        );
        assert!(paid.lock().expect("paid").is_empty(), "nothing is paid");
        // The public request blocks this private one, which paid nothing:
        // `NotSent`, not retryable until the public one settles.
        let blocked = sent.as_ref().expect_err("refused");
        assert_eq!(blocked.payment_delivery(), crate::PaymentDelivery::NotSent);
        assert!(!blocked.is_retryable());

        let iw = alice_wallet.identity();
        let mut wm = iw.wallet_manager.write().await;
        let removed = wm
            .get_wallet_info_mut(&alice_wallet.wallet_id())
            .expect("wallet info")
            .identity_manager
            .remove_identity(&alice.id(), &iw.persister);
        assert!(
            matches!(&removed, Err(PlatformWalletError::PublicContactRequestUnconfirmed(recipient))
                if *recipient == bob.id()),
            "{:?}",
            removed.err()
        );
    }

    /// The position records stored for `owner` so far.
    fn positions_stored(persistence: &RecordingPersistence, owner: &Identifier) -> usize {
        persistence
            .stored
            .lock()
            .expect("stored")
            .iter()
            .filter(|changeset| {
                changeset.contacts.as_ref().is_some_and(|contacts| {
                    contacts
                        .private_contact_requests_positions
                        .contains_key(owner)
                })
            })
            .count()
    }

    /// A private send whose wallet is removed and created again under its id
    /// while the send is being prepared, after it reserved the pair, is
    /// refused before anything is paid, and neither its release nor its
    /// cleanup on drop touches the replacement: the replacement's own
    /// reservation of the pair stays, and no marker is stored for it. A
    /// handle taken before the replacement reserves nothing on it, and claims
    /// nothing on it.
    #[tokio::test]
    async fn should_leave_a_wallet_created_again_alone_from_a_stale_private_send() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let persistence = RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        );
        let manager = manager_on(Arc::clone(&persistence)).await;
        #[cfg(feature = "shielded")]
        let _store = {
            let dir = tempfile::tempdir().expect("temporary shielded store");
            manager
                .configure_shielded(dir.path().join("tree.sqlite"))
                .await
                .expect("the shielded store is configured");
            dir
        };
        let replace = |first: &Arc<PlatformWallet>| {
            let wallet_id = first.wallet_id();
            let manager = &manager;
            let alice = &alice;
            async move {
                manager.remove_wallet(&wallet_id).await.expect("removed");
                let again = create_holding(manager, ALICE_PHRASE, alice).await;
                assert_eq!(again.wallet_id(), wallet_id);
                // The replacement reserves the pair itself.
                {
                    let iw = again.identity();
                    let mut wm = iw.wallet_manager.write().await;
                    let reserved = wm
                        .get_wallet_info_mut(&wallet_id)
                        .expect("wallet info")
                        .identity_manager
                        .managed_identity_mut(&alice.id())
                        .expect("Alice")
                        .reserve_private_reply(identity(BOB_PHRASE, BOB).id());
                    assert!(reserved.is_some());
                }
                again
            }
        };

        for dropped in [false, true] {
            let first = create_holding(&manager, ALICE_PHRASE, &alice).await;
            let reached = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            // The second derivation, as the send prepares its request, after
            // it reserved the pair.
            let mut pausing = HookedCrypto::new(ALICE_PHRASE);
            pausing.before_receiving_xpub =
                Some(pause_on_call(2, Arc::clone(&reached), Arc::clone(&release)));
            let paid = Arc::new(Mutex::new(Vec::new()));
            let view = first.identity().dashpay();
            let (alice_id, bob_id) = (alice.id(), bob.id());
            let mut send = Box::pin(view.send_private_contact_request(
                &alice_id,
                &bob_id,
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &pausing,
                keep_entry(&paid),
            ));
            tokio::select! {
                sent = &mut send => panic!("the send ran past its pause: {sent:?}"),
                _ = reached.notified() => {}
            }
            assert!(
                pending_to(&first, ALICE, &bob).await,
                "the pair is reserved"
            );
            let again = replace(&first).await;
            let stored = positions_stored(&persistence, &alice.id());
            if dropped {
                drop(send);
            } else {
                release.notify_one();
                let sent = send.await;
                assert!(
                    matches!(sent, Err(PlatformWalletError::WalletRemovedBeforeSend(_))),
                    "{sent:?}"
                );
            }
            tokio::task::yield_now().await;
            assert!(paid.lock().expect("paid").is_empty(), "nothing is paid");
            assert!(
                pending_to(&again, ALICE, &bob).await,
                "the replacement's reservation stays ({dropped})"
            );
            assert_eq!(
                positions_stored(&persistence, &alice.id()),
                stored,
                "no marker is stored for the replacement ({dropped})"
            );

            // A handle taken before the replacement acts on nothing of it.
            let reserved = view
                .with_managed(&alice.id(), |managed| {
                    managed.reserve_private_reply(bob.id())
                })
                .await;
            assert!(
                matches!(reserved, Err(PlatformWalletError::WalletNotFound(_))),
                "{reserved:?}"
            );
            let claimed = view
                .claim_public_pair(&alice.id(), &bob.id(), false, false)
                .await;
            assert!(
                matches!(
                    claimed,
                    Err(PlatformWalletError::WalletRemovedBeforeSend(_))
                ),
                "{:?}",
                claimed.err()
            );
            manager
                .remove_wallet(&again.wallet_id())
                .await
                .expect("removed");
        }
    }

    /// A public request is bound to its wallet's generation: while one claims
    /// its pair under the wallet's lifecycle gate, paused here at its check
    /// that the wallet is still live, the wallet cannot be removed; once the
    /// wallet is removed and re-created under the same id, a send through the
    /// old handle is refused before it claims anything, publishing nothing
    /// and changing nothing on the replacement.
    #[tokio::test]
    async fn should_not_let_a_public_request_outlive_its_wallet() {
        use std::future::Future;
        use std::task::{Context, Waker};

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (manager, old) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let wallet_id = old.wallet_id();
        let (alice_id, bob_id) = (alice.id(), bob.id());
        {
            // Stepped one wallet-lock section at a time: the private store read
            // runs without the lifecycle gate, a removal free to take it; then
            // the send takes the gate and waits under it, at its check that the
            // wallet is still live, for the wallet lock this test holds.
            let view = old.identity().dashpay();
            let mut send = Box::pin(view.send_contact_request_with_external_signer(
                &alice_id,
                &bob_id,
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            ));
            let mut cx = Context::from_waker(Waker::noop());
            let wallet_manager = old.wallet_manager();
            let mut held = wallet_manager.write().await;
            let mut gated = false;
            for _ in 0..200 {
                assert!(send.as_mut().poll(&mut cx).is_pending());
                // In flight under the gate, which a removal takes exclusively
                // before anything else: no removal can complete.
                if tokio::time::timeout(
                    Duration::from_millis(20),
                    old.generation().teardown_guard(),
                )
                .await
                .is_err()
                {
                    gated = true;
                    break;
                }
                let mut next = Box::pin(wallet_manager.write());
                assert!(next.as_mut().poll(&mut cx).is_pending());
                drop(held);
                assert!(send.as_mut().poll(&mut cx).is_pending());
                held = match next.as_mut().poll(&mut cx) {
                    std::task::Poll::Ready(guard) => guard,
                    std::task::Poll::Pending => panic!("the test's write is next"),
                };
            }
            assert!(gated, "a removal waits for the public request's claim");
            // Dropped, the send gives the wallet up.
            drop(send);
            drop(held);
        }

        manager.remove_wallet(&wallet_id).await.expect("removed");
        let replacement = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed(ALICE_PHRASE),
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("re-created");
        assert_eq!(replacement.wallet_id(), wallet_id);
        {
            let iw = replacement.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("the replacement's info")
                .identity_manager
                .add_identity(alice.clone(), 0, wallet_id, &iw.persister)
                .expect("alice");
        }
        let resumed = old
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &signer(ALICE_PHRASE, &alice),
                &alice_crypto,
            )
            .await;
        assert!(
            matches!(
                resumed,
                Err(PlatformWalletError::WalletRemovedBeforeSend(_))
            ),
            "{resumed:?}"
        );
        managed(&replacement, ALICE, |managed| {
            assert!(managed.dashpay().outgoing_request(&bob.id()).is_none());
            assert!(!managed.dashpay().private_reply_pending(&bob.id()));
        })
        .await;
    }

    /// A public request's private store read, with its network reads and the
    /// host's key resolution, does not hold the wallet's lifecycle gate:
    /// parked at its scan, the send leaves a removal free to complete. The
    /// wallet re-created meanwhile under its id, the old read's results never
    /// reach the replacement, as they are applied only to the read's own
    /// generation, and the old send is refused.
    #[tokio::test]
    async fn should_not_hold_a_removal_while_a_public_request_reads_the_private_store() {
        use std::sync::Arc as StdArc;
        use tokio::sync::Notify;

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let (manager, old) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let wallet_id = old.wallet_id();
        let called = StdArc::new(Notify::new());
        let release = StdArc::new(Notify::new());
        let send = {
            let wallet = Arc::clone(&old);
            let mut crypto = HookedCrypto::new(ALICE_PHRASE);
            let (called, release) = (StdArc::clone(&called), StdArc::clone(&release));
            crypto.before_scan = Some(Arc::new(move || {
                let (called, release) = (StdArc::clone(&called), StdArc::clone(&release));
                Box::pin(async move {
                    called.notify_one();
                    release.notified().await;
                })
            }));
            let signer = signer(ALICE_PHRASE, &alice);
            let (alice_id, bob_id) = (alice.id(), bob.id());
            tokio::spawn(async move {
                wallet
                    .identity()
                    .dashpay()
                    .send_contact_request_with_external_signer(
                        &alice_id,
                        &bob_id,
                        None,
                        AutoAcceptProofSource::None,
                        &signer,
                        &crypto,
                    )
                    .await
            })
        };
        tokio::time::timeout(Duration::from_secs(5), called.notified())
            .await
            .expect("the send reads the private store");
        tokio::time::timeout(Duration::from_secs(5), manager.remove_wallet(&wallet_id))
            .await
            .expect("a removal is not held behind the read")
            .expect("removed");
        let replacement = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed(ALICE_PHRASE),
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("re-created");
        {
            let iw = replacement.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("the replacement's info")
                .identity_manager
                .add_identity(alice.clone(), 0, wallet_id, &iw.persister)
                .expect("alice");
        }
        release.notify_one();
        let sent = send.await.expect("send task");
        assert!(
            matches!(sent, Err(PlatformWalletError::WalletRemovedBeforeSend(_))),
            "{sent:?}"
        );
        managed(&replacement, ALICE, |managed| {
            assert!(
                !managed.dashpay().private_contact_requests_read(),
                "the old read's results do not reach the replacement"
            );
            assert!(!managed.dashpay().public_contact_request_claimed(&bob.id()));
            assert!(managed.dashpay().outgoing_request(&bob.id()).is_none());
        })
        .await;
    }

    /// A public request's host signing does not hold the wallet's lifecycle
    /// gate: parked at its signature, the send leaves a removal free to take
    /// the gate and complete. Its signature, returning after the removal,
    /// takes the gate, finds the wallet gone and publishes nothing.
    #[tokio::test]
    async fn should_not_hold_a_removal_while_a_public_request_is_signed() {
        use dash_sdk::query_types::IdentityContractNonceFetcher;
        use std::sync::Arc as StdArc;
        use tokio::sync::Notify;

        #[derive(Debug)]
        struct ParkedSigner {
            inner: simple_signer::signer::SimpleSigner,
            called: StdArc<Notify>,
            release: StdArc<Notify>,
        }
        #[async_trait::async_trait]
        impl Signer<IdentityPublicKey> for ParkedSigner {
            async fn sign(
                &self,
                key: &IdentityPublicKey,
                data: &[u8],
            ) -> Result<BinaryData, ProtocolError> {
                self.called.notify_one();
                self.release.notified().await;
                self.inner.sign(key, data).await
            }
            async fn sign_create_witness(
                &self,
                key: &IdentityPublicKey,
                data: &[u8],
            ) -> Result<AddressWitness, ProtocolError> {
                self.inner.sign_create_witness(key, data).await
            }
            fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
                self.inner.can_sign_with(key)
            }
        }

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let (manager, alice_wallet) =
            classical_wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let wallet_id = alice_wallet.wallet_id();
        let mut sdk = (*alice_wallet.identity().sdk).clone();
        sdk.mock()
            .expect_fetch(
                (
                    alice.id(),
                    dashpay_contract().expect("bundled DashPay").id(),
                ),
                Some(IdentityContractNonceFetcher(3)),
            )
            .await
            .expect("the nonce read");
        let called = StdArc::new(Notify::new());
        let release = StdArc::new(Notify::new());
        let send = {
            let wallet = Arc::clone(&alice_wallet);
            let signer = ParkedSigner {
                inner: signer(ALICE_PHRASE, &alice),
                called: StdArc::clone(&called),
                release: StdArc::clone(&release),
            };
            let (alice_id, bob_id) = (alice.id(), bob.id());
            tokio::spawn(async move {
                let crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
                wallet
                    .identity()
                    .dashpay()
                    .send_contact_request_with_external_signer(
                        &alice_id,
                        &bob_id,
                        None,
                        AutoAcceptProofSource::None,
                        &signer,
                        &crypto,
                    )
                    .await
            })
        };
        tokio::time::timeout(Duration::from_secs(5), called.notified())
            .await
            .expect("the send reaches its signature");
        tokio::time::timeout(Duration::from_secs(5), manager.remove_wallet(&wallet_id))
            .await
            .expect("a removal is not held behind the signing")
            .expect("removed");
        release.notify_one();
        let sent = send.await.expect("send task");
        assert!(
            matches!(sent, Err(PlatformWalletError::WalletRemovedBeforeSend(_))),
            "{sent:?}"
        );
    }

    /// A send dropped before it pays, here while its signer never answers,
    /// leaves no reservation behind: nothing was paid, and no sync could
    /// settle one. The recipient is free for the next send.
    #[tokio::test]
    async fn should_release_the_reservation_of_a_send_dropped_before_it_pays() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let view = alice_wallet.identity().dashpay();
        let asked = Arc::new(AtomicBool::new(false));
        let stalled = StalledSigner {
            inner: signer(ALICE_PHRASE, &alice),
            asked: Arc::clone(&asked),
        };
        let paid = Arc::new(Mutex::new(Vec::new()));

        let cancelled = tokio::time::timeout(
            Duration::from_millis(200),
            view.send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &stalled,
                &alice_crypto,
                keep_entry(&paid),
            ),
        )
        .await;
        assert!(cancelled.is_err(), "the send never completes");
        assert!(
            asked.load(Ordering::SeqCst),
            "it was dropped while signing, so after reserving"
        );
        assert!(paid.lock().expect("paid").is_empty(), "nothing is paid");
        assert!(!pending_to(&alice_wallet, ALICE, &bob).await);

        let kept = Arc::new(Mutex::new(Vec::new()));
        let next = view
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &signer(ALICE_PHRASE, &alice),
                &alice_crypto,
                keep_entry(&kept),
            )
            .await;
        assert!(
            matches!(
                source_of(&next),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "{next:?}"
        );
        assert_eq!(kept.lock().expect("kept").len(), 1, "the next send pays");
    }

    /// A sync settles a pending request only once it records the entry: one
    /// whose recipient cannot be read leaves no record, so the request stays
    /// pending, and it settles on a later sync that reads the recipient.
    #[tokio::test]
    async fn should_settle_a_pending_request_only_once_its_entry_is_recorded() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let view = alice_wallet.identity().dashpay();
        let kept = Arc::new(Mutex::new(Vec::new()));
        let sent = view
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                keep_entry(&kept),
            )
            .await;
        assert!(
            matches!(
                source_of(&sent),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "{sent:?}"
        );
        let entry = kept.lock().expect("kept").remove(0);
        publish(&alice_wallet, 0, vec![entry.to_vec()]).await;

        set_identity_known(&alice_wallet, &bob, false).await;
        let report = view
            .sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("Alice reads the store");
        assert_eq!(report.requests, vec![]);
        assert_eq!(report.unpersisted_identities, vec![alice.id()]);
        managed(&alice_wallet, ALICE, |managed| {
            assert!(managed.dashpay().private_reply_pending(&bob.id()));
            assert!(managed.dashpay().outgoing_request(&bob.id()).is_none());
        })
        .await;

        set_identity_known(&alice_wallet, &bob, true).await;
        let report = view
            .sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("Alice reads the store again");
        assert_eq!(report.requests.len(), 1, "{:?}", report.requests);
        managed(&alice_wallet, ALICE, |managed| {
            assert!(!managed.dashpay().private_reply_pending(&bob.id()));
            assert_eq!(
                managed.dashpay().outgoing_request(&bob.id()),
                Some(&report.requests[0])
            );
        })
        .await;
    }

    /// A pending request whose entry is read back after a newer request to
    /// the recipient is tracked, here as another device's rotation would be,
    /// is settled: its entry executed, and the newer request stays tracked.
    #[tokio::test]
    async fn should_settle_a_pending_request_read_back_after_a_newer_one() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let view = alice_wallet.identity().dashpay();
        let kept = Arc::new(Mutex::new(Vec::new()));
        let sent = view
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                keep_entry(&kept),
            )
            .await;
        assert!(
            matches!(
                source_of(&sent),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "{sent:?}"
        );
        let entry = kept.lock().expect("kept").remove(0);

        let mut newer = public_request(&alice, &bob, (1 << 28) | 5);
        newer.core_height_created_at = 0;
        {
            let iw = alice_wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&alice_wallet.wallet_id())
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&alice.id())
                .expect("Alice")
                .add_sent_contact_request(newer.clone(), &iw.persister)
                .expect("the newer request");
        }
        publish(&alice_wallet, 0, vec![entry.to_vec()]).await;
        view.sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("Alice reads the store");
        managed(&alice_wallet, ALICE, |managed| {
            assert!(!managed.dashpay().private_reply_pending(&bob.id()));
            assert_eq!(managed.dashpay().outgoing_request(&bob.id()), Some(&newer));
        })
        .await;
    }

    /// A request paid for and unconfirmed before a restart is restored from
    /// its entry: until a sync reads the entry back, neither a second private
    /// request nor a public one goes to the recipient. Once recorded, the
    /// entry restores nothing.
    #[tokio::test]
    async fn should_restore_a_pending_request_paid_for_before_a_restart() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, before) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let kept = Arc::new(Mutex::new(Vec::new()));
        before
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                keep_entry(&kept),
            )
            .await
            .expect_err("not read back");
        let entry = kept.lock().expect("kept").remove(0);

        let (_restarted_manager, restarted) =
            wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let view = restarted.identity().dashpay();
        assert!(!pending_to(&restarted, ALICE, &bob).await);
        let restored = view
            .restore_pending_private_contact_requests(std::slice::from_ref(&entry), &alice_crypto)
            .await
            .expect("restored");
        assert_eq!(restored, vec![(alice.id(), bob.id())]);
        assert!(pending_to(&restarted, ALICE, &bob).await);

        let paid = Arc::new(Mutex::new(Vec::new()));
        let second = view
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                keep_entry(&paid),
            )
            .await;
        assert!(
            matches!(second, Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                if recipient == bob.id()),
            "{second:?}"
        );
        assert!(
            paid.lock().expect("paid").is_empty(),
            "nothing is paid twice"
        );
        let public = view
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert!(
            matches!(public, Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                if recipient == bob.id()),
            "{public:?}"
        );

        publish(&restarted, 0, vec![entry.to_vec()]).await;
        view.sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the restarted wallet reads the store");
        managed(&restarted, ALICE, |managed| {
            assert!(!managed.dashpay().private_reply_pending(&bob.id()));
            assert!(managed.dashpay().outgoing_request(&bob.id()).is_some());
        })
        .await;
        assert_eq!(
            view.restore_pending_private_contact_requests(&[entry], &alice_crypto)
                .await
                .expect("restored"),
            vec![],
            "a recorded entry is not restored"
        );
    }

    /// A send whose payment finds a request to the same recipient paid for
    /// and unconfirmed before a restart pays nothing: the recipient stays
    /// reserved for that request, which a sync settles once it reads it back.
    #[tokio::test]
    async fn should_hold_a_send_for_a_request_paid_for_before_a_restart() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let (alice_id, bob_id) = (alice.id(), bob.id());
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, before) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let kept = Arc::new(Mutex::new(Vec::new()));
        before
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice_id,
                &bob_id,
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                keep_entry(&kept),
            )
            .await
            .expect_err("not read back");
        let unconfirmed = vec![kept.lock().expect("kept").remove(0)];

        // The host restores nothing at startup; the payment checks.
        let (_restarted_manager, restarted) =
            wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let view = restarted.identity().dashpay();
        let paid = Arc::new(Mutex::new(Vec::new()));
        let held = view
            .send_private_contact_request(
                &alice_id,
                &bob_id,
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                |entry: BinaryData, started: PaymentStarted| {
                    let paid = Arc::clone(&paid);
                    let unconfirmed = &unconfirmed;
                    let crypto = &alice_crypto;
                    async move {
                        if view
                            .hold_for_restored_private_contact_request(
                                unconfirmed,
                                crypto,
                                &alice_id,
                                &bob_id,
                            )
                            .await?
                        {
                            return Err(PlatformWalletError::PrivateContactRequestPending(bob_id));
                        }
                        started.mark();
                        paid.lock().expect("paid").push(entry);
                        Ok(ResponseMetadata::default())
                    }
                },
            )
            .await;
        assert!(
            matches!(held, Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                if recipient == bob_id),
            "{held:?}"
        );
        assert!(paid.lock().expect("paid").is_empty(), "nothing is paid");
        assert!(pending_to(&restarted, ALICE, &bob).await);

        // The restored entry, not the unpaid one, settles it.
        publish(&restarted, 0, vec![unconfirmed[0].to_vec()]).await;
        view.sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the restarted wallet reads the store");
        assert!(!pending_to(&restarted, ALICE, &bob).await);
    }

    /// A rotation whose payment is unconfirmed at a restart, over a request
    /// that was recorded, is restored: the recorded request is older, so it
    /// does not discharge the rotation. Until the rotation is read back, a
    /// retried rotation is refused unpaid, whether the host restored at
    /// startup or the payment finds it; once it is recorded, its entry, and
    /// the older one, restore nothing.
    #[tokio::test]
    async fn should_restore_a_rotation_paid_for_before_a_restart() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let (alice_id, bob_id) = (alice.id(), bob.id());
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, before) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let kept = Arc::new(Mutex::new(Vec::new()));
        let v0 = before
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice_id,
                &bob_id,
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                append_entry(&before, 0, vec![], &kept),
            )
            .await
            .expect("v0 is recorded");
        assert_eq!(account_reference_version(v0.account_reference), 0);
        let v0_entry = kept.lock().expect("kept").remove(0);
        let unconfirmed = {
            let kept = Arc::clone(&kept);
            move |entry: BinaryData, started: PaymentStarted| {
                started.mark();
                kept.lock().expect("kept").push(entry);
                std::future::ready(Err::<ResponseMetadata, _>(
                    PlatformWalletError::ShieldedSpendUnconfirmed {
                        operation: "private document create",
                        reason: "the proof fetch timed out".to_string(),
                    },
                ))
            }
        };
        let rotation = before
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice_id,
                &bob_id,
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                unconfirmed,
            )
            .await;
        assert!(
            matches!(
                rotation,
                Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
            ),
            "{rotation:?}"
        );
        let v1_entry = kept.lock().expect("kept").remove(0);

        // A restart: the store holds v0 only, which the restarted wallet
        // records. The host restores the unconfirmed rotation.
        let (_restarted_manager, restarted) = wallet(
            ALICE_PHRASE,
            &alice,
            &[&alice, &bob],
            vec![v0_entry.to_vec()],
        )
        .await;
        let view = restarted.identity().dashpay();
        view.sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the restarted wallet reads the store");
        managed(&restarted, ALICE, |managed| {
            assert_eq!(managed.dashpay().outgoing_request(&bob_id), Some(&v0));
        })
        .await;
        assert_eq!(
            view.restore_pending_private_contact_requests(
                std::slice::from_ref(&v1_entry),
                &alice_crypto
            )
            .await
            .expect("restored"),
            vec![(alice_id, bob_id)],
            "a recorded v0 does not discharge the v1 rotation"
        );
        let retried = view
            .send_private_contact_request(
                &alice_id,
                &bob_id,
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                no_payment,
            )
            .await;
        assert!(
            matches!(retried, Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                if recipient == bob_id),
            "{retried:?}"
        );

        // Another restart, the host restoring nothing: the payment of the
        // retried rotation finds the unconfirmed one and pays nothing.
        let (_held_manager, held_wallet) = wallet(
            ALICE_PHRASE,
            &alice,
            &[&alice, &bob],
            vec![v0_entry.to_vec()],
        )
        .await;
        let held_view = held_wallet.identity().dashpay();
        let paid = Arc::new(Mutex::new(Vec::new()));
        let unconfirmed_entries = vec![v1_entry.clone()];
        let held = held_view
            .send_private_contact_request(
                &alice_id,
                &bob_id,
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                |entry: BinaryData, started: PaymentStarted| {
                    let paid = Arc::clone(&paid);
                    let unconfirmed_entries = &unconfirmed_entries;
                    let crypto = &alice_crypto;
                    async move {
                        if held_view
                            .hold_for_restored_private_contact_request(
                                unconfirmed_entries,
                                crypto,
                                &alice_id,
                                &bob_id,
                            )
                            .await?
                        {
                            return Err(PlatformWalletError::PrivateContactRequestPending(bob_id));
                        }
                        started.mark();
                        paid.lock().expect("paid").push(entry);
                        Ok(ResponseMetadata::default())
                    }
                },
            )
            .await;
        assert!(
            matches!(held, Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                if recipient == bob_id),
            "{held:?}"
        );
        assert!(paid.lock().expect("paid").is_empty(), "nothing is paid");

        // v1 lands and is read back, after v0 where each wallet's cursor is:
        // settled, and discharged.
        for wallet in [&restarted, &held_wallet] {
            publish(wallet, 1, vec![v1_entry.to_vec()]).await;
            wallet
                .identity()
                .dashpay()
                .sync_private_contact_requests(&alice_crypto, 4)
                .await
                .expect("the store is read");
            managed(wallet, ALICE, |managed| {
                assert!(!managed.dashpay().private_reply_pending(&bob_id));
                let tracked = managed
                    .dashpay()
                    .outgoing_request(&bob_id)
                    .expect("tracked");
                assert_eq!(account_reference_version(tracked.account_reference), 1);
            })
            .await;
        }
        assert_eq!(
            view.restore_pending_private_contact_requests(&[v1_entry, v0_entry], &alice_crypto)
                .await
                .expect("restored"),
            vec![],
            "a recorded rotation, and the request it rotated, restore nothing"
        );
    }

    /// From now on, `wallet`'s mock SDK serves a store holding `entries` in
    /// chunks of `chunk_size`, a page from each chunk's start to its end or
    /// the store's.
    async fn publish_chunked(wallet: &PlatformWallet, entries: &[Vec<u8>], chunk_size: usize) {
        let total = entries.len() as u64;
        for (index, chunk) in entries.chunks(chunk_size).enumerate() {
            let start = (index * chunk_size) as u64;
            let mut page = store_page(start, chunk.to_vec());
            page.total_count = total;
            let contract = dashpay_contract().expect("bundled DashPay");
            let query = PrivateDocumentEntriesQuery::new(
                contract.id(),
                PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                start,
            );
            let mut sdk = (*wallet.identity().sdk).clone();
            let mut mock = sdk.mock();
            mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query.clone())
                .await;
            mock.expect_fetch(query, Some(page))
                .await
                .expect("page expectation");
        }
    }

    /// What `wallet` tracks with `contacts` after a sync: each one's requests
    /// both ways.
    async fn tracked(
        wallet: &PlatformWallet,
        identity_id: [u8; 32],
        contacts: &[Identifier],
    ) -> Vec<(Option<ContactRequest>, Option<ContactRequest>)> {
        managed(wallet, identity_id, |managed| {
            contacts
                .iter()
                .map(|contact| {
                    (
                        managed.dashpay().outgoing_request(contact).cloned(),
                        managed.dashpay().incoming_request(contact).cloned(),
                    )
                })
                .collect()
        })
        .await
    }

    /// A store of many pages is read in one pass, its pages fetched together
    /// and scanned in batches: the wallet records what it records from the
    /// same entries in one page, and derives the scan keys once a batch, not
    /// once a page.
    #[tokio::test]
    async fn should_sync_a_store_of_many_pages_in_one_pass() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let carol = identity(CAROL_PHRASE, CAROL);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let everyone = [&alice, &bob, &carol];

        // Alice's requests to Bob and Carol, and Bob's to Alice.
        let (_alice_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &everyone, vec![]).await;
        let kept = Arc::new(Mutex::new(Vec::new()));
        for (start, recipient) in [(0, bob.id()), (1, carol.id())] {
            alice_wallet
                .identity()
                .dashpay()
                .send_private_contact_request(
                    &alice.id(),
                    &recipient,
                    None,
                    AutoAcceptProofSource::None,
                    &alice_signer,
                    &alice_crypto,
                    append_entry(&alice_wallet, start, vec![], &kept),
                )
                .await
                .expect("Alice sends");
        }
        let to_bob = kept.lock().expect("kept")[0].to_vec();
        let (_bob_manager, bob_wallet) = wallet(BOB_PHRASE, &bob, &everyone, vec![to_bob]).await;
        bob_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &bob.id(),
                &alice.id(),
                None,
                AutoAcceptProofSource::None,
                &bob_signer,
                &bob_crypto,
                append_entry(&bob_wallet, 1, vec![], &kept),
            )
            .await
            .expect("Bob sends");
        let entries: Vec<Vec<u8>> = kept
            .lock()
            .expect("kept")
            .iter()
            .map(|entry| entry.to_vec())
            .collect();
        assert_eq!(entries.len(), 3);
        let contacts = [bob.id(), carol.id()];

        // Restored from seed, once with the store in one page and once in
        // pages of one entry.
        let (_one_manager, one_page) =
            wallet(ALICE_PHRASE, &alice, &everyone, entries.clone()).await;
        let one_page_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let one = one_page
            .identity()
            .dashpay()
            .sync_private_contact_requests(&one_page_crypto, 64)
            .await
            .expect("the one-page store reads");
        assert_eq!(one.pages_read, 1);

        let (_many_manager, many_pages) = wallet(ALICE_PHRASE, &alice, &everyone, vec![]).await;
        publish_chunked(&many_pages, &entries, 1).await;
        let many_pages_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let many = many_pages
            .identity()
            .dashpay()
            .sync_private_contact_requests(&many_pages_crypto, 64)
            .await
            .expect("the store of many pages reads");
        assert_eq!(many.pages_read, 3);
        assert!(many.complete);
        assert_eq!(many.next_position, 3);
        assert_eq!(many.rejected, vec![]);
        assert_eq!(many.requests.len(), 3, "{:?}", many.requests);
        // A page's received requests are recorded before its sent ones, so
        // the order differs; the requests do not.
        let sorted = |mut requests: Vec<ContactRequest>| {
            requests.sort_by_key(|request| (request.sender_id, request.recipient_id));
            requests
        };
        assert_eq!(sorted(many.requests.clone()), sorted(one.requests.clone()));
        assert_eq!(
            tracked(&many_pages, ALICE, &contacts).await,
            tracked(&one_page, ALICE, &contacts).await
        );
        let derivations = many_pages_crypto
            .scan_key_derivations
            .load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            (1..many.pages_read).contains(&derivations),
            "{derivations} derivations for {} pages",
            many.pages_read
        );
    }

    /// Alice's private request to Bob, carrying `shielded_address`, read back
    /// from the store: its entry and Bob's record of it.
    async fn alice_to_bob(shielded_address: [u8; 43]) -> (Vec<u8>, ContactRequest) {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let (_alice_manager, alice_wallet) =
            wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let kept = Arc::new(Mutex::new(Vec::new()));
        let given = give_every_contact(shielded_address);
        alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &signer(ALICE_PHRASE, &alice),
                &alice_crypto,
                append_entry(&alice_wallet, 0, vec![], &kept),
            )
            .await
            .expect("Alice sends");
        drop(given);
        let entry = kept.lock().expect("kept").remove(0).to_vec();
        let (_bob_manager, bob_wallet) =
            wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![entry.clone()]).await;
        bob_wallet
            .identity()
            .dashpay()
            .sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store");
        let received = managed(&bob_wallet, BOB, |managed| {
            managed.dashpay().incoming_request(&alice.id()).cloned()
        })
        .await
        .expect("Bob holds Alice's request");
        (entry, received)
    }

    /// Alice's wallet bound to account 0 and to her identity's shielded account, with Bob
    /// known: her identity carries the MASTER key her seed derives at identity index 0,
    /// so a send proves her slot and its request carries her derived address. The
    /// returned store directory and coordinator keep the bind alive.
    #[cfg(feature = "shielded")]
    async fn alice_bound_at_her_slot() -> (
        PlatformWalletManager<RecordingPersistence>,
        Arc<PlatformWallet>,
        Identity,
        Identity,
        tempfile::TempDir,
        Arc<NetworkShieldedCoordinator>,
    ) {
        alice_bound_at_her_slot_at(PlatformVersion::latest()).await
    }

    /// [`alice_bound_at_her_slot`] on a network at `platform_version`.
    #[cfg(feature = "shielded")]
    async fn alice_bound_at_her_slot_at(
        platform_version: &'static PlatformVersion,
    ) -> (
        PlatformWalletManager<RecordingPersistence>,
        Arc<PlatformWallet>,
        Identity,
        Identity,
        tempfile::TempDir,
        Arc<NetworkShieldedCoordinator>,
    ) {
        let mut alice = identity(ALICE_PHRASE, ALICE);
        // The key the seed derives for identity index 0, as the identity's
        // MASTER key: what the send proves through Alice's crypto provider.
        let master =
            key_wallet::bip32::ExtendedPrivKey::new_master(Network::Testnet, &seed(ALICE_PHRASE))
                .expect("master key");
        let derived = derive_ecdsa_identity_auth_keypair_from_master(
            &master,
            Network::Testnet,
            0,
            MASTER_KEY_INDEX,
        )
        .expect("the identity's master key");
        alice.add_public_key(IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 3,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(derived.public_key.to_vec()),
            disabled_at: None,
        }));
        let bob = identity(BOB_PHRASE, BOB);

        // A backend that keeps the viewing key, so the wallet binds.
        let persistence = RecordingPersistence::attesting(
            PersistenceCapabilities::SHIELDED_FVK_RESTART
                .union(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART),
        );
        let (manager, alice_wallet) = wallet_at(
            persistence,
            ALICE_PHRASE,
            &alice,
            &[&alice, &bob],
            vec![],
            platform_version,
            None,
        )
        .await;
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let db_path = dir.path().join("tree.sqlite");
        let coordinator = Arc::new(NetworkShieldedCoordinator::new(
            Arc::clone(&alice_wallet.identity().sdk),
            Network::Testnet,
            db_path.clone(),
            FileBackedShieldedStore::open_path(&db_path, 100).expect("the store"),
        ));
        alice_wallet
            .bind_shielded(&seed(ALICE_PHRASE), &[0], &coordinator)
            .await
            .expect("bound");
        (manager, alice_wallet, alice, bob, dir, coordinator)
    }

    /// A signer that, the first time it signs, binds Bob's seed's keys as the keys of
    /// Alice's identity shielded account, as a Clear and a bind with another seed
    /// would while the request is signed: after the address is derived and before the
    /// request leaves the wallet.
    #[cfg(feature = "shielded")]
    struct RekeyingSigner {
        inner: simple_signer::signer::SimpleSigner,
        wallet: Arc<PlatformWallet>,
        rekeyed: AtomicBool,
    }

    #[cfg(feature = "shielded")]
    impl std::fmt::Debug for RekeyingSigner {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("RekeyingSigner").finish_non_exhaustive()
        }
    }

    #[cfg(feature = "shielded")]
    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for RekeyingSigner {
        async fn sign(
            &self,
            key: &IdentityPublicKey,
            data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            if !self.rekeyed.swap(true, Ordering::SeqCst) {
                let account = shielded_identity_account_index(0).expect("identity account");
                let other = OrchardKeySet::from_seed(&seed(BOB_PHRASE), Network::Testnet, account)
                    .expect("other keys")
                    .viewing_keys();
                self.wallet
                    .shielded_keys
                    .write()
                    .await
                    .as_mut()
                    .expect("bound")
                    .insert(account, other);
            }
            self.inner.sign(key, data).await
        }
        async fn sign_create_witness(
            &self,
            key: &IdentityPublicKey,
            data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            self.inner.sign_create_witness(key, data).await
        }
        fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
            self.inner.can_sign_with(key)
        }
    }

    /// Whether `error` is the refusal of a request whose shielded address was derived
    /// from keys the account is no longer bound to.
    #[cfg(feature = "shielded")]
    fn refused_for_rekeyed_address(error: &PlatformWalletError) -> bool {
        matches!(error, PlatformWalletError::InvalidIdentityData(message)
            if message.contains("no longer bound to that key"))
    }

    /// The keys of Alice's identity shielded account are replaced with another seed's
    /// while her public request is signed. The send is refused before the broadcast:
    /// nothing is recorded or held as unconfirmed and the pair is free again. A send
    /// made again derives its address from the keys bound now and is broadcast.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_refuse_a_public_request_whose_address_keys_were_replaced_while_signing() {
        use dash_sdk::query_types::IdentityContractNonceFetcher;

        // A public request, so on the last network that takes a `contactRequest`.
        let (_manager, alice_wallet, alice, bob, _dir, _coordinator) =
            alice_bound_at_her_slot_at(classical()).await;
        let mut sdk = (*alice_wallet.identity().sdk).clone();
        sdk.mock()
            .expect_fetch(
                (
                    alice.id(),
                    dashpay_contract().expect("bundled DashPay").id(),
                ),
                Some(IdentityContractNonceFetcher(3)),
            )
            .await
            .expect("the nonce read");
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let rekeying = RekeyingSigner {
            inner: signer(ALICE_PHRASE, &alice),
            wallet: Arc::clone(&alice_wallet),
            rekeyed: AtomicBool::new(false),
        };

        let sent = alice_wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &rekeying,
                &alice_crypto,
            )
            .await;
        assert!(
            rekeying.rekeyed.load(Ordering::SeqCst),
            "the send was signed"
        );
        assert!(
            sent.as_ref().is_err_and(refused_for_rekeyed_address),
            "{sent:?}"
        );
        managed(&alice_wallet, ALICE, |managed| {
            assert!(managed.dashpay().outgoing_request(&bob.id()).is_none());
            assert!(managed
                .dashpay()
                .unconfirmed_public_request(&bob.id())
                .is_none());
            assert!(!managed.dashpay().public_contact_request_claimed(&bob.id()));
        })
        .await;

        let again = alice_wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &signer(ALICE_PHRASE, &alice),
                &alice_crypto,
            )
            .await;
        // Broadcast: the mock answers no wait for its result, so it is unconfirmed.
        assert!(
            matches!(&again, Err(PlatformWalletError::Sdk(error))
                if error.is_state_transition_result_unconfirmed()),
            "{again:?}"
        );
    }

    /// The keys of Alice's identity shielded account are replaced with another seed's
    /// after her private request's address is derived and before it is paid for: the
    /// send is refused, nothing is paid, and the reservation is released, so the next
    /// send pays.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_refuse_a_private_request_whose_address_keys_were_replaced_before_paying() {
        let (_manager, alice_wallet, alice, bob, _dir, _coordinator) =
            alice_bound_at_her_slot().await;
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let rekeying = RekeyingSigner {
            inner: signer(ALICE_PHRASE, &alice),
            wallet: Arc::clone(&alice_wallet),
            rekeyed: AtomicBool::new(false),
        };
        let view = alice_wallet.identity().dashpay();

        let paid = Arc::new(Mutex::new(Vec::new()));
        let sent = view
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &rekeying,
                &alice_crypto,
                keep_entry(&paid),
            )
            .await;
        assert!(
            rekeying.rekeyed.load(Ordering::SeqCst),
            "the send was signed"
        );
        assert!(
            sent.as_ref().is_err_and(refused_for_rekeyed_address),
            "{sent:?}"
        );
        assert!(paid.lock().expect("paid").is_empty(), "nothing is paid");
        assert!(!pending_to(&alice_wallet, ALICE, &bob).await);

        let kept = Arc::new(Mutex::new(Vec::new()));
        let next = view
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &signer(ALICE_PHRASE, &alice),
                &alice_crypto,
                keep_entry(&kept),
            )
            .await;
        // Paid for, and pending until a sync reads it back.
        assert!(
            matches!(
                source_of(&next),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "{next:?}"
        );
        assert_eq!(kept.lock().expect("kept").len(), 1, "the next send pays");
    }

    /// A private contact request paid for from the shielded pool, through the
    /// whole DashPay send (`PlatformWallet::send_private_contact_request`): the
    /// send reads the store, signs, seals and reserves the pair holding none of
    /// the locks its payment takes, and the payment is then admitted as a
    /// credit pool spend is. Held at the shielded store, where it reads its
    /// journal, it keeps a removal of the wallet waiting and a Clear refused,
    /// with the journal it is about to read untouched.
    ///
    /// A bind of the wallet and a removal that arrive meanwhile do not
    /// deadlock with it: the bind takes the gate and the admission beside the
    /// payment, the removal queues on the gate behind both, and all three
    /// return once the store is released. A second acquisition of the gate
    /// by the send or its payment would hang here, behind the queued removal.
    /// Each is polled to the point it waits at, so the order does not depend
    /// on elapsed time.
    ///
    /// The store is the manager's own, so the removal also unregisters the
    /// wallet from the coordinator the payment ran on.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_refuse_a_clear_while_a_private_contact_request_is_paid_for_from_the_pool() {
        use dpp::shielded::builder::OrchardProver;
        use grovedb_commitment_tree::ProvingKey;

        struct NoProver;
        impl OrchardProver for NoProver {
            fn proving_key(&self) -> &ProvingKey {
                panic!("nothing is proved")
            }
        }
        /// How long a step gets to reach the point the test holds it at.
        const REACHED: Duration = Duration::from_secs(5);

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        // A backend that keeps the viewing key, so the wallet binds.
        let persistence = RecordingPersistence::attesting(
            PersistenceCapabilities::SHIELDED_FVK_RESTART
                .union(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART),
        );
        let (manager, alice_wallet) =
            wallet_on(persistence, ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let wallet_id = alice_wallet.wallet_id();
        let dir = tempfile::tempdir().expect("temporary shielded store");
        manager
            .configure_shielded(dir.path().join("tree.sqlite"))
            .await
            .expect("the shielded store is configured");
        let coordinator = manager.shielded_coordinator().await.expect("coordinator");
        let alice_seed = seed(ALICE_PHRASE);
        alice_wallet
            .bind_shielded(&alice_seed, &[0], &coordinator)
            .await
            .expect("bound");
        assert!(coordinator.registered_wallets().await.contains(&wallet_id));
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (alice_id, bob_id) = (alice.id(), bob.id());

        let store = coordinator.store().write().await;
        let mut send = Box::pin(alice_wallet.send_private_contact_request(
            &coordinator,
            &alice_seed,
            0,
            &alice_id,
            &bob_id,
            None,
            AutoAcceptProofSource::None,
            &alice_signer,
            &alice_crypto,
            NoProver,
        ));
        // Driven until its payment is admitted: past the store read, the
        // signature, the seal and the reservation.
        let deadline = tokio::time::Instant::now() + REACHED;
        while !coordinator.has_admitted_operation() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the payment was never admitted"
            );
            if let Ok(sent) = tokio::time::timeout(Duration::from_millis(5), &mut send).await {
                panic!("the send returned before its payment was admitted: {sent:?}");
            }
        }
        assert!(
            pending_to(&alice_wallet, ALICE, &bob).await,
            "the pair is reserved for the request being paid for"
        );
        assert!(
            tokio::time::timeout(
                Duration::from_millis(100),
                alice_wallet.generation().teardown_guard(),
            )
            .await
            .is_err(),
            "a removal waits for the payment in flight"
        );
        let refused = tokio::time::timeout(REACHED, coordinator.clear())
            .await
            .expect("a Clear does not wait for the payment");
        assert!(
            matches!(
                refused,
                Err(PlatformWalletError::ShieldedOperationInProgress)
            ),
            "{refused:?}"
        );

        // A bind beside the payment: polled once, it has the gate and the
        // admission, as no removal is queued yet, and either returned (an
        // unchanged registration) or waits for something the payment or this
        // test holds.
        let mut bind = Box::pin(futures::future::maybe_done(alice_wallet.bind_shielded(
            &alice_seed,
            &[0],
            &coordinator,
        )));
        let _ = futures::poll!(&mut bind);
        // Then a removal, polled until it waits: on the gate, behind the
        // payment, with nothing else in this fixture to wait for.
        let mut removal = Box::pin(manager.remove_wallet(&wallet_id));
        assert!(
            futures::poll!(&mut removal).is_pending(),
            "the removal waits for the payment in flight"
        );
        assert!(
            futures::poll!(&mut send).is_pending(),
            "the payment waits at the store"
        );
        assert!(alice_wallet.core().is_current_generation().await);

        drop(store);
        let (sent, (), removed) = tokio::time::timeout(REACHED, async {
            tokio::join!(&mut send, &mut bind, &mut removal)
        })
        .await
        .expect("the send, the bind and the removal all return: none waits for another for ever");
        // The store holds no note, so nothing is paid; the wallet was current
        // and bound when the payment was admitted, and the refused Clear
        // changed neither.
        assert!(
            !matches!(
                sent,
                Ok(_)
                    | Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                        | PlatformWalletError::ShieldedNotBound)
            ),
            "{sent:?}"
        );
        bind.as_mut()
            .take_output()
            .expect("the bind returned")
            .expect("the wallet was current when the bind was admitted");
        removed.expect("the removal completes");
        assert!(
            !coordinator.registered_wallets().await.contains(&wallet_id),
            "the removal unregistered the wallet from the coordinator the payment ran on"
        );
        assert!(!coordinator.has_admitted_operation());
        coordinator
            .clear()
            .await
            .expect("a Clear goes through once the payment has returned");
    }

    /// A private request sent with no address handed to it carries the one the
    /// sender's wallet derives, with nothing prepared beforehand: the send
    /// proves Alice's slot through her crypto provider, and Bob reads from the
    /// store the address her identity shielded account derives for this
    /// request: its sender, its recipient and its account reference.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_carry_the_derived_shielded_address_in_a_private_contact_request() {
        let (_alice_manager, alice_wallet, alice, bob, _dir, _coordinator) =
            alice_bound_at_her_slot().await;
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);

        let kept = Arc::new(Mutex::new(Vec::new()));
        let sent = alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &signer(ALICE_PHRASE, &alice),
                &alice_crypto,
                append_entry(&alice_wallet, 0, vec![], &kept),
            )
            .await
            .expect("Alice sends");
        let entry = kept.lock().expect("kept").remove(0).to_vec();

        let (_bob_manager, bob_wallet) =
            wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![entry]).await;
        bob_wallet
            .identity()
            .dashpay()
            .sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store");
        let received = managed(&bob_wallet, BOB, |managed| {
            managed
                .dashpay()
                .private_contact(&alice.id())
                .expect("noted")
                .shielded_address
        })
        .await;

        let account = shielded_identity_account_index(0).expect("identity account");
        let derived = OrchardKeySet::from_seed(&seed(ALICE_PHRASE), Network::Testnet, account)
            .expect("Alice's identity account keys")
            .viewing_keys()
            .contact_address(
                alice.id().as_bytes(),
                bob.id().as_bytes(),
                u64::from(sent.account_reference),
            )
            .to_raw_address_bytes();
        assert_eq!(received, Some(derived));
    }

    /// For a backend attesting the scan state, a sync stores the private
    /// contact's shielded address and then the read position, after the
    /// request the entry held.
    #[tokio::test]
    async fn should_store_the_read_position_after_what_the_entries_held() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let address = [0x55; 43];
        let (entry, _) = alice_to_bob(address).await;
        let persistence = RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        );
        let (_manager, bob_wallet) = wallet_on(
            Arc::clone(&persistence),
            BOB_PHRASE,
            &bob,
            &[&alice, &bob],
            vec![entry],
        )
        .await;
        bob_wallet
            .identity()
            .dashpay()
            .sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store");

        let contacts = persistence.contacts();
        let index_of = |found: &dyn Fn(&ContactChangeSet) -> bool| {
            contacts
                .iter()
                .position(found)
                .expect("the changeset is stored")
        };
        let request = index_of(&|changeset| !changeset.incoming_requests.is_empty());
        let addresses = index_of(&|changeset| {
            changeset
                .private_shielded_addresses
                .get(&(bob.id(), alice.id()))
                == Some(&address)
        });
        let position = index_of(&|changeset| {
            changeset
                .private_contact_requests_positions
                .get(&bob.id())
                .map(|position| position.position)
                == Some(1)
        });
        assert!(
            request < addresses && addresses < position,
            "request {request}, addresses {addresses}, position {position}"
        );
    }

    /// A wallet loaded with a stored read position and shielded address, as a
    /// backend attesting them restores them, reads the store on from there:
    /// no page before it is fetched, which the mock, answering none, would
    /// fail. The contact's shielded address is kept.
    #[tokio::test]
    async fn should_resume_a_private_sync_from_a_restored_position() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let address = [0x55; 43];
        let (entry, received) = alice_to_bob(address).await;
        let persistence = RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        );
        let (_manager, restored) =
            wallet_on(persistence, BOB_PHRASE, &bob, &[&alice, &bob], vec![entry]).await;
        {
            let iw = restored.identity();
            let mut wm = iw.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&restored.wallet_id())
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&bob.id())
                .expect("Bob");
            managed.apply_incoming_contact_request(received.clone());
            let key_fingerprint = managed.private_scan_key_fingerprint();
            managed.apply_private_contact_requests_position(PrivateContactRequestsPosition {
                position: 1,
                key_fingerprint,
                private_payments_unresolved: false,
            });
            managed.apply_private_shielded_address(alice.id(), address);
        }
        let contract = dashpay_contract().expect("bundled DashPay");
        {
            let mut sdk = (*restored.identity().sdk).clone();
            sdk.mock()
                .remove_fetch_expectation::<PrivateDocumentEntries, _>(
                    PrivateDocumentEntriesQuery::new(
                        contract.id(),
                        PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                        0,
                    ),
                )
                .await;
        }
        publish(&restored, 1, vec![]).await;

        let report = restored
            .identity()
            .dashpay()
            .sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("the store reads on from position 1");
        assert_eq!(report.pages_read, 1);
        assert!(report.complete);
        assert_eq!(report.next_position, 1);
        managed(&restored, BOB, |managed| {
            assert_eq!(
                managed
                    .dashpay()
                    .private_contact(&alice.id())
                    .expect("a private contact")
                    .shielded_address,
                Some(address)
            );
            assert_eq!(
                managed.dashpay().incoming_request(&alice.id()),
                Some(&received)
            );
        })
        .await;
    }

    /// Un-ignoring a sender rewinds the private read position, and a backend
    /// attesting the scan state, with atomic changesets, stores the rewind in
    /// the changeset that stores the sender's removal, to commit together.
    #[tokio::test]
    async fn should_store_a_rewound_position_when_a_sender_is_unignored() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let persistence = RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        );
        let (_manager, bob_wallet) = wallet_on(
            Arc::clone(&persistence),
            BOB_PHRASE,
            &bob,
            &[&alice, &bob],
            vec![],
        )
        .await;
        let view = bob_wallet.identity().dashpay();
        {
            let iw = bob_wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&bob_wallet.wallet_id())
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&bob.id())
                .expect("Bob")
                .apply_private_contact_requests_position(PrivateContactRequestsPosition {
                    position: 7,
                    key_fingerprint: [0; 32],
                    private_payments_unresolved: false,
                });
        }
        view.ignore_contact_sender(&bob.id(), &alice.id())
            .await
            .expect("ignored");
        view.unignore_contact_sender(&bob.id(), &alice.id())
            .await
            .expect("un-ignored");
        let unignore = persistence
            .contacts()
            .into_iter()
            .find(|changeset| changeset.unignored.contains(&(bob.id(), alice.id())))
            .expect("the un-ignore is stored");
        assert_eq!(
            unignore
                .private_contact_requests_positions
                .iter()
                .map(|(owner, position)| (*owner, position.position))
                .collect::<Vec<_>>(),
            vec![(bob.id(), 0)]
        );
    }

    /// A backend that does not attest the scan state gets none of it, and a
    /// load drops whatever it restored: the store is read from its start.
    #[tokio::test]
    async fn should_read_the_store_from_its_start_for_a_backend_without_the_capability() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let (entry, _) = alice_to_bob([0x55; 43]).await;
        let persistence = RecordingPersistence::attesting(PersistenceCapabilities::NONE);
        let (_manager, bob_wallet) = wallet_on(
            Arc::clone(&persistence),
            BOB_PHRASE,
            &bob,
            &[&alice, &bob],
            vec![entry],
        )
        .await;
        let view = bob_wallet.identity().dashpay();
        view.sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store");
        view.ignore_contact_sender(&bob.id(), &alice.id())
            .await
            .expect("ignored");
        view.unignore_contact_sender(&bob.id(), &alice.id())
            .await
            .expect("un-ignored");
        assert!(persistence.contacts().iter().all(|changeset| {
            changeset.private_contact_requests_positions.is_empty()
                && changeset.private_shielded_addresses.is_empty()
                && changeset.removed_private_shielded_addresses.is_empty()
        }));

        let mut loaded = ManagedIdentity::new(bob.clone(), 0);
        let key_fingerprint = loaded.private_scan_key_fingerprint();
        loaded.apply_private_contact_requests_position(PrivateContactRequestsPosition {
            position: 5,
            key_fingerprint,
            private_payments_unresolved: false,
        });
        loaded.apply_private_shielded_address(alice.id(), [0x55; 43]);
        let mut start_state = IdentityManagerStartState::default();
        start_state
            .wallet_identities
            .entry(bob_wallet.wallet_id())
            .or_default()
            .insert(0, loaded);
        start_state.forget_private_contact_scan_state();
        let forgotten = &start_state.wallet_identities[&bob_wallet.wallet_id()][&0];
        assert_eq!(forgotten.dashpay().private_contact_requests_position(), 0);
        assert_eq!(
            forgotten.dashpay().private_shielded_address(&alice.id()),
            None
        );
    }

    /// A backend declaring the scan state without atomic changesets, which an
    /// un-ignore's removal and rewind need to commit together, is treated as
    /// keeping none of it: it gets none of the writes, a load drops the
    /// position it restored, and a private payment, whose marker it could not
    /// keep, is refused.
    #[tokio::test]
    async fn should_keep_no_scan_state_for_a_backend_without_atomic_changesets() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let (entry, _) = alice_to_bob([0x55; 43]).await;
        let persistence = RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE,
        );
        let (_manager, bob_wallet) = wallet_on(
            Arc::clone(&persistence),
            BOB_PHRASE,
            &bob,
            &[&alice, &bob],
            vec![entry],
        )
        .await;
        let view = bob_wallet.identity().dashpay();
        view.sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store");
        view.ignore_contact_sender(&bob.id(), &alice.id())
            .await
            .expect("ignored");
        view.unignore_contact_sender(&bob.id(), &alice.id())
            .await
            .expect("un-ignored");
        assert!(persistence.contacts().iter().all(|changeset| {
            changeset.private_contact_requests_positions.is_empty()
                && changeset.private_shielded_addresses.is_empty()
        }));
        let refused = view
            .send_private_contact_request(
                &bob.id(),
                &alice.id(),
                None,
                AutoAcceptProofSource::None,
                &bob_signer,
                &bob_crypto,
                no_payment,
            )
            .await;
        assert!(
            matches!(
                refused,
                Err(PlatformWalletError::PrivateContactRecoveryUnsupported)
            ),
            "{refused:?}"
        );

        // The un-ignore rewound the cursor: read on again, still storing nothing.
        view.sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store again");
        assert!(persistence
            .contacts()
            .iter()
            .all(|changeset| changeset.private_contact_requests_positions.is_empty()));
        let mut kept = scan_state_snapshot(&bob_wallet, &bob.id(), false).await;
        kept.capabilities = PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE;
        assert_eq!(
            kept.identities[&0]
                .dashpay()
                .private_contact_requests_position(),
            1,
            "the backend hands a position back"
        );
        let manager = PlatformWalletManager::new(
            Arc::new(dashpay_sdk(&[&alice, &bob], vec![], PlatformVersion::latest(), None).await),
            Arc::new(kept),
            Arc::new(NoopEventHandler),
        );
        manager
            .load_from_persistor()
            .await
            .expect("the relaunch loads");
        let reloaded = manager
            .get_wallet(&bob_wallet.wallet_id())
            .await
            .expect("the relaunched wallet");
        managed(&reloaded, BOB, |managed| {
            assert_eq!(
                managed.dashpay().private_contact_requests_position(),
                0,
                "dropped"
            );
        })
        .await;
    }

    /// A hook a [`HookedCrypto`] runs before one of its calls.
    type Hook = Arc<dyn Fn() -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

    /// A provider deriving from a test seed that runs hooks first: before
    /// deriving a receiving xpub, as a slow or interactive signer pauses a
    /// send's preparation, before scanning pages, and before scanning a
    /// single page, as a restoration does.
    struct HookedCrypto {
        inner: SeedCryptoProvider,
        before_receiving_xpub: Option<Hook>,
        before_scan: Option<Hook>,
        before_page_scan: Option<Hook>,
        /// What the key exchange calls answer with in place of the seed's, as a signer or
        /// keystore that fails does.
        key_exchange_error: Option<fn() -> PlatformWalletError>,
    }

    impl HookedCrypto {
        fn new(phrase: &str) -> Self {
            Self {
                inner: SeedCryptoProvider::from_seed(seed(phrase), Network::Testnet),
                before_receiving_xpub: None,
                before_scan: None,
                before_page_scan: None,
                key_exchange_error: None,
            }
        }
    }

    #[async_trait::async_trait]
    impl ContactCryptoProvider for HookedCrypto {
        async fn key_exchange_shared_secret(
            &self,
            identity_index: u32,
            key_index: u32,
            expected_public_key: &[u8],
            kem_ciphertext: &[u8; platform_encryption::KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
        ) -> Result<zeroize::Zeroizing<[u8; 32]>, PlatformWalletError> {
            if let Some(error) = self.key_exchange_error {
                return Err(error());
            }
            self.inner
                .key_exchange_shared_secret(
                    identity_index,
                    key_index,
                    expected_public_key,
                    kem_ciphertext,
                )
                .await
        }

        async fn key_exchange_sender_recovery_key(
            &self,
            path: &DerivationPath,
            owner_id: &Identifier,
            to_user_id: &Identifier,
        ) -> Result<zeroize::Zeroizing<[u8; 32]>, PlatformWalletError> {
            if let Some(error) = self.key_exchange_error {
                return Err(error());
            }
            self.inner
                .key_exchange_sender_recovery_key(path, owner_id, to_user_id)
                .await
        }

        async fn receiving_xpub(
            &self,
            path: &DerivationPath,
        ) -> Result<key_wallet::bip32::ExtendedPubKey, PlatformWalletError> {
            if let Some(hook) = &self.before_receiving_xpub {
                hook().await;
            }
            self.inner.receiving_xpub(path).await
        }

        async fn ecdh_shared_secret(
            &self,
            path: &DerivationPath,
            peer: &PublicKey,
        ) -> Result<zeroize::Zeroizing<[u8; 32]>, PlatformWalletError> {
            self.inner.ecdh_shared_secret(path, peer).await
        }

        async fn export_auto_accept_private_key(
            &self,
            path: &DerivationPath,
        ) -> Result<EcdsaSecretKey, PlatformWalletError> {
            self.inner.export_auto_accept_private_key(path).await
        }

        async fn account_reference(
            &self,
            path: &DerivationPath,
            compact_xpub: &[u8],
            account_index: u32,
            version: u32,
        ) -> Result<u32, PlatformWalletError> {
            self.inner
                .account_reference(path, compact_xpub, account_index, version)
                .await
        }

        async fn unmask_account_reference(
            &self,
            path: &DerivationPath,
            compact_xpub: &[u8],
            account_reference: u32,
        ) -> Result<(u32, u32), PlatformWalletError> {
            self.inner
                .unmask_account_reference(path, compact_xpub, account_reference)
                .await
        }

        async fn contact_info_seal(
            &self,
            root_path: &DerivationPath,
            derivation_index: u32,
            contact_id: &[u8; 32],
            private_data_plaintext: &[u8],
            private_data_iv: &[u8; 16],
        ) -> Result<super::super::contact_requests::ContactInfoSealed, PlatformWalletError>
        {
            self.inner
                .contact_info_seal(
                    root_path,
                    derivation_index,
                    contact_id,
                    private_data_plaintext,
                    private_data_iv,
                )
                .await
        }

        async fn contact_info_open(
            &self,
            root_path: &DerivationPath,
            derivation_index: u32,
            enc_to_user_id: &[u8; 32],
            private_data_blob: &[u8],
        ) -> Result<super::super::contact_requests::ContactInfoOpened, PlatformWalletError>
        {
            self.inner
                .contact_info_open(
                    root_path,
                    derivation_index,
                    enc_to_user_id,
                    private_data_blob,
                )
                .await
        }

        async fn scan_private_document_page(
            &self,
            keys: &PrivateDocumentKeyPaths,
            data_contract_id: Identifier,
            document_type_name: &str,
            start_position: u64,
            page: &PrivateDocumentEntries,
        ) -> Result<PrivateDocumentScan, PlatformWalletError> {
            if let Some(hook) = &self.before_page_scan {
                hook().await;
            }
            self.inner
                .scan_private_document_page(
                    keys,
                    data_contract_id,
                    document_type_name,
                    start_position,
                    page,
                )
                .await
        }

        async fn scan_private_document_pages(
            &self,
            keys: &PrivateDocumentKeyPaths,
            data_contract_id: Identifier,
            document_type_name: &str,
            pages: &[(u64, &PrivateDocumentEntries)],
        ) -> Result<Vec<PrivateDocumentScan>, PlatformWalletError> {
            if let Some(hook) = &self.before_scan {
                hook().await;
            }
            self.inner
                .scan_private_document_pages(keys, data_contract_id, document_type_name, pages)
                .await
        }

        #[allow(clippy::too_many_arguments)]
        async fn seal_private_contact_request(
            &self,
            sender_encryption_key_path: &DerivationPath,
            dashpay_contract: &DataContract,
            sender: &Identity,
            sender_encryption_key_id: KeyID,
            signing_key_id: KeyID,
            signature: &[u8; 65],
            recipient: &Identity,
            recipient_key_id: KeyID,
            request: &PrivateContactRequest,
            esk_seed: &[u8; 32],
            platform_version: &PlatformVersion,
        ) -> Result<BinaryData, PlatformWalletError> {
            self.inner
                .seal_private_contact_request(
                    sender_encryption_key_path,
                    dashpay_contract,
                    sender,
                    sender_encryption_key_id,
                    signing_key_id,
                    signature,
                    recipient,
                    recipient_key_id,
                    request,
                    esk_seed,
                    platform_version,
                )
                .await
        }
    }

    /// A hook that, the `call`th time it runs (from 1), says so on `reached`
    /// and waits for `release`.
    fn pause_on_call(
        call: usize,
        reached: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    ) -> Hook {
        let runs = Arc::new(AtomicUsize::new(0));
        Arc::new(move || {
            let (reached, release, runs) = (
                Arc::clone(&reached),
                Arc::clone(&release),
                Arc::clone(&runs),
            );
            Box::pin(async move {
                if runs.fetch_add(1, Ordering::SeqCst) + 1 == call {
                    reached.notify_one();
                    release.notified().await;
                }
            })
        })
    }

    /// A public request that passed its channel check and is still being
    /// prepared holds the pair: a private request started meanwhile is
    /// refused before anything is paid, and only the public one goes on.
    /// Once it ends, the pair is free again.
    #[tokio::test]
    async fn should_let_only_one_channel_send_to_a_pair_at_a_time() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let view = alice_wallet.identity().dashpay();
        let reached = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        // The second derivation: the first checks the provider's seed before
        // the store is read.
        let mut pausing = HookedCrypto::new(ALICE_PHRASE);
        pausing.before_receiving_xpub =
            Some(pause_on_call(2, Arc::clone(&reached), Arc::clone(&release)));
        let paid = Arc::new(Mutex::new(Vec::new()));

        let (alice_id, bob_id) = (alice.id(), bob.id());
        let public = view.send_contact_request_with_external_signer(
            &alice_id,
            &bob_id,
            None,
            AutoAcceptProofSource::None,
            &alice_signer,
            &pausing,
        );
        let private = async {
            reached.notified().await;
            let claimed = managed(&alice_wallet, ALICE, |managed| {
                managed.dashpay().public_contact_request_claimed(&bob.id())
            })
            .await;
            let sent = view
                .send_private_contact_request(
                    &alice.id(),
                    &bob.id(),
                    None,
                    AutoAcceptProofSource::None,
                    &alice_signer,
                    &alice_crypto,
                    keep_entry(&paid),
                )
                .await;
            release.notify_one();
            (claimed, sent)
        };
        let (public, (claimed, private)) = tokio::join!(public, private);
        assert!(claimed, "the paused public send holds the pair");
        assert!(
            matches!(&private, Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                if *recipient == bob.id()),
            "{private:?}"
        );
        assert!(paid.lock().expect("paid").is_empty(), "nothing is paid");
        assert!(
            !matches!(
                &public,
                Err(PlatformWalletError::PrivateContactRequestPending(_)
                    | PlatformWalletError::PrivateContactRequestNeedsPrivateReply(_))
            ),
            "the public send goes on to its submission, which this mock refuses: {public:?}"
        );

        assert!(!pending_to(&alice_wallet, ALICE, &bob).await);
        managed(&alice_wallet, ALICE, |managed| {
            assert!(!managed.dashpay().public_contact_request_claimed(&bob.id()));
        })
        .await;
        let kept = Arc::new(Mutex::new(Vec::new()));
        let after = view
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                keep_entry(&kept),
            )
            .await;
        assert!(
            matches!(
                source_of(&after),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "{after:?}"
        );
        assert_eq!(
            kept.lock().expect("kept").len(),
            1,
            "the pair is free again"
        );
    }

    /// `identity` without its key `key_id`, as a device that has not yet
    /// fetched a key another device added holds it.
    fn without_key(identity: &Identity, key_id: KeyID) -> Identity {
        Identity::V0(IdentityV0 {
            id: identity.id(),
            public_keys: identity
                .public_keys()
                .iter()
                .filter(|(id, _)| **id != key_id)
                .map(|(id, key)| (*id, key.clone()))
                .collect(),
            balance: identity.balance(),
            revision: identity.revision(),
        })
    }

    /// A store read with keys missing one an entry is sealed to is read again
    /// once a refresh brings the key: the refresh folds it in, the read
    /// position and the read-to-the-end flag are rewound, and the next sync
    /// records the request.
    #[tokio::test]
    async fn should_read_the_store_again_once_an_identity_gains_a_scanning_key() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let (entry, _) = alice_to_bob([0x55; 43]).await;
        let stale = without_key(&bob, DECRYPTION_KEY_ID);
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &bob], vec![entry]).await;
        let view = bob_wallet.identity().dashpay();

        let report = view
            .sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store with his older keys");
        assert_eq!(
            report.requests,
            vec![],
            "the entry opens with no key he holds"
        );
        assert!(store_read(&bob_wallet, BOB).await);
        managed(&bob_wallet, BOB, |managed| {
            assert_eq!(managed.dashpay().private_contact_requests_position(), 1);
        })
        .await;

        bob_wallet
            .identity()
            .refresh_identity(&bob.id())
            .await
            .expect("the refresh folds in the decryption key");
        view.reconcile_private_scan_keys()
            .await
            .expect("reconciled");
        assert!(
            !store_read(&bob_wallet, BOB).await,
            "a send reads the store again"
        );
        managed(&bob_wallet, BOB, |managed| {
            assert_eq!(managed.dashpay().private_contact_requests_position(), 0);
        })
        .await;

        let report = view
            .sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store again");
        assert_eq!(report.requests.len(), 1, "{:?}", report.requests);
        managed(&bob_wallet, BOB, |managed| {
            assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
        })
        .await;
    }

    /// A public request is decided with the keys Platform proves the sender
    /// identity holds now: Bob read the store to its end with keys missing the
    /// decryption key another device added, to which Alice's private request
    /// is sealed. His public request to her fetches his identity, folds the
    /// key in, reads the store again with it, finds her private request, and
    /// is refused: a public one would publish the pair she kept private.
    #[tokio::test]
    async fn should_read_the_store_with_a_key_another_device_added_before_a_public_request() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let (entry, _) = alice_to_bob([0x55; 43]).await;
        let stale = without_key(&bob, DECRYPTION_KEY_ID);
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &bob], vec![entry]).await;
        let view = bob_wallet.identity().dashpay();
        let report = view
            .sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store with his older keys");
        assert_eq!(report.requests, vec![], "nothing opens");
        assert!(store_read(&bob_wallet, BOB).await, "read to its end");

        let public = view
            .send_contact_request_with_external_signer(
                &bob.id(),
                &alice.id(),
                None,
                AutoAcceptProofSource::None,
                &bob_signer,
                &bob_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(sender))
                    if sender == alice.id()
            ),
            "{public:?}"
        );
        managed(&bob_wallet, BOB, |managed| {
            assert!(
                managed
                    .identity
                    .public_keys()
                    .contains_key(&DECRYPTION_KEY_ID),
                "the key is folded in"
            );
            assert!(
                managed.dashpay().incoming_request(&alice.id()).is_some(),
                "her private request is recorded"
            );
        })
        .await;
    }

    /// A public request is decided only once the sender identity is proved
    /// at or above every store page the read rests on. Bob's store page,
    /// proved at H, holds Alice's private request sealed to the decryption
    /// key another device added at H; his cached identity lacks it.
    ///
    /// While every fetch of his identity is proved at H - 1, from a node a
    /// block behind, without the key, each round's fetch stays below the page
    /// and the request is refused with the SDK's stale node error, retryable,
    /// with nothing sent. Once the fetch is proved at H, it brings the key, the
    /// read is rewound, the next round reads the store again with it, finds
    /// her request and refuses: a public one would publish the pair she kept
    /// private.
    #[tokio::test]
    async fn should_decide_a_public_request_only_with_keys_proved_at_or_above_the_store_read() {
        const H: u64 = 20;
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let (entry, _) = alice_to_bob([0x55; 43]).await;
        let stale = without_key(&bob, DECRYPTION_KEY_ID);
        let (_manager, bob_wallet) =
            wallet(BOB_PHRASE, &stale, &[&alice, &stale], vec![entry]).await;
        let mut sdk = (*bob_wallet.identity().sdk).clone();
        sdk.mock()
            .set_response_height(H)
            .set_response_height_of::<Identity>(H - 1);
        let view = bob_wallet.identity().dashpay();
        let (bob_id, alice_id) = (bob.id(), alice.id());
        let send = || {
            view.send_contact_request_with_external_signer(
                &bob_id,
                &alice_id,
                None,
                AutoAcceptProofSource::None,
                &bob_signer,
                &bob_crypto,
            )
        };

        let behind = send().await;
        assert!(
            matches!(
                &behind,
                Err(PlatformWalletError::Sdk(dash_sdk::Error::StaleNode(
                    StaleNodeError::Height {
                        expected_height: H,
                        received_height,
                        ..
                    }
                ))) if *received_height == H - 1
            ),
            "{behind:?}"
        );
        managed(&bob_wallet, BOB, |managed| {
            assert!(
                managed.dashpay().private_contact_requests_read(),
                "read at H"
            );
            assert!(
                managed.dashpay().incoming_request(&alice.id()).is_none(),
                "her request opens with no key he holds"
            );
            assert!(
                managed.dashpay().outgoing_request(&alice.id()).is_none(),
                "nothing sent"
            );
        })
        .await;

        // The identity is proved at H, with the key.
        set_identity_known(&bob_wallet, &bob, true).await;
        sdk.mock().set_response_height_of::<Identity>(H);
        let caught_up = send().await;
        assert!(
            matches!(
                caught_up,
                Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(sender))
                    if sender == alice.id()
            ),
            "{caught_up:?}"
        );
        managed(&bob_wallet, BOB, |managed| {
            assert!(managed
                .identity
                .public_keys()
                .contains_key(&DECRYPTION_KEY_ID));
            assert!(
                managed.dashpay().incoming_request(&alice.id()).is_some(),
                "her private request is recorded"
            );
        })
        .await;
    }

    /// A store page completed from two reads, the first from a node a block
    /// behind, counts the higher one: Bob's page from 2 is read at H - 1 up to
    /// that node's end, and completed at H with Alice's private request sealed
    /// to the decryption key another device added at H. His identity proved at
    /// H - 1, between the page's two heights, without the key, does not cover
    /// the read: his public request is refused with the SDK's stale node error
    /// against H. Once proved at H with the key, the store is read again, her
    /// request is found, and the public request is refused.
    #[tokio::test]
    async fn should_cover_the_highest_read_of_a_completed_store_page_before_a_public_request() {
        const H: u64 = 20;
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let (entry, _) = alice_to_bob([0x55; 43]).await;
        let stale = without_key(&bob, DECRYPTION_KEY_ID);
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &stale], vec![]).await;
        // Chunks of two: the page from 0, then the page from 2, read from a
        // node whose store held 3 entries and completed from 3.
        let filler = |byte: u8| vec![byte; 589];
        let page = |start: u64, entries: Vec<Vec<u8>>, total: u64| {
            let mut page = store_page(start, entries);
            page.chunk_power = Some(1);
            page.total_count = total;
            page
        };
        let contract = dashpay_contract().expect("bundled DashPay");
        let query = |start| {
            PrivateDocumentEntriesQuery::new(
                contract.id(),
                PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                start,
            )
        };
        let mut sdk = (*bob_wallet.identity().sdk).clone();
        {
            let mut mock = sdk.mock();
            for (start, page) in [
                (0, page(0, vec![filler(0xA0), filler(0xA1)], 4)),
                (2, page(2, vec![filler(0xA2)], 3)),
                (3, page(3, vec![entry], 4)),
                (4, page(4, vec![], 4)),
            ] {
                mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query(start))
                    .await;
                mock.expect_fetch(query(start), Some(page))
                    .await
                    .expect("page expectation");
            }
            mock.set_response_height(H - 1)
                .set_response_height_for::<PrivateDocumentEntries, _>(query(3), H)
                .set_response_height_for::<PrivateDocumentEntries, _>(query(4), H);
        }
        let view = bob_wallet.identity().dashpay();
        let (bob_id, alice_id) = (bob.id(), alice.id());
        let send = || {
            view.send_contact_request_with_external_signer(
                &bob_id,
                &alice_id,
                None,
                AutoAcceptProofSource::None,
                &bob_signer,
                &bob_crypto,
            )
        };

        let between = send().await;
        assert!(
            matches!(
                &between,
                Err(PlatformWalletError::Sdk(dash_sdk::Error::StaleNode(
                    StaleNodeError::Height {
                        expected_height: H,
                        received_height,
                        ..
                    }
                ))) if *received_height == H - 1
            ),
            "{between:?}"
        );
        managed(&bob_wallet, BOB, |managed| {
            assert_eq!(managed.dashpay().private_store_read_height(), Some(H));
            assert!(managed.dashpay().incoming_request(&alice.id()).is_none());
            assert!(
                managed.dashpay().outgoing_request(&alice.id()).is_none(),
                "nothing sent"
            );
        })
        .await;

        // The identity is proved at H, with the key.
        set_identity_known(&bob_wallet, &bob, true).await;
        sdk.mock().set_response_height_of::<Identity>(H);
        let covered = send().await;
        assert!(
            matches!(
                covered,
                Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(sender))
                    if sender == alice.id()
            ),
            "{covered:?}"
        );
        managed(&bob_wallet, BOB, |managed| {
            assert!(
                managed.dashpay().incoming_request(&alice.id()).is_some(),
                "her private request is recorded"
            );
        })
        .await;
    }

    /// A read rewound by a key change counts as read to the end only once it
    /// reaches the store already seen. Bob read the store at H with keys
    /// missing the decryption key another device added, to which Alice's
    /// request at position 1 is sealed. His public request brings the key and
    /// rewinds the read; a node a block behind then answers the store from its
    /// start holding only the entry before hers. That read does not count, so
    /// the request is refused as not read, with nothing sent. Once the store is
    /// read from the cursor at H, her request is found, and the public request
    /// is refused.
    #[tokio::test]
    async fn should_not_count_a_rewound_read_from_behind_the_store_already_seen() {
        const H: u64 = 20;
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let (entry, _) = alice_to_bob([0x55; 43]).await;
        let stale = without_key(&bob, DECRYPTION_KEY_ID);
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &stale], vec![]).await;
        let filler = vec![0xA0; 589];
        let page = |start: u64, entries: Vec<Vec<u8>>, total: u64| {
            let mut page = store_page(start, entries);
            page.total_count = total;
            page
        };
        let contract = dashpay_contract().expect("bundled DashPay");
        let query = |start| {
            PrivateDocumentEntriesQuery::new(
                contract.id(),
                PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                start,
            )
        };
        let sdk = (*bob_wallet.identity().sdk).clone();
        sdk.clone().mock().set_response_height(H);
        let serve = |pages: Vec<(u64, PrivateDocumentEntries, u64)>| {
            let mut sdk = sdk.clone();
            async move {
                let mut mock = sdk.mock();
                for (start, page, height) in pages {
                    mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query(start))
                        .await;
                    mock.expect_fetch(query(start), Some(page))
                        .await
                        .expect("page expectation");
                    mock.set_response_height_for::<PrivateDocumentEntries, _>(query(start), height);
                }
            }
        };
        serve(vec![
            (0, page(0, vec![filler.clone(), entry.clone()], 2), H),
            (2, page(2, vec![], 2), H),
        ])
        .await;
        let view = bob_wallet.identity().dashpay();
        view.sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store at H with his older keys");
        assert!(store_read(&bob_wallet, BOB).await);
        let (bob_id, alice_id) = (bob.id(), alice.id());
        let send = || {
            view.send_contact_request_with_external_signer(
                &bob_id,
                &alice_id,
                None,
                AutoAcceptProofSource::None,
                &bob_signer,
                &bob_crypto,
            )
        };

        // The key reaches Bob's identity; a node a block behind answers.
        set_identity_known(&bob_wallet, &bob, true).await;
        serve(vec![
            (0, page(0, vec![filler.clone()], 1), H - 1),
            (1, page(1, vec![], 1), H - 1),
        ])
        .await;
        let behind = send().await;
        assert!(
            matches!(
                behind,
                Err(PlatformWalletError::PrivateContactStoreNotRead(identity))
                    if identity == bob.id()
            ),
            "{behind:?}"
        );
        managed(&bob_wallet, BOB, |managed| {
            assert!(
                !managed.dashpay().private_contact_requests_read(),
                "not counted"
            );
            assert_eq!(managed.dashpay().private_store_read_height(), Some(H - 1));
            assert!(managed.dashpay().incoming_request(&alice.id()).is_none());
            assert!(
                managed.dashpay().outgoing_request(&alice.id()).is_none(),
                "nothing sent"
            );
        })
        .await;

        // The store is read from the cursor at H.
        serve(vec![(1, page(1, vec![entry], 2), H)]).await;
        let caught_up = send().await;
        assert!(
            matches!(
                caught_up,
                Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(sender))
                    if sender == alice.id()
            ),
            "{caught_up:?}"
        );
        managed(&bob_wallet, BOB, |managed| {
            assert!(managed.dashpay().private_contact_requests_read());
            assert!(
                managed.dashpay().incoming_request(&alice.id()).is_some(),
                "her private request is recorded"
            );
        })
        .await;
    }

    /// A public request, or a public acceptance, whose sender identity cannot
    /// be fetched is refused as the SDK reported the fetch, before the store is
    /// read again or anything is signed: the keys a read would scan with are
    /// not shown current.
    #[tokio::test]
    async fn should_refuse_a_public_request_when_its_sender_identity_does_not_fetch() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let (entry, _) = alice_to_bob([0x55; 43]).await;
        let stale = without_key(&bob, DECRYPTION_KEY_ID);
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &bob], vec![entry]).await;
        let view = bob_wallet.identity().dashpay();
        view.sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store with his older keys");
        set_identity_known(&bob_wallet, &bob, false).await;

        let public = view
            .send_contact_request_with_external_signer(
                &bob.id(),
                &alice.id(),
                None,
                AutoAcceptProofSource::None,
                &bob_signer,
                &bob_crypto,
            )
            .await;
        // Refused by the identity fetch itself, not a step further on: the
        // mock names the request it has no answer for.
        let fetch_failed = |error: Option<&PlatformWalletError>| {
            matches!(error, Some(PlatformWalletError::Sdk(error))
                if format!("{error:?}").contains("GetIdentityRequest"))
        };
        assert!(fetch_failed(public.as_ref().err()), "{public:?}");
        let incoming = public_request(&alice, &bob, 3);
        add_incoming(&bob_wallet, BOB, &incoming).await;
        let accepted = view
            .accept_contact_request_with_external_signer(&incoming, &bob_signer, &bob_crypto)
            .await;
        assert!(fetch_failed(accepted.as_ref().err()), "{accepted:?}");
        managed(&bob_wallet, BOB, |managed| {
            assert!(!managed
                .identity
                .public_keys()
                .contains_key(&DECRYPTION_KEY_ID));
            assert!(
                managed.dashpay().outgoing_request(&alice.id()).is_none(),
                "nothing sent"
            );
            assert!(!managed.dashpay().private_reply_pending(&alice.id()));
        })
        .await;
    }

    /// A public request reads the store from its cursor every time, not once
    /// per load: Bob read the store while it was empty, and Alice's private
    /// request landed afterwards. His next public request to her reads it and
    /// is refused, as a public one would publish the pair she kept private,
    /// with no restart in between.
    #[tokio::test]
    async fn should_read_an_entry_landed_since_the_last_read_before_a_public_request() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let (entry, _) = alice_to_bob([0x55; 43]).await;
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![]).await;
        let view = bob_wallet.identity().dashpay();
        view.sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the empty store");
        assert!(store_read(&bob_wallet, BOB).await);

        publish(&bob_wallet, 0, vec![entry]).await;
        let public = view
            .send_contact_request_with_external_signer(
                &bob.id(),
                &alice.id(),
                None,
                AutoAcceptProofSource::None,
                &bob_signer,
                &bob_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(sender))
                    if sender == alice.id()
            ),
            "{public:?}"
        );
        managed(&bob_wallet, BOB, |managed| {
            assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
            assert!(
                managed.dashpay().outgoing_request(&alice.id()).is_none(),
                "nothing sent"
            );
        })
        .await;
    }

    /// `wallet`'s mock answers the store as `chunks` of two entries each,
    /// every page showing `total` entries and the chunk size, the page from
    /// each start proved at the height given with it.
    async fn serve_chunks(wallet: &PlatformWallet, total: u64, chunks: &[(u64, u64)]) {
        let contract = dashpay_contract().expect("bundled DashPay");
        let mut sdk = (*wallet.identity().sdk).clone();
        let mut mock = sdk.mock();
        for (start, height) in chunks {
            let query = PrivateDocumentEntriesQuery::new(
                contract.id(),
                PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                *start,
            );
            let mut page = store_page(*start, vec![vec![0xA0 + *start as u8; 589]; 2]);
            page.chunk_power = Some(1);
            page.total_count = total;
            mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query.clone())
                .await;
            mock.expect_fetch(query.clone(), Some(page))
                .await
                .expect("page expectation");
            mock.set_response_height_for::<PrivateDocumentEntries, _>(query, *height);
        }
    }

    /// A read rewound to its start counts as read to the end only when the
    /// page that reaches the end was proved at or above the floor, whatever
    /// the pages before it: after a rewind with floor H, a walk whose first
    /// and last pages come from a node at H - 1 and whose middle page comes
    /// from H does not set the read, though its highest page is at H.
    #[tokio::test]
    async fn should_count_a_rewound_read_by_the_height_of_the_page_reaching_the_end() {
        const H: u64 = 20;
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let stale = without_key(&bob, DECRYPTION_KEY_ID);
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &bob], vec![]).await;
        (*bob_wallet.identity().sdk)
            .clone()
            .mock()
            .set_response_height(H);
        serve_chunks(&bob_wallet, 6, &[(0, H), (2, H), (4, H)]).await;
        let view = bob_wallet.identity().dashpay();
        view.sync_private_contact_requests(&bob_crypto, 16)
            .await
            .expect("Bob reads the store at H with his older keys");
        assert!(store_read(&bob_wallet, BOB).await);

        // His key reaches the cache: the read is rewound, H its floor.
        bob_wallet
            .identity()
            .refresh_identity(&bob.id())
            .await
            .expect("the refresh folds in the key");
        view.reconcile_private_scan_keys()
            .await
            .expect("reconciled");
        assert!(!store_read(&bob_wallet, BOB).await, "rewound");

        serve_chunks(&bob_wallet, 6, &[(0, H - 1), (2, H), (4, H - 1)]).await;
        let report = view
            .sync_private_contact_requests(&bob_crypto, 16)
            .await
            .expect("the read from 0");
        assert_eq!(report.next_position, 6, "the walk reached the end");
        managed(&bob_wallet, BOB, |managed| {
            assert_eq!(managed.dashpay().private_store_read_height(), Some(H));
            assert!(
                !managed.dashpay().private_contact_requests_read(),
                "its end came from below the floor"
            );
        })
        .await;
        assert!(!report.read_to_end.contains(&bob.id()));
    }

    /// A pass reaches the store's end only at the highest size a page of it
    /// showed: after a first page showing six entries, a full chunk from a
    /// node behind, its store ending at that chunk's end, leaves the pass
    /// incomplete and the store not read to its end.
    #[tokio::test]
    async fn should_not_end_a_pass_at_a_later_page_from_a_node_behind() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![]).await;
        serve_chunks(&bob_wallet, 6, &[(0, 0)]).await;
        serve_chunks(&bob_wallet, 4, &[(2, 0)]).await;
        let report = bob_wallet
            .identity()
            .dashpay()
            .sync_private_contact_requests(&bob_crypto, 2)
            .await
            .expect("two pages");
        assert_eq!(report.next_position, 4);
        assert!(!report.complete, "not at the end the first page showed");
        assert!(!store_read(&bob_wallet, BOB).await);
    }

    /// A private accept is decided with the keys Platform proves the identity
    /// holds now, as a public one is: Bob's other device replied privately to
    /// Alice under the encryption key this device has not folded in, which
    /// alone recovers the reply from the store. This device's private accept
    /// fetches Bob's identity, folds the key in, reads the store again,
    /// recovers the reply and adopts it, paying nothing.
    #[tokio::test]
    async fn should_adopt_a_reply_sealed_under_a_key_another_device_added() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let (request, received) = alice_to_bob([0x55; 43]).await;

        // Bob's other device, holding every key, replies privately.
        let (_other_manager, other) =
            wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![request.clone()]).await;
        other
            .identity()
            .dashpay()
            .sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("the other device reads Alice's request");
        let reply = Arc::new(Mutex::new(Vec::new()));
        let replied = other
            .identity()
            .dashpay()
            .accept_private_contact_request(&received, &bob_signer, &bob_crypto, keep_entry(&reply))
            .await;
        assert!(
            matches!(
                source_of(&replied),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "paid, not read back: {replied:?}"
        );
        let reply = reply.lock().expect("reply").remove(0).to_vec();

        // This device lacks the encryption key the reply was sealed under.
        let stale = without_key(&bob, ENCRYPTION_KEY_ID);
        let (_manager, bob_wallet) =
            wallet(BOB_PHRASE, &stale, &[&alice, &bob], vec![request, reply]).await;
        let view = bob_wallet.identity().dashpay();
        view.sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("this device reads the store with its older keys");
        managed(&bob_wallet, BOB, |managed| {
            assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
            assert!(
                managed.dashpay().outgoing_request(&alice.id()).is_none(),
                "the reply does not open with its keys"
            );
        })
        .await;

        let adopted = view
            .accept_private_contact_request(&received, &bob_signer, &bob_crypto, no_payment)
            .await
            .expect("the reply is adopted");
        assert_eq!(adopted.contact_identity_id, alice.id());
        managed(&bob_wallet, BOB, |managed| {
            assert!(managed
                .identity
                .public_keys()
                .contains_key(&ENCRYPTION_KEY_ID));
            assert!(managed.dashpay().outgoing_request(&alice.id()).is_some());
        })
        .await;
    }

    /// A pass whose provider resolves another wallet's seed, valid but
    /// deriving unrelated keys that open nothing, is refused with nothing
    /// read or recorded; the pass with the wallet's own seed then reads the
    /// request the refused one would have passed over.
    #[tokio::test]
    async fn should_refuse_a_pass_with_another_seed_and_leave_its_position_unmoved() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let (entry, _) = alice_to_bob([0x55; 43]).await;
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![entry]).await;
        let view = bob_wallet.identity().dashpay();

        let another_seed = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let refused = view.sync_private_contact_requests(&another_seed, 4).await;
        assert!(
            matches!(refused, Err(PlatformWalletError::SeedMismatch { .. })),
            "{refused:?}"
        );
        managed(&bob_wallet, BOB, |managed| {
            assert_eq!(
                managed.dashpay().private_contact_requests_position(),
                0,
                "nothing recorded as read"
            );
            assert!(!managed.dashpay().private_contact_requests_read());
            assert!(managed.dashpay().incoming_request(&alice.id()).is_none());
        })
        .await;

        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        view.sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("the pass with Bob's seed");
        managed(&bob_wallet, BOB, |managed| {
            assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
            assert_eq!(managed.dashpay().private_contact_requests_position(), 1);
        })
        .await;
    }

    /// A pass that started with older keys commits no progress once a key
    /// update lands under it, even when the rewind that update brings is
    /// taken while the pass runs: the next pass reads with the new keys from
    /// where the update left the position.
    #[tokio::test]
    async fn should_not_advance_over_a_key_update_during_a_pass() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let (entry, _) = alice_to_bob([0x55; 43]).await;
        let stale = without_key(&bob, DECRYPTION_KEY_ID);
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &bob], vec![entry]).await;

        let mut updating = HookedCrypto::new(BOB_PHRASE);
        updating.before_scan = Some({
            let bob_wallet = Arc::clone(&bob_wallet);
            let bob = bob.clone();
            Arc::new(move || {
                let (bob_wallet, bob) = (Arc::clone(&bob_wallet), bob.clone());
                Box::pin(async move {
                    let iw = bob_wallet.identity();
                    let mut wm = iw.wallet_manager.write().await;
                    let managed = wm
                        .get_wallet_info_mut(&bob_wallet.wallet_id())
                        .expect("wallet info")
                        .identity_manager
                        .managed_identity_mut(&bob.id())
                        .expect("Bob");
                    // A refresh's key, and a read before a send rewinding for it.
                    managed.identity = bob;
                    managed.reconcile_private_scan_keys();
                })
            })
        });
        bob_wallet
            .identity()
            .dashpay()
            .sync_private_contact_requests(&updating, 4)
            .await
            .expect("the pass with older keys");
        managed(&bob_wallet, BOB, |managed| {
            assert_eq!(
                managed.dashpay().private_contact_requests_position(),
                0,
                "no progress over the update"
            );
            assert!(!managed.dashpay().private_contact_requests_read());
            assert!(managed.dashpay().incoming_request(&alice.id()).is_none());
        })
        .await;

        bob_wallet
            .identity()
            .dashpay()
            .sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("the pass with the new keys");
        managed(&bob_wallet, BOB, |managed| {
            assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
            assert_eq!(managed.dashpay().private_contact_requests_position(), 1);
        })
        .await;
    }

    /// A pass whose keys changed under it raises nothing its read rests on.
    /// Bob read the store at H with keys missing the decryption key another
    /// device added, to which Alice's request at position 1 is sealed. A pass
    /// started with those keys is overtaken by the key update, which rewinds
    /// his read and keeps H as its floor; its page counts for nothing. So a
    /// read with the new keys from a node a block behind, which holds only
    /// the entry before hers, does not count as read to the end.
    #[tokio::test]
    async fn should_not_let_a_pass_with_replaced_keys_raise_the_read_height() {
        const H: u64 = 20;
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let (entry, _) = alice_to_bob([0x55; 43]).await;
        let stale = without_key(&bob, DECRYPTION_KEY_ID);
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &bob], vec![]).await;
        let filler = vec![0xA0; 589];
        let page = |start: u64, entries: Vec<Vec<u8>>, total: u64| {
            let mut page = store_page(start, entries);
            page.total_count = total;
            page
        };
        let contract = dashpay_contract().expect("bundled DashPay");
        let query = |start| {
            PrivateDocumentEntriesQuery::new(
                contract.id(),
                PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                start,
            )
        };
        let sdk = (*bob_wallet.identity().sdk).clone();
        sdk.clone().mock().set_response_height(H);
        let serve = |pages: Vec<(u64, PrivateDocumentEntries, u64)>| {
            let mut sdk = sdk.clone();
            async move {
                let mut mock = sdk.mock();
                for (start, page, height) in pages {
                    mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query(start))
                        .await;
                    mock.expect_fetch(query(start), Some(page))
                        .await
                        .expect("page expectation");
                    mock.set_response_height_for::<PrivateDocumentEntries, _>(query(start), height);
                }
            }
        };
        serve(vec![
            (0, page(0, vec![filler.clone(), entry], 2), H),
            (2, page(2, vec![], 2), H),
        ])
        .await;
        let view = bob_wallet.identity().dashpay();
        view.sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store at H with his older keys");
        assert!(store_read(&bob_wallet, BOB).await);

        // A pass from his cursor, overtaken by the key update before it scans.
        let mut updating = HookedCrypto::new(BOB_PHRASE);
        updating.before_scan = Some({
            let bob_wallet = Arc::clone(&bob_wallet);
            let bob = bob.clone();
            Arc::new(move || {
                let (bob_wallet, bob) = (Arc::clone(&bob_wallet), bob.clone());
                Box::pin(async move {
                    let iw = bob_wallet.identity();
                    let mut wm = iw.wallet_manager.write().await;
                    let managed = wm
                        .get_wallet_info_mut(&bob_wallet.wallet_id())
                        .expect("wallet info")
                        .identity_manager
                        .managed_identity_mut(&bob.id())
                        .expect("Bob");
                    managed.identity = bob;
                    managed.reconcile_private_scan_keys();
                })
            })
        });
        view.sync_private_contact_requests(&updating, 4)
            .await
            .expect("the pass with the older keys");
        managed(&bob_wallet, BOB, |managed| {
            assert!(
                !managed.dashpay().private_contact_requests_read(),
                "rewound"
            );
            assert_eq!(
                managed.dashpay().private_store_read_height(),
                None,
                "its page counts for nothing"
            );
        })
        .await;

        // A read with the new keys, from a node a block behind.
        serve(vec![
            (0, page(0, vec![filler], 1), H - 1),
            (1, page(1, vec![], 1), H - 1),
        ])
        .await;
        view.sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("the read from behind");
        managed(&bob_wallet, BOB, |managed| {
            assert_eq!(managed.dashpay().private_store_read_height(), Some(H - 1));
            assert!(
                !managed.dashpay().private_contact_requests_read(),
                "not read to the end of the store already seen"
            );
            assert!(managed.dashpay().incoming_request(&alice.id()).is_none());
        })
        .await;
    }

    /// A reply dropped while its payment source is still being resolved, as
    /// a host's prompt left open and abandoned, keeps no reservation:
    /// nothing was paid, and a retry goes on to pay.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_release_a_reply_dropped_while_its_payment_is_resolved() {
        use crate::wallet::platform_wallet::PrivateReplyPayment;

        struct NoProver;
        impl dpp::shielded::builder::OrchardProver for NoProver {
            fn proving_key(&self) -> &grovedb_commitment_tree::ProvingKey {
                panic!("nothing is proved")
            }
        }

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let (entry, received) = alice_to_bob([0x55; 43]).await;
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![entry]).await;
        bob_wallet
            .identity()
            .dashpay()
            .sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store");

        let dropped = tokio::time::timeout(
            Duration::from_millis(200),
            bob_wallet.accept_contact_request_replying_in_kind(
                &received,
                &bob_signer,
                &bob_crypto,
                || {
                    std::future::pending::<
                        Result<PrivateReplyPayment<NoProver, Vec<u8>>, PlatformWalletError>,
                    >()
                },
            ),
        )
        .await;
        assert!(dropped.is_err(), "the payment source never resolves");
        assert!(!pending_to(&bob_wallet, BOB, &alice).await);

        let reply = Arc::new(Mutex::new(Vec::new()));
        let retried = bob_wallet
            .identity()
            .dashpay()
            .accept_private_contact_request(&received, &bob_signer, &bob_crypto, keep_entry(&reply))
            .await;
        assert!(
            matches!(
                source_of(&retried),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "paid, not read back: {retried:?}"
        );
        assert_eq!(reply.lock().expect("reply").len(), 1, "the retry pays");
    }

    /// An endpoint that kept the submitted payment and answered with a
    /// consensus verdict proves nothing, so the payment settles unconfirmed
    /// with its journal record saved: a public request to the pair, which
    /// would disclose it, and a replacement private payment, which would fund
    /// a second request, are both refused while the original may execute.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_keep_a_pair_held_when_an_endpoint_refuses_its_payment() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let store = Arc::new(tokio::sync::RwLock::new(
            FileBackedShieldedStore::open_path(dir.path().join("tree.sqlite"), 100)
                .expect("the store"),
        ));
        let subwallet = SubwalletId::new(alice_wallet.wallet_id(), 0);
        let pay = {
            let store = Arc::clone(&store);
            let (sender, recipient) = (alice.id(), bob.id());
            move |entry: BinaryData, started: PaymentStarted| async move {
                let transition = private_contact_request_payment(entry);
                arm_redrive_before_broadcast(
                    &store,
                    subwallet,
                    Some([0x7A; 32]),
                    [7; 32],
                    vec![[1; 32]],
                    &transition,
                    "private document create from shielded pool",
                    Some(PrivateContactPayment {
                        sender: sender.to_buffer(),
                        recipient: recipient.to_buffer(),
                        account_reference: started
                            .account_reference()
                            .expect("the send names its request"),
                    }),
                    Some(&started),
                    0,
                )
                .await?;
                // What the payment returns once the endpoint answered with a
                // serialized consensus verdict: unconfirmed.
                Err::<ResponseMetadata, _>(PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "private document create from shielded pool",
                    reason: "the endpoint answered with a consensus verdict".to_string(),
                })
            }
        };
        let view = alice_wallet.identity().dashpay();
        let sent = view
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                pay,
            )
            .await;
        assert!(
            matches!(
                sent,
                Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
            ),
            "{sent:?}"
        );
        assert_eq!(
            store
                .read()
                .await
                .private_payment_journal(alice_wallet.wallet_id())
                .expect("the journal")
                .len(),
            1,
            "the journal record stays"
        );
        let public = view
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "no disclosure: {public:?}"
        );
        let replacement = view
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                no_payment,
            )
            .await;
        assert!(
            matches!(
                replacement,
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "no replacement funding: {replacement:?}"
        );
    }

    /// A restoration that read a payment's journal record before the record
    /// was discharged and its reservation released, as a never-delivered
    /// payment does, and applies only after, does not reserve the pair again:
    /// no entry would ever settle that reservation. A retry to the pair pays.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_not_restore_a_payment_discharged_while_the_restore_waited() {
        use std::future::Future;
        use std::task::{Context, Waker};

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let db_path = dir.path().join("tree.sqlite");
        let coordinator = Arc::new(NetworkShieldedCoordinator::new(
            Arc::new(dash_sdk::Sdk::new_mock()),
            Network::Testnet,
            db_path.clone(),
            FileBackedShieldedStore::open_path(&db_path, 100).expect("the store"),
        ));
        let subwallet = SubwalletId::new(alice_wallet.wallet_id(), 0);
        let paid = Arc::new(Mutex::new(Vec::new()));
        let pay = {
            let store = Arc::clone(coordinator.store());
            let paid = Arc::clone(&paid);
            let (sender, recipient) = (alice.id(), bob.id());
            move |entry: BinaryData, started: PaymentStarted| async move {
                paid.lock().expect("paid").push(entry.clone());
                let transition = private_contact_request_payment(entry);
                arm_redrive_before_broadcast(
                    &store,
                    subwallet,
                    Some([0x7B; 32]),
                    [7; 32],
                    vec![[1; 32]],
                    &transition,
                    "private document create from shielded pool",
                    Some(PrivateContactPayment {
                        sender: sender.to_buffer(),
                        recipient: recipient.to_buffer(),
                        account_reference: started
                            .account_reference()
                            .expect("the send names its request"),
                    }),
                    Some(&started),
                    0,
                )
                .await?;
                Err::<ResponseMetadata, _>(PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "private document create from shielded pool",
                    reason: "the result wait timed out".to_string(),
                })
            }
        };
        let view = alice_wallet.identity().dashpay();
        let sent = view
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                pay,
            )
            .await;
        assert!(
            matches!(
                sent,
                Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
            ),
            "{sent:?}"
        );
        let commitment: [u8; 32] = paid.lock().expect("paid")[0].as_slice()[..32]
            .try_into()
            .expect("an entry starts with its commitment");

        let mut cx = Context::from_waker(Waker::noop());
        let held_store = coordinator.store().write().await;
        let mut restore = Box::pin(alice_wallet.restore_private_contact_payments(&coordinator));
        assert!(
            restore.as_mut().poll(&mut cx).is_pending(),
            "waits for the store"
        );
        let mut held_wallet = alice_wallet.wallet_manager().write().await;
        drop(held_store);
        // The restoration reads its journal snapshot, then waits for the wallet.
        assert!(
            restore.as_mut().poll(&mut cx).is_pending(),
            "waits for the wallet"
        );
        // Meanwhile the record is discharged and the reservation released.
        coordinator
            .store()
            .write()
            .await
            .discharge_private_payment(alice_wallet.wallet_id(), &commitment)
            .expect("discharged");
        alice_wallet
            .persister()
            .note_discharged_private_entries([commitment]);
        held_wallet
            .get_wallet_info_mut(&alice_wallet.wallet_id())
            .expect("the wallet")
            .identity_manager
            .managed_identity_mut(&alice.id())
            .expect("alice")
            .release_discharged_private_replies(&BTreeSet::from([commitment]));
        drop(held_wallet);
        restore.await.expect("the restoration");
        assert!(
            !pending_to(&alice_wallet, ALICE, &bob).await,
            "not reserved again"
        );

        let retry = Arc::new(Mutex::new(Vec::new()));
        let retried = view
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                keep_entry(&retry),
            )
            .await;
        assert!(
            matches!(
                source_of(&retried),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "paid, not read back: {retried:?}"
        );
        assert_eq!(retry.lock().expect("retry").len(), 1, "the retry pays");
    }

    /// The legacy restoration from the redrive records
    /// (`PlatformWallet::restore_pending_private_contact_requests`) that read
    /// a payment's transition before its journal record was discharged, and
    /// the discharge notice taken and its reservation released while it
    /// waited to open the entry, does not reserve the pair again: it reserves
    /// through the journal restoration's step, which checks the discharge
    /// under the wallet lock. A retry to the pair pays.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_not_restore_from_a_redrive_a_payment_discharged_while_the_restore_waited() {
        use std::future::Future;
        use std::task::{Context, Waker};

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let fixture = ExpiryFixture::new().await;
        let entry = fixture
            .pay_unconfirmed(ExpiryFixture::ANCHOR, ExpiryFixture::ANCHOR_SET_HEIGHT)
            .await;
        let commitment: [u8; 32] = entry.as_slice()[..32]
            .try_into()
            .expect("an entry starts with its commitment");
        let wallet = &fixture.wallet;

        let mut cx = Context::from_waker(Waker::noop());
        let held_store = fixture.coordinator.store().write().await;
        let mut restore = Box::pin(
            wallet.restore_pending_private_contact_requests(&fixture.coordinator, &alice_crypto),
        );
        assert!(
            restore.as_mut().poll(&mut cx).is_pending(),
            "waits for the store"
        );
        let mut held_wallet = wallet.wallet_manager().write().await;
        drop(held_store);
        // The restoration reads the redrive records, then waits for the
        // wallet before it opens the entry.
        assert!(
            restore.as_mut().poll(&mut cx).is_pending(),
            "waits for the wallet"
        );
        // Meanwhile the record is discharged, and the wallet takes the
        // discharge notice and releases the reservation.
        fixture
            .coordinator
            .store()
            .write()
            .await
            .discharge_private_payment(wallet.wallet_id(), &commitment)
            .expect("discharged");
        wallet
            .persister()
            .note_discharged_private_entries([commitment]);
        let taken = wallet
            .persister()
            .take_unreleased_discharged_private_entries();
        assert_eq!(taken, BTreeSet::from([commitment]), "the notice is taken");
        held_wallet
            .get_wallet_info_mut(&wallet.wallet_id())
            .expect("the wallet")
            .identity_manager
            .managed_identity_mut(&alice.id())
            .expect("alice")
            .release_discharged_private_replies(&taken);
        drop(held_wallet);
        let restored = restore.await.expect("the restoration");
        assert!(restored.is_empty(), "{restored:?}");
        assert!(!pending_to(wallet, ALICE, &bob).await, "not reserved again");

        let retry = Arc::new(Mutex::new(Vec::new()));
        let retried = fixture.send_again(keep_entry(&retry)).await;
        assert!(
            matches!(
                source_of(&retried),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "paid, not read back: {retried:?}"
        );
        assert_eq!(retry.lock().expect("retry").len(), 1, "the retry pays");
    }

    /// The check a private send makes right before it pays, over the journal
    /// it read, does not hold the pair for a payment whose record was
    /// discharged since: it reserves through the restorations' step. One
    /// still journaled holds it.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_not_hold_a_pair_for_a_journaled_payment_discharged_since_the_read() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        for discharged in [true, false] {
            let (_manager, alice_wallet) =
                wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
            let commitment = [0x5D; 32];
            if discharged {
                alice_wallet
                    .persister()
                    .note_discharged_private_entries([commitment]);
            }
            let held = alice_wallet
                .identity()
                .dashpay()
                .hold_for_journaled_private_payment(&alice.id(), &bob.id(), &[(0, commitment)])
                .await
                .expect("the check");
            assert_eq!(held, !discharged, "discharged: {discharged}");
            assert_eq!(
                pending_to(&alice_wallet, ALICE, &bob).await,
                !discharged,
                "discharged: {discharged}"
            );
        }
    }

    /// A restoration of a private payment's reservation through a handle
    /// whose wallet was removed and re-created under its id reserves nothing
    /// on the replacement: the step every restoration takes is fenced to the
    /// handle's wallet generation. The replacement's own handle restores it.
    #[tokio::test]
    async fn should_not_restore_through_a_handle_whose_wallet_was_replaced() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (manager, old) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let wallet_id = old.wallet_id();
        let kept = Arc::new(Mutex::new(Vec::new()));
        let sent = old
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                keep_entry(&kept),
            )
            .await;
        assert!(
            matches!(
                source_of(&sent),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "paid, not read back: {sent:?}"
        );
        let entry = kept.lock().expect("kept")[0].clone();

        manager.remove_wallet(&wallet_id).await.expect("removed");
        let replacement = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed(ALICE_PHRASE),
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("re-created");
        assert_eq!(replacement.wallet_id(), wallet_id);
        {
            let iw = replacement.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("the replacement's info")
                .identity_manager
                .add_identity(alice.clone(), 0, wallet_id, &iw.persister)
                .expect("alice");
        }
        let stale = old
            .identity()
            .dashpay()
            .restore_pending_private_contact_requests(std::slice::from_ref(&entry), &alice_crypto)
            .await;
        assert!(
            matches!(stale, Err(PlatformWalletError::WalletNotFound(_))),
            "{stale:?}"
        );
        managed(&replacement, ALICE, |managed| {
            assert!(!managed.dashpay().private_reply_pending(&bob.id()));
        })
        .await;
        let restored = replacement
            .identity()
            .dashpay()
            .restore_pending_private_contact_requests(&[entry], &alice_crypto)
            .await
            .expect("restored");
        assert_eq!(restored, vec![(alice.id(), bob.id())]);
    }

    /// Alice's wallet, bound to a coordinator over a new store, holding one
    /// unspent input note: the private payment expiry tests pay from it.
    #[cfg(feature = "shielded")]
    struct ExpiryFixture {
        _manager: PlatformWalletManager<RecordingPersistence>,
        persistence: Arc<RecordingPersistence>,
        wallet: Arc<PlatformWallet>,
        coordinator: Arc<NetworkShieldedCoordinator>,
        subwallet: SubwalletId,
        input: ShieldedNote,
        db_path: std::path::PathBuf,
        _dir: tempfile::TempDir,
    }

    #[cfg(feature = "shielded")]
    impl ExpiryFixture {
        /// The proved height of the anchor set the expiry tests judge by.
        const ANCHOR_SET_HEIGHT: u64 = 10;
        /// The anchor the payment's record names.
        const ANCHOR: [u8; 32] = [0x7C; 32];

        /// End this process: everything but the store's directory is dropped,
        /// so the next process can open the store.
        fn exit(self) -> (tempfile::TempDir, std::path::PathBuf) {
            (self._dir, self.db_path)
        }

        async fn new() -> Self {
            let alice = identity(ALICE_PHRASE, ALICE);
            let bob = identity(BOB_PHRASE, BOB);
            // A backend that keeps the viewing key, so the wallet binds.
            let persistence = RecordingPersistence::attesting(
                PersistenceCapabilities::SHIELDED_FVK_RESTART
                    .union(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART),
            );
            let (manager, wallet) = wallet_on(
                Arc::clone(&persistence),
                ALICE_PHRASE,
                &alice,
                &[&alice, &bob],
                vec![],
            )
            .await;
            let dir = tempfile::tempdir().expect("temporary shielded store");
            let db_path = dir.path().join("tree.sqlite");
            let coordinator = Arc::new(NetworkShieldedCoordinator::new(
                Arc::clone(&wallet.identity().sdk),
                Network::Testnet,
                db_path.clone(),
                FileBackedShieldedStore::open_path(&db_path, 100).expect("the store"),
            ));
            // Bound, the coordinator holds the wallet's persister, on which it
            // notes the discharge.
            wallet
                .bind_shielded(&seed(ALICE_PHRASE), &[0], &coordinator)
                .await
                .expect("bound");
            let subwallet = SubwalletId::new(wallet.wallet_id(), 0);
            let input = ShieldedNote {
                position: 0,
                cmx: [0x11; 32],
                nullifier: [0x12; 32],
                block_height: 1,
                is_spent: false,
                value: 1_000_000_000_000,
                note_data: vec![],
            };
            coordinator
                .store()
                .write()
                .await
                .save_note(subwallet, &input)
                .expect("the input note");
            Self {
                _manager: manager,
                persistence,
                wallet,
                coordinator,
                subwallet,
                input,
                db_path,
                _dir: dir,
            }
        }

        /// Every response the mock answers is proved at `height`.
        fn prove_at(&self, height: u64) {
            let mut sdk = (*self.wallet.identity().sdk).clone();
            sdk.mock().set_response_height(height);
        }

        /// Send a private request from Alice to Bob whose payment, spending
        /// the input note against `anchor` read from a proof at
        /// `anchor_height`, is journaled and times out unconfirmed. Returns
        /// the entry paid for.
        async fn pay_unconfirmed(&self, anchor: [u8; 32], anchor_height: u64) -> BinaryData {
            let alice = identity(ALICE_PHRASE, ALICE);
            let bob = identity(BOB_PHRASE, BOB);
            let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
            let alice_signer = signer(ALICE_PHRASE, &alice);
            let paid = Arc::new(Mutex::new(Vec::new()));
            let pay = {
                let store = Arc::clone(self.coordinator.store());
                let paid = Arc::clone(&paid);
                let subwallet = self.subwallet;
                let nullifier = self.input.nullifier;
                let (sender, recipient) = (alice.id(), bob.id());
                move |entry: BinaryData, started: PaymentStarted| async move {
                    paid.lock().expect("paid").push(entry.clone());
                    let transition = private_contact_request_payment(entry);
                    arm_redrive_before_broadcast(
                        &store,
                        subwallet,
                        Some([0x7D; 32]),
                        anchor,
                        vec![nullifier],
                        &transition,
                        "private document create from shielded pool",
                        Some(PrivateContactPayment {
                            sender: sender.to_buffer(),
                            recipient: recipient.to_buffer(),
                            account_reference: started
                                .account_reference()
                                .expect("the send names its request"),
                        }),
                        Some(&started),
                        anchor_height,
                    )
                    .await?;
                    Err::<ResponseMetadata, _>(PlatformWalletError::ShieldedSpendUnconfirmed {
                        operation: "private document create from shielded pool",
                        reason: "the result wait timed out".to_string(),
                    })
                }
            };
            let sent = self
                .wallet
                .identity()
                .dashpay()
                .send_private_contact_request(
                    &alice.id(),
                    &bob.id(),
                    None,
                    AutoAcceptProofSource::None,
                    &alice_signer,
                    &alice_crypto,
                    pay,
                )
                .await;
            assert!(
                matches!(
                    sent,
                    Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
                ),
                "{sent:?}"
            );
            let entry = paid.lock().expect("paid")[0].clone();
            entry
        }

        /// The journal records a pass reads before it fetches the anchor set.
        async fn journal_snapshot(
            &self,
        ) -> Vec<(WalletId, crate::wallet::shielded::PrivatePaymentRecord)> {
            private_payment_journal_snapshot(
                &*self.coordinator.store().read().await,
                [self.wallet.wallet_id()],
            )
        }

        /// The discharge a pass runs after a note scan covering
        /// `scan_covered_height`, against `journal` and the anchor set
        /// `recorded` proved at [`Self::ANCHOR_SET_HEIGHT`].
        async fn discharge(
            &self,
            journal: &[(WalletId, crate::wallet::shielded::PrivatePaymentRecord)],
            recorded: &HashSet<[u8; 32]>,
            scan_covered_height: Option<u64>,
        ) {
            self.coordinator
                .discharge_expired_private_payments(
                    journal,
                    PrunedAnchorEvidence {
                        recorded,
                        height: Self::ANCHOR_SET_HEIGHT,
                        scan_covered_height,
                        heightless: None,
                    },
                )
                .await;
        }

        /// How many records the wallet's journal holds.
        async fn journaled(&self) -> usize {
            self.coordinator
                .store()
                .read()
                .await
                .private_payment_journal(self.wallet.wallet_id())
                .expect("the journal")
                .len()
        }

        /// Send Alice's request to Bob again with `pay`.
        async fn send_again<F, Fut>(&self, pay: F) -> Result<ContactRequest, PlatformWalletError>
        where
            F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
            Fut: Future<Output = Result<ResponseMetadata, PlatformWalletError>> + Send,
        {
            let alice = identity(ALICE_PHRASE, ALICE);
            let bob = identity(BOB_PHRASE, BOB);
            let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
            let alice_signer = signer(ALICE_PHRASE, &alice);
            self.wallet
                .identity()
                .dashpay()
                .send_private_contact_request(
                    &alice.id(),
                    &bob.id(),
                    None,
                    AutoAcceptProofSource::None,
                    &alice_signer,
                    &alice_crypto,
                    pay,
                )
                .await
        }

        /// The record stays and the pair it holds stays held.
        async fn assert_kept(&self, case: &str) {
            assert_eq!(self.journaled().await, 1, "{case}: the record stays");
            let held = self.send_again(no_payment).await;
            assert!(
                matches!(
                    held,
                    Err(PlatformWalletError::PrivateContactRequestPending(_))
                ),
                "{case}: {held:?}"
            );
        }

        /// The record is discharged, durably, and a retry to the pair pays.
        async fn assert_discharged(&self, case: &str) {
            assert_eq!(self.journaled().await, 0, "{case}: discharged");
            let retry = Arc::new(Mutex::new(Vec::new()));
            let retried = self.send_again(keep_entry(&retry)).await;
            assert!(
                matches!(
                    source_of(&retried),
                    Err(PlatformWalletError::PrivateContactRequestPending(_))
                ),
                "{case}: paid, not read back: {retried:?}"
            );
            assert_eq!(
                retry.lock().expect("retry").len(),
                1,
                "{case}: the retry pays"
            );
            let reopened =
                FileBackedShieldedStore::open_file_view(&self.db_path, 100).expect("reopened");
            assert!(
                reopened
                    .private_payment_journal(self.wallet.wallet_id())
                    .expect("the journal")
                    .is_empty(),
                "{case}: the reopened store keeps the discharge"
            );
        }
    }

    /// A private payment refused before anything was delivered is retired,
    /// its record and journal records with it, and the retirement is published
    /// before the settlement waits for the store to record its activity. So a
    /// send cancelled during that wait still leaves its pair free: a retry to
    /// the pair pays, with no restart.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_free_a_pair_whose_undelivered_settlement_was_cancelled_after_retirement() {
        use crate::wallet::shielded::{
            ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
        };
        use std::future::Future;
        use std::task::{Context, Waker};

        let fixture = ExpiryFixture::new().await;
        let pay = {
            let alice = identity(ALICE_PHRASE, ALICE);
            let bob = identity(BOB_PHRASE, BOB);
            let store = Arc::clone(fixture.coordinator.store());
            let persister = fixture.wallet.persister().clone();
            let wallet_id = fixture.wallet.wallet_id();
            let subwallet = fixture.subwallet;
            let input = fixture.input.clone();
            move |entry: BinaryData, started: PaymentStarted| async move {
                let account_reference = started
                    .account_reference()
                    .expect("the send names its request");
                pay_private_document_with_outcome(
                    &store,
                    Some(&persister),
                    wallet_id,
                    subwallet,
                    &[input],
                    ShieldedActivityEntry {
                        id: [0x7D; 32],
                        kind: ShieldedActivityKind::ShieldedSpend,
                        direction: ShieldedDirection::Out,
                        amount: 0,
                        fee: Some(0),
                        counterparty: None,
                        memo: None,
                        block_height: None,
                        status: ShieldedActivityStatus::Pending,
                        created_at_ms: 1,
                        min_note_position: None,
                        note_cmxs: vec![],
                        spent_nullifiers: vec![],
                    },
                    private_contact_request_payment(entry),
                    PrivateContactPayment {
                        sender: alice.id().to_buffer(),
                        recipient: bob.id().to_buffer(),
                        account_reference,
                    },
                    &started,
                    TestBroadcastOutcome::RefusedBeforeDelivery,
                )
                .await
            }
        };
        let wallet_id = fixture.wallet.wallet_id();
        let store = fixture.coordinator.store();
        let mut cx = Context::from_waker(Waker::noop());
        let mut send = Box::pin(fixture.send_again(pay));
        // Step the send one store section at a time: each turn a write of the
        // test's own is queued behind the send's, so the send runs one
        // section and then waits behind it. Stop once the payment was
        // journaled and then retired: the send then waits to record its
        // activity.
        let mut held = store.write().await;
        let mut journaled = false;
        let mut retired = false;
        for _ in 0..64 {
            let records = held
                .private_payment_journal(wallet_id)
                .expect("journal")
                .len();
            journaled |= records > 0;
            if journaled && records == 0 {
                retired = true;
                break;
            }
            let mut next = Box::pin(store.write());
            assert!(
                send.as_mut().poll(&mut cx).is_pending(),
                "the send waits for the store"
            );
            assert!(next.as_mut().poll(&mut cx).is_pending());
            drop(held);
            assert!(
                send.as_mut().poll(&mut cx).is_pending(),
                "the send waits behind the test's write"
            );
            held = match next.as_mut().poll(&mut cx) {
                std::task::Poll::Ready(guard) => guard,
                std::task::Poll::Pending => panic!("the test's write is next"),
            };
        }
        assert!(retired, "the payment was journaled, then retired");
        assert_eq!(
            held.get_activity_by_entry_id(fixture.subwallet, &[0x7D; 32])
                .expect("activity")
                .map(|entry| entry.status),
            Some(ShieldedActivityStatus::Pending),
            "the send waits for the store to record its activity"
        );
        // Cancelled there.
        drop(send);
        drop(held);

        let retry = Arc::new(Mutex::new(Vec::new()));
        let retried = fixture.send_again(keep_entry(&retry)).await;
        assert!(
            matches!(
                source_of(&retried),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "paid, not read back: {retried:?}"
        );
        assert_eq!(retry.lock().expect("retry").len(), 1, "the retry pays");
    }

    /// An unresolved private payment holds its pair beyond its sender
    /// identity's own state, and refuses the identity's removal (71): removed
    /// and loaded again, the identity would start with no hold. Once its entry
    /// is read back the identity's reservation settles, but the wallet's
    /// journal keeps the payment until its record is discharged: until then
    /// the pair stays held, the removal stays refused, and the identity's
    /// stored marker stays set, so a restart without shielded support holds
    /// it too. Discharged by a restoration from that read-back, with no
    /// notice given by hand, the removal goes through, and the identity loaded
    /// again through `load_identity_by_index_from_seed` (the load an
    /// external-signable wallet takes, sharing `load_identity_by_index`'s
    /// body) sends a private request that reaches its payment.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_hold_a_pair_and_its_sender_until_the_private_payment_resolves() {
        use crate::wallet::identity::network::master_key_lookup::test_support::expect_index_lookups;
        use crate::wallet::shielded::{
            ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
        };
        use dash_sdk::platform::identity_keys::{derive_identity_key, MASTER_KEY_ID};

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let fixture = ExpiryFixture::new().await;
        let wallet_id = fixture.wallet.wallet_id();
        let paid = Arc::new(Mutex::new(Vec::new()));
        let pay = {
            let store = Arc::clone(fixture.coordinator.store());
            let persister = fixture.wallet.persister().clone();
            let subwallet = fixture.subwallet;
            let input = fixture.input.clone();
            let paid = Arc::clone(&paid);
            let (sender, recipient) = (alice.id(), bob.id());
            move |entry: BinaryData, started: PaymentStarted| async move {
                paid.lock().expect("paid").push(entry.clone());
                let account_reference = started
                    .account_reference()
                    .expect("the send names its request");
                pay_private_document_with_outcome(
                    &store,
                    Some(&persister),
                    wallet_id,
                    subwallet,
                    &[input],
                    ShieldedActivityEntry {
                        id: [0x7E; 32],
                        kind: ShieldedActivityKind::ShieldedSpend,
                        direction: ShieldedDirection::Out,
                        amount: 0,
                        fee: Some(0),
                        counterparty: None,
                        memo: None,
                        block_height: None,
                        status: ShieldedActivityStatus::Pending,
                        created_at_ms: 1,
                        min_note_position: None,
                        note_cmxs: vec![],
                        spent_nullifiers: vec![],
                    },
                    private_contact_request_payment(entry),
                    PrivateContactPayment {
                        sender: sender.to_buffer(),
                        recipient: recipient.to_buffer(),
                        account_reference,
                    },
                    &started,
                    TestBroadcastOutcome::Unconfirmed,
                )
                .await
            }
        };
        let sent = fixture.send_again(pay).await;
        assert!(
            matches!(
                sent,
                Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
            ),
            "{sent:?}"
        );
        let entry = paid.lock().expect("paid")[0].clone();
        let commitment: [u8; 32] = entry.as_slice()[..32]
            .try_into()
            .expect("an entry starts with its commitment");
        let remove = || async {
            let iw = fixture.wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("the wallet")
                .identity_manager
                .remove_identity(&alice.id(), &iw.persister)
                .map(|_| ())
        };
        let refused = |result: &Result<(), PlatformWalletError>| {
            matches!(result, Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                if *recipient == bob.id())
        };
        let removed = remove().await;
        assert!(refused(&removed), "removal refused while held: {removed:?}");

        let public = fixture
            .wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "public: {public:?}"
        );
        let retry = Arc::new(Mutex::new(Vec::new()));
        let private = fixture.send_again(keep_entry(&retry)).await;
        assert!(
            matches!(
                private,
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "private: {private:?}"
        );
        assert!(retry.lock().expect("retry").is_empty(), "nothing paid");

        // Its entry lands and a private sync reads it back: the identity's
        // reservation settles, the journal record waits for its discharge.
        publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
        fixture
            .wallet
            .identity()
            .dashpay()
            .sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the entry is read back");
        managed(&fixture.wallet, ALICE, |managed| {
            assert!(!managed.dashpay().private_reply_pending(&bob.id()));
            assert!(!managed.dashpay().private_payments_unresolved());
        })
        .await;
        let persister = fixture.wallet.persister();
        assert!(
            persister.private_pair_journaled(&alice.id(), &bob.id()),
            "held until its record is discharged"
        );
        assert_eq!(
            last_marker(
                &fixture.persistence.stored.lock().expect("stored"),
                &alice.id()
            ),
            Some(true),
            "the stored marker stays set while the journal keeps the payment"
        );
        let removed = remove().await;
        assert!(refused(&removed), "still refused: {removed:?}");

        // Discharged from that read-back by a restoration.
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        assert!(fixture
            .coordinator
            .store()
            .read()
            .await
            .private_payment_journal(wallet_id)
            .expect("journal")
            .iter()
            .all(|record| record.commitment != commitment));
        assert!(
            !persister.private_pair_journaled(&alice.id(), &bob.id()),
            "the read-back discharge clears the wallet-level hold"
        );
        remove().await.expect("removed once resolved");
        // On chain the identity carries the MASTER key the seed derives at index 0, which
        // an index is looked up by; the fixture's own keys are the ones it signs with.
        let mut on_chain = alice.clone();
        on_chain.add_public_key(IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 9,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            contract_bounds: None,
            key_type: KeyType::ML_DSA_65,
            read_only: false,
            data: BinaryData::new(
                derive_identity_key(
                    &seed(ALICE_PHRASE),
                    Network::Testnet,
                    KeyType::ML_DSA_65,
                    0,
                    MASTER_KEY_ID,
                )
                .expect("derives")
                .public_key_data,
            ),
            disabled_at: None,
        }));
        let mut sdk = (*fixture.wallet.identity().sdk).clone();
        expect_index_lookups(
            &mut sdk,
            &seed(ALICE_PHRASE),
            Network::Testnet,
            0,
            &[(KeyType::ML_DSA_65, on_chain)],
        )
        .await;
        fixture
            .wallet
            .identity()
            .load_identity_by_index_from_seed(0, &seed(ALICE_PHRASE))
            .await
            .expect("loaded")
            .expect("found at index 0");
        let private = fixture.send_again(keep_entry(&retry)).await;
        assert!(
            matches!(
                source_of(&private),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "paid, not read back: {private:?}"
        );
        assert_eq!(
            retry.lock().expect("retry").len(),
            1,
            "a private request reaches its payment"
        );
    }

    /// A sender identity is not removed while a contact request of it is in
    /// flight (71), whichever channel: a public request parked at its host
    /// signature holds its claim, and a private one parked at the signature
    /// of the request it seals holds its reservation. Removed and loaded again in either
    /// window, the identity would start with no hold, and the other channel
    /// could publish the pair or pay for it.
    #[tokio::test]
    async fn should_refuse_removing_a_sender_while_a_contact_request_is_in_flight() {
        use dash_sdk::query_types::IdentityContractNonceFetcher;
        use std::sync::Arc as StdArc;
        use tokio::sync::Notify;

        #[derive(Debug)]
        struct ParkedSigner {
            inner: simple_signer::signer::SimpleSigner,
            called: StdArc<Notify>,
            release: StdArc<Notify>,
        }
        #[async_trait::async_trait]
        impl Signer<IdentityPublicKey> for ParkedSigner {
            async fn sign(
                &self,
                key: &IdentityPublicKey,
                data: &[u8],
            ) -> Result<BinaryData, ProtocolError> {
                self.called.notify_one();
                self.release.notified().await;
                self.inner.sign(key, data).await
            }
            async fn sign_create_witness(
                &self,
                key: &IdentityPublicKey,
                data: &[u8],
            ) -> Result<AddressWitness, ProtocolError> {
                self.inner.sign_create_witness(key, data).await
            }
            fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
                self.inner.can_sign_with(key)
            }
        }

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        for public in [true, false] {
            let (_manager, alice_wallet) =
                classical_wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
            let wallet_id = alice_wallet.wallet_id();
            let mut sdk = (*alice_wallet.identity().sdk).clone();
            sdk.mock()
                .expect_fetch(
                    (
                        alice.id(),
                        dashpay_contract().expect("bundled DashPay").id(),
                    ),
                    Some(IdentityContractNonceFetcher(3)),
                )
                .await
                .expect("the nonce read");
            let called = StdArc::new(Notify::new());
            let release = StdArc::new(Notify::new());
            let send = {
                let wallet = Arc::clone(&alice_wallet);
                let (alice_id, bob_id) = (alice.id(), bob.id());
                let (called, release) = (StdArc::clone(&called), StdArc::clone(&release));
                let alice_signer = signer(ALICE_PHRASE, &alice);
                tokio::spawn(async move {
                    let signer = ParkedSigner {
                        inner: alice_signer,
                        called,
                        release,
                    };
                    let crypto =
                        SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
                    if public {
                        wallet
                            .identity()
                            .dashpay()
                            .send_contact_request_with_external_signer(
                                &alice_id,
                                &bob_id,
                                None,
                                AutoAcceptProofSource::None,
                                &signer,
                                &crypto,
                            )
                            .await
                            .map(|_| ())
                    } else {
                        wallet
                            .identity()
                            .dashpay()
                            .send_private_contact_request(
                                &alice_id,
                                &bob_id,
                                None,
                                AutoAcceptProofSource::None,
                                &signer,
                                &crypto,
                                |_: BinaryData, _: PaymentStarted| {
                                    std::future::ready(Err::<ResponseMetadata, _>(
                                        PlatformWalletError::ShieldedBroadcastFailed(
                                            "not paid in this test".to_string(),
                                        ),
                                    ))
                                },
                            )
                            .await
                            .map(|_| ())
                    }
                })
            };
            tokio::time::timeout(Duration::from_secs(5), called.notified())
                .await
                .expect("the send is in flight");
            let removed = {
                let iw = alice_wallet.identity();
                let mut wm = iw.wallet_manager.write().await;
                wm.get_wallet_info_mut(&wallet_id)
                    .expect("the wallet")
                    .identity_manager
                    .remove_identity(&alice.id(), &iw.persister)
                    .map(|_| ())
            };
            assert!(
                matches!(&removed, Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                    if *recipient == bob.id()),
                "public {public}: {removed:?}"
            );
            release.notify_one();
            let _ = send.await.expect("send task");
            managed(&alice_wallet, ALICE, |_| {}).await;
        }
    }

    /// The wallet holds a private payment's pair from just before its journal
    /// records are saved; a payment whose records were not saved, here one
    /// spending no note, paid nothing and holds nothing.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_not_hold_a_pair_for_a_payment_whose_journal_records_were_not_saved() {
        use crate::wallet::shielded::{
            ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
        };

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let fixture = ExpiryFixture::new().await;
        let persister = fixture.wallet.persister().clone();
        let paid = pay_private_document_with_outcome(
            fixture.coordinator.store(),
            Some(&persister),
            fixture.wallet.wallet_id(),
            fixture.subwallet,
            &[],
            ShieldedActivityEntry {
                id: [0x7F; 32],
                kind: ShieldedActivityKind::ShieldedSpend,
                direction: ShieldedDirection::Out,
                amount: 0,
                fee: Some(0),
                counterparty: None,
                memo: None,
                block_height: None,
                status: ShieldedActivityStatus::Pending,
                created_at_ms: 1,
                min_note_position: None,
                note_cmxs: vec![],
                spent_nullifiers: vec![],
            },
            private_contact_request_payment(BinaryData::new(vec![0x5F; 589])),
            PrivateContactPayment {
                sender: alice.id().to_buffer(),
                recipient: bob.id().to_buffer(),
                account_reference: 1,
            },
            &PaymentStarted::default(),
            TestBroadcastOutcome::Unconfirmed,
        )
        .await;
        assert!(paid.is_err(), "{paid:?}");
        assert!(fixture
            .coordinator
            .store()
            .read()
            .await
            .private_payment_journal(fixture.wallet.wallet_id())
            .expect("journal")
            .is_empty());
        assert!(!persister.private_pair_journaled(&alice.id(), &bob.id()));
    }

    /// A payment restored while the wallet did not manage its sender holds the
    /// pair for that sender once it is loaded, through the wallet-level hold
    /// its commitment owns: so its discharge releases the pair, and a retry
    /// pays with no other restoration.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_release_an_absent_sender_s_pair_once_its_payment_is_discharged() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let wallet_id = alice_wallet.wallet_id();
        let commitment = [0x5C; 32];
        {
            let iw = alice_wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("the wallet")
                .identity_manager
                .remove_identity(&alice.id(), &iw.persister)
                .expect("removed");
        }
        let view = alice_wallet.identity().dashpay();
        let restored = view
            .restore_private_payments(&[(alice.id(), bob.id(), 1, commitment, None)], true)
            .await
            .expect("restored");
        assert!(restored.is_empty(), "the sender is not managed");
        {
            let iw = alice_wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("the wallet")
                .identity_manager
                .add_identity(alice.clone(), 0, wallet_id, &iw.persister)
                .expect("loaded");
        }
        let send = |kept: Arc<Mutex<Vec<BinaryData>>>| {
            let view = alice_wallet.identity().dashpay();
            let (alice_id, bob_id) = (alice.id(), bob.id());
            let (signer, crypto) = (&alice_signer, &alice_crypto);
            async move {
                view.send_private_contact_request(
                    &alice_id,
                    &bob_id,
                    None,
                    AutoAcceptProofSource::None,
                    signer,
                    crypto,
                    keep_entry(&kept),
                )
                .await
            }
        };
        let kept = Arc::new(Mutex::new(Vec::new()));
        let held = send(Arc::clone(&kept)).await;
        assert!(
            matches!(
                held,
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "{held:?}"
        );
        assert!(kept.lock().expect("kept").is_empty(), "held: nothing paid");

        alice_wallet
            .persister()
            .note_discharged_private_entries([commitment]);
        let retried = send(Arc::clone(&kept)).await;
        assert!(
            matches!(
                source_of(&retried),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "paid, not read back: {retried:?}"
        );
        assert_eq!(kept.lock().expect("kept").len(), 1, "the retry pays");
    }

    /// A payment a restoration from the journal finds unresolved holds its
    /// pair at the wallet too, and refuses its sender's removal (71): the
    /// identity stays, and a public request to the pair is refused.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_refuse_removing_a_sender_holding_a_restored_payment() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let view = alice_wallet.identity().dashpay();
        let restored = view
            .restore_private_payments(&[(alice.id(), bob.id(), 1, [0x5E; 32], None)], true)
            .await
            .expect("restored");
        assert_eq!(restored, vec![(alice.id(), bob.id())]);
        {
            let iw = alice_wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            let removed = wm
                .get_wallet_info_mut(&alice_wallet.wallet_id())
                .expect("the wallet")
                .identity_manager
                .remove_identity(&alice.id(), &iw.persister);
            assert!(
                matches!(&removed, Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                    if *recipient == bob.id()),
                "{removed:?}"
            );
        }
        let public = view
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "{public:?}"
        );
    }

    /// A journal record with no anchor height, saved while the store's tree
    /// held `TREE` leaves. A store that held no tree when it was opened bounds
    /// no such anchor, so the record stays. Reopened, its height stays
    /// unknown, and it is discharged only with the pool proved, at or below
    /// the set's height, to hold `TREE` leaves or more, the scan covering the
    /// set and the store read through its end at that height lacking its
    /// entry. Evidence a block behind the anchor, every proof at H - 1 and the
    /// pool short of its tree, discharges nothing.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_discharge_a_reopened_heightless_journal_record_only_once_the_pool_reached_its_tree(
    ) {
        const TREE: u64 = 4;

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let fixture = ExpiryFixture::new().await;
        let height = ExpiryFixture::ANCHOR_SET_HEIGHT;
        fixture.prove_at(height);
        let wallet_id = fixture.wallet.wallet_id();
        let record = PrivatePaymentRecord {
            account_index: 0,
            activity_id: [0x71; 32],
            anchor: ExpiryFixture::ANCHOR,
            anchor_height: None,
            commitment: [0x72; 32],
            payment: PrivateContactPayment {
                sender: alice.id().to_buffer(),
                recipient: bob.id().to_buffer(),
                account_reference: 1,
            },
            nullifiers: vec![fixture.input.nullifier],
            entry_hash: None,
            store_position: None,
        };
        {
            let mut store = fixture.coordinator.store().write().await;
            for leaf in 0..TREE {
                store
                    .append_commitment(&[leaf as u8 + 1; 32], true)
                    .expect("appended");
            }
            store
                .journal_private_payments(wallet_id, std::slice::from_ref(&record))
                .expect("journaled");
        }
        let recorded = HashSet::new();
        // The store held no tree when it was opened: no bound.
        let journal = fixture.journal_snapshot().await;
        assert_eq!(
            heightless_tree_bounds(&*fixture.coordinator.store().read().await, &[], &journal),
            None,
            "no tree held at open"
        );
        fixture.discharge(&journal, &recorded, Some(height)).await;
        assert_eq!(fixture.journaled().await, 1, "unbounded");

        // Saved by an earlier process: this one reopens the store.
        let reopened = NetworkShieldedCoordinator::new(
            Arc::clone(&fixture.wallet.identity().sdk),
            Network::Testnet,
            fixture.db_path.clone(),
            FileBackedShieldedStore::open_file_view(&fixture.db_path, 100).expect("reopened"),
        );
        let records = |coordinator: &NetworkShieldedCoordinator| {
            let store = Arc::clone(coordinator.store());
            async move {
                store
                    .read()
                    .await
                    .private_payment_journal(wallet_id)
                    .expect("journal")
            }
        };
        let journal: Vec<(WalletId, PrivatePaymentRecord)> = records(&reopened)
            .await
            .into_iter()
            .map(|record| (wallet_id, record))
            .collect();
        assert_eq!(journal[0].1.anchor_height, None, "its height stays unknown");
        let (tree_bound, anchor_floors) =
            heightless_tree_bounds(&*reopened.store().read().await, &[], &journal)
                .expect("bounded");
        assert_eq!(tree_bound, TREE, "the tree the earlier process held");
        // (set height, scan coverage, pool leaves and their height, discharged)
        let cases = [
            (
                height - 1,
                height - 1,
                (TREE - 1, height - 1),
                false,
                "a block behind",
            ),
            (
                height,
                height,
                (TREE - 1, height),
                false,
                "the pool short of the tree",
            ),
            (
                height,
                height,
                (TREE, height + 1),
                false,
                "the pool proved above the set",
            ),
            (
                height,
                height - 1,
                (TREE, height),
                false,
                "the scan below the set",
            ),
            (height, height, (TREE, height), true, "proven"),
        ];
        for (set_height, covered, (pool_leaves, pool_height), discharged, case) in cases {
            let heightless = HeightlessAnchorEvidence {
                tree_bound,
                pool_leaves,
                pool_height,
                anchor_floors: anchor_floors.clone(),
            };
            reopened
                .discharge_expired_private_payments(
                    &journal,
                    PrunedAnchorEvidence {
                        recorded: &recorded,
                        height: set_height,
                        scan_covered_height: Some(covered),
                        heightless: Some(&heightless),
                    },
                )
                .await;
            assert_eq!(records(&reopened).await.is_empty(), discharged, "{case}");
        }
        assert!(
            FileBackedShieldedStore::open_file_view(&fixture.db_path, 100)
                .expect("reopened again")
                .private_payment_journal(wallet_id)
                .expect("journal")
                .is_empty()
        );
    }

    /// An expiry read that finds a candidate's entry in the store shows its
    /// payment executed: the record stays, holding its pair until a private
    /// sync reads the entry back and records the request, and no later pass
    /// reads the store again for it.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_not_read_the_store_again_for_an_entry_an_expiry_read_found() {
        use dash_sdk::dapi_grpc::platform::v0::GetPrivateDocumentEntriesRequest;
        use dash_sdk::platform::Query;

        let fixture = ExpiryFixture::new().await;
        let height = ExpiryFixture::ANCHOR_SET_HEIGHT;
        fixture.prove_at(height);
        let entry = fixture.pay_unconfirmed(ExpiryFixture::ANCHOR, height).await;
        publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
        let mut sdk = (*fixture.wallet.identity().sdk).clone();
        let request: GetPrivateDocumentEntriesRequest = PrivateDocumentEntriesQuery::new(
            dashpay_contract().expect("bundled DashPay").id(),
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
            0,
        )
        .query(&sdk.query_settings())
        .expect("encodes");
        let recorded = HashSet::new();
        let journal = fixture.journal_snapshot().await;

        let before = sdk.mock().request_count(&request).await;
        fixture.discharge(&journal, &recorded, Some(height)).await;
        let read = sdk.mock().request_count(&request).await;
        assert!(read > before, "the expiry read the store");
        assert_eq!(
            fixture.journaled().await,
            1,
            "landed: kept for its read-back"
        );

        fixture.discharge(&journal, &recorded, Some(height)).await;
        assert_eq!(
            sdk.mock().request_count(&request).await,
            read,
            "no store read for it again"
        );
        assert_eq!(fixture.journaled().await, 1);
    }

    /// A private payment read back, its journal record then discharged by the
    /// coordinator as every sync pass does: the read-back settles the
    /// identity's own reservation and stores its marker set, as the journal
    /// still keeps the payment, and the next public request, releasing what
    /// the discharge freed, stores it cleared although the identity's own part
    /// was already clear. Reloaded from that record, as any build loads it,
    /// the identity holds no public request back.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_store_the_marker_cleared_once_a_read_back_payment_is_discharged() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let fixture = ExpiryFixture::new().await;
        let marker = || {
            last_marker(
                &fixture.persistence.stored.lock().expect("stored"),
                &alice.id(),
            )
        };
        let entry = fixture
            .pay_unconfirmed(ExpiryFixture::ANCHOR, ExpiryFixture::ANCHOR_SET_HEIGHT)
            .await;
        assert_eq!(marker(), Some(true), "marked before paying");
        // The wallet holds the pair from the journal too, as a payment's
        // submission or a restoration notes it.
        fixture
            .wallet
            .restore_private_contact_payments(&fixture.coordinator)
            .await
            .expect("restored");
        let persister = fixture.wallet.persister();
        assert!(persister.private_pair_journaled(&alice.id(), &bob.id()));

        // Read back: the identity's own reservation settles, and the journal
        // still keeps the payment, so the marker stays set.
        publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
        let view = fixture.wallet.identity().dashpay();
        view.sync_private_contact_requests(&alice_crypto, 4)
            .await
            .expect("the entry is read back");
        assert!(!pending_to(&fixture.wallet, ALICE, &bob).await, "settled");
        assert!(persister.private_pair_journaled(&alice.id(), &bob.id()));
        assert_eq!(marker(), Some(true), "the journal still keeps it");

        // The coordinator's ordinary discharge of the records read back.
        fixture
            .coordinator
            .discharge_read_back_private_payments()
            .await;
        assert_eq!(fixture.journaled().await, 0, "discharged");
        assert!(!persister.private_pair_journaled(&alice.id(), &bob.id()));

        // The next public request releases what the discharge freed and
        // stores the marker cleared, before it is decided on the pair.
        let public = view
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(
                    _
                ))
            ),
            "{public:?}"
        );
        assert_eq!(marker(), Some(false), "stored cleared");

        // Reloaded from the record last stored, the identity is not held.
        let kept = Arc::new(
            scan_state_snapshot(&fixture.wallet, &alice.id(), marker().expect("stored")).await,
        );
        // The store as the earlier process left it, read from its cursor.
        let manager = PlatformWalletManager::new(
            Arc::new(
                dashpay_sdk(
                    &[&alice, &bob],
                    vec![entry.to_vec()],
                    PlatformVersion::latest(),
                    None,
                )
                .await,
            ),
            Arc::clone(&kept),
            Arc::new(NoopEventHandler),
        );
        manager
            .load_from_persistor()
            .await
            .expect("the relaunch loads");
        // A host keeping the private scan state configures the shielded store
        // at activation: until then, a loaded wallet is held.
        #[cfg(feature = "shielded")]
        let _store = {
            let dir = tempfile::tempdir().expect("temporary shielded store");
            manager
                .configure_shielded(dir.path().join("tree.sqlite"))
                .await
                .expect("the shielded store is configured");
            dir
        };
        let restarted = manager
            .get_wallet(&fixture.wallet.wallet_id())
            .await
            .expect("the relaunched wallet");
        assert!(!restarted.private_payments_held().await);
        assert!(
            restarted
                .identity()
                .dashpay()
                .private_contact_readiness(&alice.id())
                .await
                .expect("the readiness")
                .private_payments_restored
        );
        // Past the hold, the send is decided on the pair itself: its channel
        // is private, as the request read back shows.
        let public = restarted
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(recipient))
                    if recipient == bob.id()
            ),
            "{public:?}"
        );
    }

    /// The store read that shows a payment's entry absent counts a page by the
    /// lowest of its reads: a page completed at the floor from a first read
    /// one block below it does not show the store at the floor, and the read
    /// fails; read wholly at the floor, it shows the entry absent.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_not_take_a_store_page_completed_from_below_the_floor_as_absence() {
        let fixture = ExpiryFixture::new().await;
        let floor = ExpiryFixture::ANCHOR_SET_HEIGHT;
        let filler = |byte: u8| vec![byte; 64];
        let page = |start: u64, entries: Vec<Vec<u8>>, total: u64| {
            let mut page = store_page(start, entries);
            page.chunk_power = Some(1);
            page.total_count = total;
            page
        };
        let contract = dashpay_contract().expect("bundled DashPay");
        let query = |start| {
            PrivateDocumentEntriesQuery::new(
                contract.id(),
                PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                start,
            )
        };
        let mut sdk = (*fixture.wallet.identity().sdk).clone();
        {
            let mut mock = sdk.mock();
            for (start, page) in [
                (0, page(0, vec![filler(0xA0), filler(0xA1)], 4)),
                (2, page(2, vec![filler(0xA2)], 3)),
                (3, page(3, vec![filler(0xA3)], 4)),
            ] {
                mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query(start))
                    .await;
                mock.expect_fetch(query(start), Some(page))
                    .await
                    .expect("page expectation");
            }
            mock.set_response_height(floor)
                .set_response_height_for::<PrivateDocumentEntries, _>(query(2), floor - 1);
        }
        let candidates = HashSet::from([[0x72; 32]]);
        let below = fixture
            .coordinator
            .private_contact_requests_held(
                &(candidates)
                    .iter()
                    .map(|commitment| (*commitment, None))
                    .collect(),
                0,
                floor,
            )
            .await;
        assert!(below.is_err(), "{below:?}");

        sdk.mock()
            .set_response_height_for::<PrivateDocumentEntries, _>(query(2), floor);
        let held = fixture
            .coordinator
            .private_contact_requests_held(
                &(candidates)
                    .iter()
                    .map(|commitment| (*commitment, None))
                    .collect(),
                0,
                floor,
            )
            .await
            .expect("read at the floor");
        assert!(held.is_empty(), "absent");
    }

    /// A wallet removed while a private payment of its identity may still
    /// execute keeps that payment in the shielded store's journal, which
    /// outlives the removal, and a wallet re-created under its id holds the
    /// payment's pair from it. With the store configured, the journal is read
    /// as the wallet registers: once its identity is loaded, its public
    /// request is refused as pending. With none configured yet, the wallet is
    /// held until one is, as its persister keeps the private scan state:
    /// refused as not restored, then held as pending once
    /// `configure_shielded` reads the journal. Configuring the store also
    /// reads it for a wallet registered before.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_hold_the_journaled_pairs_of_a_wallet_re_created_under_its_id() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let alice_seed = seed(ALICE_PHRASE);
        let (alice_id, bob_id) = (alice.id(), bob.id());
        for configured_first in [true, false] {
            let dir = tempfile::tempdir().expect("temporary shielded store");
            let path = dir.path().join("tree.sqlite");
            let manager = PlatformWalletManager::new(
                Arc::new(
                    dashpay_sdk(&[&alice, &bob], vec![], PlatformVersion::latest(), None).await,
                ),
                Arc::new(NoPersistence),
                Arc::new(NoopEventHandler),
            );
            let create = || {
                manager.create_wallet_from_seed_bytes(
                    Network::Testnet,
                    &alice_seed,
                    WalletAccountCreationOptions::Default,
                    Some(0),
                )
            };
            let first = create().await.expect("the wallet");
            let wallet_id = first.wallet_id();
            // A private payment from Alice to Bob that may still execute.
            FileBackedShieldedStore::open_path(&path, 100)
                .expect("the store")
                .journal_private_payments(
                    wallet_id,
                    &[PrivatePaymentRecord {
                        account_index: 0,
                        activity_id: [0x71; 32],
                        anchor: [0x7C; 32],
                        anchor_height: Some(1),
                        commitment: [0x72; 32],
                        payment: PrivateContactPayment {
                            sender: alice.id().to_buffer(),
                            recipient: bob.id().to_buffer(),
                            account_reference: 1,
                        },
                        nullifiers: vec![[0x12; 32]],
                        entry_hash: None,
                        store_position: None,
                    }],
                )
                .expect("journaled");
            if configured_first {
                manager
                    .configure_shielded(&path)
                    .await
                    .expect("the shielded store is configured");
                assert!(
                    first
                        .persister()
                        .private_pair_journaled(&alice.id(), &bob.id()),
                    "configuring reads the journal of a wallet no load held"
                );
            }

            manager.remove_wallet(&wallet_id).await.expect("removed");
            let recreated = create().await.expect("re-created under its id");
            assert_eq!(recreated.wallet_id(), wallet_id);
            {
                let iw = recreated.identity();
                let mut wm = iw.wallet_manager.write().await;
                wm.get_wallet_info_mut(&wallet_id)
                    .expect("wallet info")
                    .identity_manager
                    .add_identity(alice.clone(), 0, wallet_id, &iw.persister)
                    .expect("Alice, loaded again");
            }
            let view = recreated.identity().dashpay();
            let public = || {
                view.send_contact_request_with_external_signer(
                    &alice_id,
                    &bob_id,
                    None,
                    AutoAcceptProofSource::None,
                    &alice_signer,
                    &alice_crypto,
                )
            };
            if !configured_first {
                let held = public().await;
                assert!(
                    matches!(
                        held,
                        Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
                    ),
                    "{held:?}"
                );
                manager
                    .configure_shielded(&path)
                    .await
                    .expect("the shielded store is configured");
            }
            assert!(
                recreated
                    .persister()
                    .private_pair_journaled(&alice.id(), &bob.id()),
                "held from the journal, configured first: {configured_first}"
            );
            let pending = public().await;
            assert!(
                matches!(
                    pending,
                    Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                        if recipient == bob.id()
                ),
                "configured first: {configured_first}: {pending:?}"
            );
        }
    }

    /// Journal, in the shielded store at `path`, a private payment from Alice to
    /// Bob made by wallet `wallet_id` that may still execute.
    #[cfg(feature = "shielded")]
    fn journal_alice_to_bob(path: &std::path::Path, wallet_id: WalletId) {
        let (alice, bob) = (identity(ALICE_PHRASE, ALICE), identity(BOB_PHRASE, BOB));
        FileBackedShieldedStore::open_path(path, 100)
            .expect("the store")
            .journal_private_payments(
                wallet_id,
                &[PrivatePaymentRecord {
                    account_index: 0,
                    activity_id: [0x71; 32],
                    anchor: [0x7C; 32],
                    anchor_height: Some(1),
                    commitment: [0x72; 32],
                    payment: PrivateContactPayment {
                        sender: alice.id().to_buffer(),
                        recipient: bob.id().to_buffer(),
                        account_reference: 1,
                    },
                    nullifiers: vec![[0x12; 32]],
                    entry_hash: None,
                    store_position: None,
                }],
            )
            .expect("journaled");
    }

    /// A manager over `persistence`, with Alice and Bob known to its SDK.
    async fn manager_on<P: PlatformWalletPersistence + 'static>(
        persistence: Arc<P>,
    ) -> PlatformWalletManager<P> {
        manager_at(persistence, PlatformVersion::latest()).await
    }

    /// [`manager_on`] on a network at `platform_version`.
    async fn manager_at<P: PlatformWalletPersistence + 'static>(
        persistence: Arc<P>,
        platform_version: &'static PlatformVersion,
    ) -> PlatformWalletManager<P> {
        let (alice, bob) = (identity(ALICE_PHRASE, ALICE), identity(BOB_PHRASE, BOB));
        PlatformWalletManager::new(
            Arc::new(dashpay_sdk(&[&alice, &bob], vec![], platform_version, None).await),
            persistence,
            Arc::new(NoopEventHandler),
        )
    }

    /// `manager`'s wallet of `phrase`, created as a host creates one, holding
    /// `own` as loaded from Platform: a fresh managed identity, no marker.
    async fn create_holding<P: PlatformWalletPersistence + 'static>(
        manager: &PlatformWalletManager<P>,
        phrase: &str,
        own: &Identity,
    ) -> Arc<PlatformWallet> {
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed(phrase),
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("the wallet");
        let iw = wallet.identity();
        let mut wm = iw.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet.wallet_id())
            .expect("wallet info")
            .identity_manager
            .add_identity(own.clone(), 0, wallet.wallet_id(), &iw.persister)
            .expect("the identity");
        drop(wm);
        wallet
    }

    /// A persister that kept a removed wallet's marked private scan state
    /// record, as `ClientStartState::retained_private_contact_scan_states`
    /// asks, and holds nothing else of it.
    struct RetainingPersistence {
        wallet_id: WalletId,
        owner: Identifier,
        capabilities: PersistenceCapabilities,
    }

    impl PlatformWalletPersistence for RetainingPersistence {
        fn persistence_capabilities(&self) -> PersistenceCapabilities {
            self.capabilities
        }

        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            let mut state = ClientStartState::default();
            state.retained_private_contact_scan_states.insert(
                self.wallet_id,
                BTreeMap::from([(
                    self.owner,
                    PrivateContactRequestsPosition {
                        position: 7,
                        key_fingerprint: [0x5C; 32],
                        private_payments_unresolved: true,
                    },
                )]),
            );
            Ok(state)
        }
    }

    /// An identity whose private scan state record its persister kept marked
    /// after the wallet was removed is held once the same seed is registered
    /// again by a new manager and the identity loaded afresh from Platform,
    /// before any shielded store is configured, in every build: a public
    /// request is refused as not restored. Its read starts from the store's
    /// start, not the position kept, as the requests read before it went
    /// with the wallet's other rows.
    #[tokio::test]
    async fn should_hold_an_identity_whose_marked_record_outlived_its_wallet() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let wallet_id = {
            let manager = manager_on(RecordingPersistence::attesting(
                PersistenceCapabilities::NONE,
            ))
            .await;
            let first = create_holding(&manager, ALICE_PHRASE, &alice).await;
            let wallet_id = first.wallet_id();
            manager.remove_wallet(&wallet_id).await.expect("removed");
            wallet_id
        };
        for capabilities in [
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
            PersistenceCapabilities::NONE,
        ] {
            let manager = manager_on(Arc::new(RetainingPersistence {
                wallet_id,
                owner: alice.id(),
                capabilities,
            }))
            .await;
            let again = create_holding(&manager, ALICE_PHRASE, &alice).await;
            assert_eq!(again.wallet_id(), wallet_id);
            managed(&again, ALICE, |managed| {
                assert!(
                    managed.dashpay().private_payments_unrestored(),
                    "held by the kept marker"
                );
                assert_eq!(
                    managed.dashpay().private_contact_requests_position(),
                    0,
                    "read from the store's start"
                );
            })
            .await;
            let public = again
                .identity()
                .dashpay()
                .send_contact_request_with_external_signer(
                    &alice.id(),
                    &bob.id(),
                    None,
                    AutoAcceptProofSource::None,
                    &alice_signer,
                    &alice_crypto,
                )
                .await;
            assert!(
                matches!(
                    public,
                    Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
                ),
                "{capabilities:?}: {public:?}"
            );
        }
    }

    /// A load honours a record its persister kept marked for the wallet's id
    /// after an earlier wallet under it was removed, though the identity's
    /// own record is cleared: the loaded identity is held.
    #[tokio::test]
    async fn should_hold_a_loaded_identity_whose_record_a_persister_kept_marked() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let (_before_manager, before) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let mut kept = scan_state_snapshot(&before, &alice.id(), false).await;
        kept.retained = BTreeMap::from([(
            before.wallet_id(),
            BTreeMap::from([(
                alice.id(),
                PrivateContactRequestsPosition {
                    position: 3,
                    key_fingerprint: [0x5C; 32],
                    private_payments_unresolved: true,
                },
            )]),
        )]);
        let manager = PlatformWalletManager::new(
            Arc::new(dashpay_sdk(&[&alice, &bob], vec![], PlatformVersion::latest(), None).await),
            Arc::new(kept),
            Arc::new(NoopEventHandler),
        );
        manager
            .load_from_persistor()
            .await
            .expect("the relaunch loads");
        let restarted = manager
            .get_wallet(&before.wallet_id())
            .await
            .expect("the relaunched wallet");
        managed(&restarted, ALICE, |managed| {
            assert!(managed.dashpay().private_payments_unrestored());
        })
        .await;
    }

    /// A wallet published with no shielded store configured, its persister
    /// keeping the private scan state, is held until the journal is read,
    /// whatever its history: a fresh wallet is refused as not restored, and
    /// the store, configured, releases it when its journal holds nothing. A
    /// wallet removed while a private payment of its may still execute, and
    /// registered again from the same seed by a new manager, as after a
    /// restart, before the store is configured, with its identity loaded
    /// afresh from Platform (no marker, no history in this manager), is
    /// refused as not restored too, and as pending once the store's journal is
    /// read. A persister that does not keep the scan state, so cannot pay a
    /// private request, is never held for want of a store.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_hold_a_wallet_published_with_no_shielded_store_until_its_journal_is_read() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let attesting = || {
            RecordingPersistence::attesting(
                PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
            )
        };
        let (alice_id, bob_id) = (alice.id(), bob.id());
        let (alice_crypto, alice_signer) = (&alice_crypto, &alice_signer);
        let public = |wallet: Arc<PlatformWallet>| async move {
            wallet
                .identity()
                .dashpay()
                .send_contact_request_with_external_signer(
                    &alice_id,
                    &bob_id,
                    None,
                    AutoAcceptProofSource::None,
                    alice_signer,
                    alice_crypto,
                )
                .await
        };
        let not_restored = |result: &Result<ContactRequest, PlatformWalletError>| {
            matches!(
                result,
                Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
            )
        };

        // A fresh wallet, an empty journal.
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let path = dir.path().join("tree.sqlite");
        let manager = manager_on(attesting()).await;
        let fresh = create_holding(&manager, ALICE_PHRASE, &alice).await;
        assert!(fresh.private_payments_held().await, "held with no store");
        let held = public(Arc::clone(&fresh)).await;
        assert!(not_restored(&held), "{held:?}");
        manager
            .configure_shielded(&path)
            .await
            .expect("the shielded store is configured");
        assert!(
            !fresh.private_payments_held().await,
            "an empty journal releases it"
        );

        // Removed with a payment journaled, registered again by a new manager
        // before the store is configured.
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let path = dir.path().join("tree.sqlite");
        let before = manager_on(attesting()).await;
        let removed = create_holding(&before, ALICE_PHRASE, &alice).await;
        let wallet_id = removed.wallet_id();
        journal_alice_to_bob(&path, wallet_id);
        before.remove_wallet(&wallet_id).await.expect("removed");
        drop(removed);
        drop(before);
        let after = manager_on(attesting()).await;
        let again = create_holding(&after, ALICE_PHRASE, &alice).await;
        assert_eq!(again.wallet_id(), wallet_id);
        let held = public(Arc::clone(&again)).await;
        assert!(not_restored(&held), "before configure: {held:?}");
        after
            .configure_shielded(&path)
            .await
            .expect("the shielded store is configured");
        assert!(again
            .persister()
            .private_pair_journaled(&alice.id(), &bob.id()));
        let pending = public(Arc::clone(&again)).await;
        assert!(
            matches!(
                pending,
                Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                    if recipient == bob.id()
            ),
            "after configure: {pending:?}"
        );

        // A persister that does not keep the scan state.
        let manager = manager_on(RecordingPersistence::attesting(
            PersistenceCapabilities::NONE,
        ))
        .await;
        let unheld = create_holding(&manager, ALICE_PHRASE, &alice).await;
        assert!(
            !unheld.private_payments_held().await,
            "never held for want of a store"
        );
    }

    /// With the store configured, a wallet removed and created again under its
    /// id, its journal holding nothing, is not held: no history of the id is
    /// kept, so a registration retried after one that failed or was removed is
    /// a first one.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_not_hold_a_wallet_created_again_over_an_empty_journal() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let manager = manager_on(RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        ))
        .await;
        manager
            .configure_shielded(dir.path().join("tree.sqlite"))
            .await
            .expect("the shielded store is configured");
        let first = create_holding(&manager, ALICE_PHRASE, &alice).await;
        assert!(!first.private_payments_held().await);
        let wallet_id = first.wallet_id();
        manager.remove_wallet(&wallet_id).await.expect("removed");
        let again = create_holding(&manager, ALICE_PHRASE, &alice).await;
        assert!(
            !again.private_payments_held().await,
            "created again, not held"
        );
    }

    /// A registration racing the store's configuration ends restored, however
    /// the two interleave: one that found no store holds the wallet, and the
    /// configuration either finds it published or the registration finds the
    /// store once it published it.
    #[cfg(feature = "shielded")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn should_restore_a_wallet_registered_while_the_store_is_configured() {
        let alice = identity(ALICE_PHRASE, ALICE);
        for _ in 0..6 {
            let dir = tempfile::tempdir().expect("temporary shielded store");
            let path = dir.path().join("tree.sqlite");
            let manager = Arc::new(
                manager_on(RecordingPersistence::attesting(
                    PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
                ))
                .await,
            );
            let configuring = {
                let manager = Arc::clone(&manager);
                tokio::spawn(async move { manager.configure_shielded(&path).await })
            };
            let wallet = create_holding(&manager, ALICE_PHRASE, &alice).await;
            configuring
                .await
                .expect("the configuration runs")
                .expect("the shielded store is configured");
            let restored = tokio::time::timeout(Duration::from_secs(5), async {
                while wallet.private_payments_held().await {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await;
            assert!(restored.is_ok(), "the wallet stays held");
        }
    }

    /// A wallet still held once it is published, under a store configured
    /// since its registration found none, is restored by the check the
    /// registration makes once the wallet is published: the configuration's
    /// own walk ran before the wallet was published, so it did not see it.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_restore_a_wallet_still_held_once_published_under_a_store_configured_since() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let manager = manager_on(RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        ))
        .await;
        manager
            .configure_shielded(dir.path().join("tree.sqlite"))
            .await
            .expect("the shielded store is configured");
        let wallet = create_holding(&manager, ALICE_PHRASE, &alice).await;
        // As the registration's check before the store was configured left it.
        wallet
            .persister()
            .hold_until_private_payments_restored()
            .await;
        manager
            .restore_private_payments_configured_since(&wallet)
            .await;
        assert!(!wallet.private_payments_held().await);
    }

    /// The first configure reads the journal of every wallet whose id it may
    /// keep payments of, held or not: a backend that no longer attests the
    /// private scan state holds no wallet for want of a store, yet the
    /// payments journaled while it did still hold their pairs.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_read_the_journal_of_a_wallet_not_held_at_the_first_configure() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let path = dir.path().join("tree.sqlite");
        let manager = manager_on(RecordingPersistence::attesting(
            PersistenceCapabilities::NONE,
        ))
        .await;
        let wallet = create_holding(&manager, ALICE_PHRASE, &alice).await;
        assert!(!wallet.private_payments_held().await);
        journal_alice_to_bob(&path, wallet.wallet_id());
        manager
            .configure_shielded(&path)
            .await
            .expect("the shielded store is configured");
        assert!(wallet
            .persister()
            .private_pair_journaled(&alice.id(), &bob.id()));
    }

    /// A repeat `configure_shielded`, as a host makes on every bind from its
    /// main thread, returns at once while a scan holds the store's writer: a
    /// wallet still held is restored once the writer is released.
    #[cfg(feature = "shielded")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_configure_again_without_waiting_on_a_busy_store() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let path = dir.path().join("tree.sqlite");
        let manager = manager_on(RecordingPersistence::attesting(
            PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        ))
        .await;
        manager
            .configure_shielded(&path)
            .await
            .expect("the shielded store is configured");
        let coordinator = manager.shielded_coordinator().await.expect("configured");
        let scan = coordinator.store().write().await;
        // Registered while the scan holds the store: held, its restoration
        // deferred.
        let held = create_holding(&manager, BOB_PHRASE, &bob).await;
        assert!(held.private_payments_held().await);
        let again =
            tokio::time::timeout(Duration::from_secs(1), manager.configure_shielded(&path)).await;
        assert!(
            matches!(again, Ok(Ok(()))),
            "the repeat configure does not wait on the store"
        );
        drop(scan);
        let restored = tokio::time::timeout(Duration::from_secs(5), async {
            while held.private_payments_held().await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(restored.is_ok(), "restored once the store frees");
        let _ = alice;
    }

    /// A restoration left unfinished, deferred for a busy store and its task
    /// gone, is run again by the next contact request before it is refused as
    /// not restored: once the store frees, a public request to the pair the
    /// journal keeps is refused as pending, not as unrestored.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_retry_an_unfinished_restoration_before_a_contact_request() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, wallet) = wallet_on(
            RecordingPersistence::attesting(
                PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
            ),
            ALICE_PHRASE,
            &alice,
            &[&alice, &bob],
            vec![],
        )
        .await;
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let path = dir.path().join("tree.sqlite");
        journal_alice_to_bob(&path, wallet.wallet_id());
        let coordinator = Arc::new(NetworkShieldedCoordinator::new(
            Arc::clone(&wallet.identity().sdk),
            Network::Testnet,
            path.clone(),
            FileBackedShieldedStore::open_path(&path, 100).expect("the store"),
        ));
        let scan = coordinator.store().write().await;
        let deferred = wallet
            .restore_private_payments_or_defer(&coordinator)
            .await
            .expect("deferred for the busy store");
        deferred.abort();
        let _ = deferred.await;
        drop(scan);
        assert!(wallet.private_payments_held().await, "its task is gone");
        let view = wallet.identity().dashpay();
        let readiness = view
            .private_contact_readiness(&alice.id())
            .await
            .expect("the readiness");
        assert!(!readiness.private_payments_restored);
        assert_eq!(
            readiness.private_payments_restore_failure, None,
            "not failed, only not run"
        );
        let public = view
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                    if recipient == bob.id()
            ),
            "{public:?}"
        );
        assert!(
            !wallet.private_payments_held().await,
            "restored by the send"
        );
    }

    /// A restoration that fails holds the wallet and is reported with its
    /// reason while it does; a contact request is refused as not restored.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_report_why_a_restoration_failed_while_the_wallet_is_held() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, wallet) = wallet_on(
            RecordingPersistence::attesting(
                PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
            ),
            ALICE_PHRASE,
            &alice,
            &[&alice, &bob],
            vec![],
        )
        .await;
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let path = dir.path().join("tree.sqlite");
        journal_alice_to_bob(&path, wallet.wallet_id());
        rusqlite::Connection::open(&path)
            .expect("the store's file")
            .execute(
                "UPDATE shielded_private_payment_journal SET record = x'00'",
                [],
            )
            .expect("the record damaged");
        let coordinator = Arc::new(NetworkShieldedCoordinator::new(
            Arc::clone(&wallet.identity().sdk),
            Network::Testnet,
            path.clone(),
            FileBackedShieldedStore::open_path(&path, 100).expect("the store"),
        ));
        let failed = wallet.restore_private_contact_payments(&coordinator).await;
        assert!(failed.is_err(), "{failed:?}");
        let view = wallet.identity().dashpay();
        let readiness = view
            .private_contact_readiness(&alice.id())
            .await
            .expect("the readiness");
        assert!(!readiness.private_payments_restored);
        assert!(
            readiness
                .private_payments_restore_failure
                .as_deref()
                .is_some_and(|reason| reason.contains("does not read back")),
            "{readiness:?}"
        );
        let public = view
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
            ),
            "{public:?}"
        );
    }

    /// A private payment that never executes is proven expired once its
    /// anchor is pruned and its entry is absent from the store: the
    /// coordinator discharges its journal record, the pair is freed, a retry
    /// to it pays, and a reopened store restores no hold. So it is when a
    /// competing spend consumed its input first: the absent entry shows it
    /// never executed. A still-recorded anchor keeps the record and the hold.
    /// An entry in the store keeps the record, for its read-back to discharge:
    /// the next send reads the store first and records the request, so a new
    /// private request to the pair is then a rotation, which pays.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_free_a_pair_once_its_private_payment_provably_expired() {
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Case {
            Expired,
            AnchorRecorded,
            InputSpent,
            EntryAppended,
        }
        let height = ExpiryFixture::ANCHOR_SET_HEIGHT;
        for case in [
            Case::Expired,
            Case::AnchorRecorded,
            Case::InputSpent,
            Case::EntryAppended,
        ] {
            let fixture = ExpiryFixture::new().await;
            fixture.prove_at(height);
            let entry = fixture.pay_unconfirmed(ExpiryFixture::ANCHOR, height).await;
            match case {
                Case::InputSpent => {
                    fixture
                        .coordinator
                        .store()
                        .write()
                        .await
                        .mark_spent(fixture.subwallet, &fixture.input.nullifier)
                        .expect("spent");
                }
                Case::EntryAppended => publish(&fixture.wallet, 0, vec![entry.to_vec()]).await,
                Case::Expired | Case::AnchorRecorded => {}
            }
            let recorded: HashSet<[u8; 32]> = match case {
                Case::AnchorRecorded => HashSet::from([ExpiryFixture::ANCHOR]),
                _ => HashSet::new(),
            };
            let journal = fixture.journal_snapshot().await;
            fixture.discharge(&journal, &recorded, Some(height)).await;
            match case {
                Case::Expired | Case::InputSpent => {
                    fixture.assert_discharged(&format!("{case:?}")).await;
                }
                Case::AnchorRecorded => fixture.assert_kept(&format!("{case:?}")).await,
                Case::EntryAppended => {
                    assert_eq!(fixture.journaled().await, 1, "kept for its read-back");
                    let rotation = Arc::new(Mutex::new(Vec::new()));
                    let rotated = fixture.send_again(keep_entry(&rotation)).await;
                    assert!(
                        matches!(
                            source_of(&rotated),
                            Err(PlatformWalletError::PrivateContactRequestPending(_))
                        ),
                        "read back, then rotated: {rotated:?}"
                    );
                    assert_eq!(rotation.lock().expect("rotation").len(), 1);
                    assert!(fixture.wallet.persister().has_read_back_private_entries());
                }
            }
        }
    }

    /// The expiry evidence is pinned to the anchor set's proved height H and
    /// to the journal records read before it: a record journaled after the
    /// snapshot, one armed again since, one whose anchor was read above H, a
    /// note scan or a store read below H each discharge nothing. The payment
    /// whose scan or store read was below H is discharged once both cover H,
    /// and a retry to its pair pays.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_discharge_an_expired_private_payment_only_on_evidence_at_its_anchor_set_height()
    {
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Case {
            JournaledAfterSnapshot,
            ArmedAgainSinceSnapshot,
            AnchorReadAboveSet,
            ScanBelowSet,
            StoreBelowSet,
        }
        let height = ExpiryFixture::ANCHOR_SET_HEIGHT;
        let recorded = HashSet::new();
        for case in [
            Case::JournaledAfterSnapshot,
            Case::ArmedAgainSinceSnapshot,
            Case::AnchorReadAboveSet,
            Case::ScanBelowSet,
            Case::StoreBelowSet,
        ] {
            let fixture = ExpiryFixture::new().await;
            // Read before the anchor set: the payment is journaled after it.
            let before = fixture.journal_snapshot().await;
            fixture.prove_at(match case {
                Case::StoreBelowSet => height - 1,
                _ => height,
            });
            let anchor_height = match case {
                Case::AnchorReadAboveSet => height + 1,
                _ => height,
            };
            let entry = fixture
                .pay_unconfirmed(ExpiryFixture::ANCHOR, anchor_height)
                .await;
            let journal = match case {
                Case::JournaledAfterSnapshot => before,
                _ => fixture.journal_snapshot().await,
            };
            assert!(
                case == Case::JournaledAfterSnapshot || journal.len() == 1,
                "{case:?}: the snapshot holds the record"
            );
            if case == Case::ArmedAgainSinceSnapshot {
                // A retry armed the same entry again, against a newer anchor
                // the set may not hold yet.
                let payment = journal[0].1.payment;
                arm_redrive_before_broadcast(
                    fixture.coordinator.store(),
                    fixture.subwallet,
                    Some([0x7D; 32]),
                    [0x7E; 32],
                    vec![fixture.input.nullifier],
                    &private_contact_request_payment(entry.clone()),
                    "private document create from shielded pool",
                    Some(payment),
                    None,
                    height,
                )
                .await
                .expect("armed again");
            }
            let scan_covered_height = match case {
                Case::ScanBelowSet => Some(height - 1),
                _ => Some(height),
            };
            fixture
                .discharge(&journal, &recorded, scan_covered_height)
                .await;
            fixture.assert_kept(&format!("{case:?}")).await;
            if matches!(case, Case::ScanBelowSet | Case::StoreBelowSet) {
                // The same payment, once the scan and the store read cover H.
                fixture.prove_at(height);
                fixture.discharge(&journal, &recorded, Some(height)).await;
                fixture
                    .assert_discharged(&format!("{case:?} at the set's height"))
                    .await;
            }
        }
    }

    /// The store read for expiry keeps only the candidates it finds, however
    /// many other entries it reads to show them absent.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_keep_only_candidate_commitments_from_the_store_read_for_expiry() {
        let fixture = ExpiryFixture::new().await;
        let held = [0xC1; 32];
        let absent = [0xC2; 32];
        let mut entries: Vec<Vec<u8>> = (0u32..2_000)
            .map(|index| {
                let mut entry = vec![0u8; 64];
                entry[..4].copy_from_slice(&index.to_be_bytes());
                entry[4] = 0xEE;
                entry
            })
            .collect();
        let mut candidate_entry = held.to_vec();
        candidate_entry.extend_from_slice(&[0u8; 32]);
        entries.insert(1_234, candidate_entry);
        publish(&fixture.wallet, 0, entries).await;
        let kept = fixture
            .coordinator
            .private_contact_requests_held(
                &(HashSet::from([held, absent]))
                    .iter()
                    .map(|commitment| (*commitment, None))
                    .collect(),
                0,
                0,
            )
            .await
            .expect("the store reads");
        assert_eq!(kept, HashSet::from([held]));
    }

    /// A payment that may have reached the network keeps its pair pending
    /// whatever error it returns, as its transition may still execute; one
    /// whose transition provably never left the wallet releases it.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_keep_a_pair_pending_once_its_payment_may_have_reached_the_network() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        for never_left in [false, true] {
            let (_manager, alice_wallet) =
                wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
            let failing = move |_: BinaryData, started: PaymentStarted| {
                started.mark();
                if never_left {
                    started.note_never_delivered();
                }
                std::future::ready(Err::<ResponseMetadata, _>(
                    PlatformWalletError::ShieldedBroadcastFailed(
                        "rejected on its merits".to_string(),
                    ),
                ))
            };
            let sent = alice_wallet
                .identity()
                .dashpay()
                .send_private_contact_request(
                    &alice.id(),
                    &bob.id(),
                    None,
                    AutoAcceptProofSource::None,
                    &alice_signer,
                    &alice_crypto,
                    failing,
                )
                .await;
            assert!(
                matches!(sent, Err(PlatformWalletError::ShieldedBroadcastFailed(_))),
                "{sent:?}"
            );
            assert_eq!(
                pending_to(&alice_wallet, ALICE, &bob).await,
                !never_left,
                "never left the wallet: {never_left}"
            );
        }
    }

    /// The type 29 transition paying for `entry`, with placeholder actions:
    /// as the shielded store keeps a payment's signed transition.
    #[cfg(feature = "shielded")]
    fn private_contact_request_payment(
        entry: BinaryData,
    ) -> dpp::state_transition::StateTransition {
        use dpp::shielded::SerializedAction;
        use dpp::state_transition::private_document_create_from_shielded_pool_transition::methods::PrivateDocumentCreateFromShieldedPoolTransitionMethodsV0;
        use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;

        let action = SerializedAction {
            nullifier: [1; 32],
            rk: [2; 32],
            cmx: [3; 32],
            encrypted_note: vec![4; 216],
            cv_net: [5; 32],
            spend_auth_sig: [6; 64],
        };
        PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle(
            dashpay_contract().expect("bundled DashPay").id(),
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME.to_string(),
            vec![entry],
            vec![action.clone(), action],
            0,
            [7; 32],
            vec![8; 64],
            [9; 64],
            PlatformVersion::latest(),
        )
        .expect("a type 29 transition")
    }

    /// A process that exits after its private payment was admitted, during
    /// the wait for its result, still leaves the payment's record, saved
    /// before the broadcast: a restarted wallet restores the request's
    /// reservation from it, so neither a second private request nor a
    /// public one goes to the recipient.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_restore_a_request_whose_process_exited_during_its_result_wait() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let db_path = dir.path().join("tree.sqlite");
        let coordinator_at = |db_path: std::path::PathBuf| {
            let store = FileBackedShieldedStore::open_path(&db_path, 100).expect("open the store");
            Arc::new(NetworkShieldedCoordinator::new(
                Arc::new(dash_sdk::Sdk::new_mock()),
                Network::Testnet,
                db_path,
                store,
            ))
        };

        let before = coordinator_at(db_path.clone());
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let subwallet = SubwalletId::new(alice_wallet.wallet_id(), 0);
        let pay = {
            let store = Arc::clone(before.store());
            move |entry: BinaryData, started: PaymentStarted| async move {
                // As the shielded payment does: the record saved, marked,
                // broadcast and admitted; then the result never comes.
                let transition = private_contact_request_payment(entry);
                arm_redrive_before_broadcast(
                    &store,
                    subwallet,
                    Some([0x77; 32]),
                    [7; 32],
                    vec![[1; 32]],
                    &transition,
                    "private document create from shielded pool",
                    None,
                    Some(&started),
                    0,
                )
                .await?;
                std::future::pending::<()>().await;
                Ok(ResponseMetadata::default())
            }
        };
        let exited = tokio::time::timeout(
            Duration::from_millis(200),
            alice_wallet
                .identity()
                .dashpay()
                .send_private_contact_request(
                    &alice.id(),
                    &bob.id(),
                    None,
                    AutoAcceptProofSource::None,
                    &alice_signer,
                    &alice_crypto,
                    pay,
                ),
        )
        .await;
        assert!(exited.is_err(), "the process exits during the wait");
        drop(before);

        let after = coordinator_at(db_path);
        let (_restarted_manager, restarted) =
            wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        assert_eq!(restarted.wallet_id(), alice_wallet.wallet_id());
        assert!(!pending_to(&restarted, ALICE, &bob).await);
        let restored = restarted
            .restore_pending_private_contact_requests(&after, &alice_crypto)
            .await
            .expect("restored from the saved record");
        assert_eq!(restored, vec![(alice.id(), bob.id())]);
        assert!(pending_to(&restarted, ALICE, &bob).await);
        let public = restarted
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "{public:?}"
        );
    }

    /// Two accepts of one private request straddling the first reply's
    /// settlement: the second read that no reply was sent before the first
    /// ran, and reaches its reply after the first's was recorded and its
    /// reservation settled. It adopts that reply, and its payment never runs.
    #[tokio::test]
    async fn should_adopt_a_reply_another_accept_recorded_in_between() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let (entry, received) = alice_to_bob([0x55; 43]).await;
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![entry]).await;
        let view = bob_wallet.identity().dashpay();
        view.sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store");
        let first_done = Arc::new(tokio::sync::Notify::new());
        let reply = Arc::new(Mutex::new(Vec::new()));

        let second = view.accept_contact_request_replying_with(&received, &bob_crypto, || {
            let first_done = Arc::clone(&first_done);
            let (received, bob_signer, bob_crypto) = (&received, &bob_signer, &bob_crypto);
            async move {
                first_done.notified().await;
                view.send_private_reply(received, bob_signer, bob_crypto, no_payment)
                    .await
            }
        });
        let first = async {
            let accepted = view
                .accept_private_contact_request(
                    &received,
                    &bob_signer,
                    &bob_crypto,
                    append_entry(&bob_wallet, 1, vec![], &reply),
                )
                .await;
            first_done.notify_one();
            accepted
        };
        let (second, first) = tokio::join!(second, first);
        let first = first.expect("the first reply is paid and recorded");
        let second = second.expect("the second accept adopts it");
        assert_eq!(second.outgoing_request, first.outgoing_request);
        assert_eq!(reply.lock().expect("reply").len(), 1, "one reply is paid");
        assert!(!pending_to(&bob_wallet, BOB, &alice).await);
    }

    /// A `pay` that must not run.
    fn no_payment(
        _: BinaryData,
        _: PaymentStarted,
    ) -> std::future::Ready<Result<ResponseMetadata, PlatformWalletError>> {
        panic!("nothing is paid")
    }

    /// Whether `wallet`'s identity `identity_id` read the private store to its
    /// end since load.
    async fn store_read(wallet: &PlatformWallet, identity_id: [u8; 32]) -> bool {
        managed(wallet, identity_id, |managed| {
            managed.dashpay().private_contact_requests_read()
        })
        .await
    }

    /// A private reply paid for and confirmed but not read back leaves
    /// nothing that survives a restart. After one, with Alice's request
    /// already known (as a sync that stopped between the two leaves it), the
    /// accept a host calls reads the store first, finds the reply, and adopts
    /// it: nothing is paid twice.
    #[tokio::test]
    async fn should_adopt_a_private_reply_paid_for_before_a_restart() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let (_alice_manager, alice_wallet) =
            wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let kept = Arc::new(Mutex::new(Vec::new()));
        alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                append_entry(&alice_wallet, 0, vec![], &kept),
            )
            .await
            .expect("Alice sends the request");
        let request_entry = kept.lock().expect("kept").remove(0);

        let (_bob_manager, before) = wallet(
            BOB_PHRASE,
            &bob,
            &[&alice, &bob],
            vec![request_entry.to_vec()],
        )
        .await;
        before
            .identity()
            .dashpay()
            .sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store");
        let received = managed(&before, BOB, |managed| {
            managed.dashpay().incoming_request(&alice.id()).cloned()
        })
        .await
        .expect("Bob holds Alice's request");
        let reply = Arc::new(Mutex::new(Vec::new()));
        let paid = before
            .identity()
            .dashpay()
            .accept_contact_request_replying_in_kind(
                &received,
                &bob_signer,
                &bob_crypto,
                keep_entry(&reply),
            )
            .await;
        assert!(
            matches!(
                source_of(&paid),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "paid and confirmed, not read back: {paid:?}"
        );
        let reply_entry = reply.lock().expect("reply").remove(0);

        // The restart: the reply is in the store, the reservation is gone.
        let (_restarted_manager, restarted) = wallet(
            BOB_PHRASE,
            &bob,
            &[&alice, &bob],
            vec![request_entry.to_vec(), reply_entry.to_vec()],
        )
        .await;
        {
            let iw = restarted.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&restarted.wallet_id())
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&bob.id())
                .expect("Bob")
                .add_incoming_contact_request(received.clone(), &iw.persister)
                .expect("Alice's request");
        }
        assert!(!store_read(&restarted, BOB).await);
        let established = restarted
            .identity()
            .dashpay()
            .accept_contact_request_replying_in_kind(
                &received,
                &bob_signer,
                &bob_crypto,
                no_payment,
            )
            .await
            .expect("the reply read back is adopted");
        assert_eq!(established.contact_identity_id, alice.id());
        assert_eq!(established.incoming_request, received);
        assert!(established.outgoing_request.came_privately());
        assert!(store_read(&restarted, BOB).await);
        assert!(!pending_to(&restarted, BOB, &alice).await);
    }

    /// Track `request` as an incoming request of `wallet`'s identity
    /// `identity_id`, as a restarted wallet restores the public ones.
    async fn add_incoming(
        wallet: &PlatformWallet,
        identity_id: [u8; 32],
        request: &ContactRequest,
    ) {
        let iw = wallet.identity();
        let mut wm = iw.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet.wallet_id())
            .expect("wallet info")
            .identity_manager
            .managed_identity_mut(&Identifier::from(identity_id))
            .expect("managed identity")
            .add_incoming_contact_request(request.clone(), &iw.persister)
            .expect("incoming request");
    }

    /// A private reply to a public request, paid for and not read back,
    /// leaves nothing that survives a restart. After one, before any sync,
    /// a public send to the contact and the accept a host calls each read
    /// the store first and find the reply: the send is refused, as the
    /// pair's requests went privately, and the accept adopts the reply.
    /// Nothing is broadcast or paid again.
    #[tokio::test]
    async fn should_not_reply_publicly_after_a_restart_with_a_private_reply_unread() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let incoming = public_request(&alice, &bob, 3);
        let (_before_manager, before) = wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![]).await;
        add_incoming(&before, BOB, &incoming).await;
        let reply = Arc::new(Mutex::new(Vec::new()));
        let paid = before
            .identity()
            .dashpay()
            .accept_private_contact_request(&incoming, &bob_signer, &bob_crypto, keep_entry(&reply))
            .await;
        assert!(
            matches!(
                source_of(&paid),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "paid and confirmed, not read back: {paid:?}"
        );
        let reply_entry = reply.lock().expect("reply").remove(0).to_vec();

        // Restarted with the reply in the store: a public send first.
        let (_sending_manager, sending) =
            wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![reply_entry.clone()]).await;
        add_incoming(&sending, BOB, &incoming).await;
        let public = sending
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &bob.id(),
                &alice.id(),
                None,
                AutoAcceptProofSource::None,
                &bob_signer,
                &bob_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(contact))
                    if contact == alice.id()
            ),
            "{public:?}"
        );

        // Restarted again: the accept a host calls first.
        let (_accepting_manager, accepting) =
            wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![reply_entry]).await;
        add_incoming(&accepting, BOB, &incoming).await;
        let established = accepting
            .identity()
            .dashpay()
            .accept_contact_request_replying_in_kind(
                &incoming,
                &bob_signer,
                &bob_crypto,
                no_payment,
            )
            .await
            .expect("the private reply read back is adopted");
        assert_eq!(established.contact_identity_id, alice.id());
        assert_eq!(established.incoming_request, incoming);
        assert!(established.outgoing_request.came_privately());
    }

    /// After a restart, before any sync, the accept a host calls reads the
    /// store before it chooses the reply: a public request since followed by
    /// a private one from the same sender, unread, takes a private reply,
    /// where choosing from the public request alone would pick a public one
    /// and refuse it once the store is read.
    #[tokio::test]
    async fn should_reply_privately_in_kind_once_a_restart_reads_a_private_request() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let public = public_request(&alice, &bob, 3);

        // Alice's public request, then a private one to Bob.
        let (_alice_manager, alice_wallet) =
            wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        {
            let iw = alice_wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&alice_wallet.wallet_id())
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&alice.id())
                .expect("Alice")
                .add_sent_contact_request(public.clone(), &iw.persister)
                .expect("the public request");
        }
        let kept = Arc::new(Mutex::new(Vec::new()));
        alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                append_entry(&alice_wallet, 0, vec![], &kept),
            )
            .await
            .expect("Alice sends the private request");
        let private_entry = kept.lock().expect("kept").remove(0).to_vec();

        // Bob, restarted, holds the public request; the private one is in the
        // store, unread.
        let (_bob_manager, bob_wallet) =
            wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![private_entry]).await;
        add_incoming(&bob_wallet, BOB, &public).await;
        let reply = Arc::new(Mutex::new(Vec::new()));
        let accepted = bob_wallet
            .identity()
            .dashpay()
            .accept_contact_request_replying_in_kind(
                &public,
                &bob_signer,
                &bob_crypto,
                keep_entry(&reply),
            )
            .await;
        assert!(
            matches!(
                source_of(&accepted),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "a private reply, paid and not read back: {accepted:?}"
        );
        assert_eq!(reply.lock().expect("reply").len(), 1, "one reply is paid");
    }

    /// A private reply to a public request whose payment is unconfirmed when
    /// the process ends is saved with the request it pays for: binding the
    /// restarted wallet to its shielded coordinator reserves the pair again,
    /// with no host call and no keys. Before any sync, neither the accept a
    /// host calls nor a public send then goes to the contact. Before the
    /// bind, the relaunched wallet, which bound its shielded account before,
    /// refuses both too, with nothing sent: the reservation is not restored
    /// yet. Once the reply's entry is appended and read back, the hold
    /// resolves. A payment whose broadcast may have been delivered is saved
    /// and kept exactly so (`settle_private_document_payment`).
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_not_reply_publicly_after_a_restart_with_a_private_reply_unconfirmed() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let incoming = public_request(&alice, &bob, 3);
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let db_path = dir.path().join("tree.sqlite");
        let coordinator_at = |db_path: std::path::PathBuf| {
            let store = FileBackedShieldedStore::open_path(&db_path, 100).expect("open the store");
            let sdk = dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .expect("mock sdk");
            Arc::new(NetworkShieldedCoordinator::new(
                Arc::new(sdk),
                Network::Testnet,
                db_path,
                store,
            ))
        };

        let before_coordinator = coordinator_at(db_path.clone());
        let (_before_manager, before) = wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![]).await;
        add_incoming(&before, BOB, &incoming).await;
        // What the backend keeps of the wallet, before the reply is paid.
        let kept = Arc::new(snapshot(&before, &bob.id(), BOB_PHRASE).await);
        let subwallet = SubwalletId::new(before.wallet_id(), 0);
        let paid_entries = Arc::new(Mutex::new(Vec::new()));
        let pay = {
            let store = Arc::clone(before_coordinator.store());
            let paid_entries = Arc::clone(&paid_entries);
            let (sender, recipient) = (bob.id(), alice.id());
            move |entry: BinaryData, started: PaymentStarted| async move {
                paid_entries.lock().expect("paid").push(entry.clone());
                // As the shielded payment does: the record saved with the
                // request it pays for, marked, broadcast; its result unknown.
                let transition = private_contact_request_payment(entry);
                let payment = PrivateContactPayment {
                    sender: sender.to_buffer(),
                    recipient: recipient.to_buffer(),
                    account_reference: started
                        .account_reference()
                        .expect("the send names its request"),
                };
                arm_redrive_before_broadcast(
                    &store,
                    subwallet,
                    Some([0x77; 32]),
                    [7; 32],
                    vec![[1; 32]],
                    &transition,
                    "private document create from shielded pool",
                    Some(payment),
                    Some(&started),
                    0,
                )
                .await?;
                Err::<ResponseMetadata, _>(PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "private document create",
                    reason: "the result wait timed out".to_string(),
                })
            }
        };
        let paid = before
            .identity()
            .dashpay()
            .accept_private_contact_request(&incoming, &bob_signer, &bob_crypto, pay)
            .await;
        assert!(
            matches!(
                paid,
                Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
            ),
            "{paid:?}"
        );
        drop(before_coordinator);

        // The restart: the reply is not in the store and the host restores
        // nothing; only the bind can.
        let after = coordinator_at(db_path);
        let restarted_manager = PlatformWalletManager::new(
            Arc::new(dashpay_sdk(&[&alice, &bob], vec![], PlatformVersion::latest(), None).await),
            kept,
            Arc::new(NoopEventHandler),
        );
        restarted_manager
            .load_from_persistor()
            .await
            .expect("the relaunch loads");
        let restarted = restarted_manager
            .get_wallet(&before.wallet_id())
            .await
            .expect("the relaunched wallet");
        assert!(!pending_to(&restarted, BOB, &alice).await);

        // Before the bind: refused, with nothing read or sent.
        let accepted = restarted
            .identity()
            .dashpay()
            .accept_contact_request_replying_in_kind(
                &incoming,
                &bob_signer,
                &bob_crypto,
                no_payment,
            )
            .await;
        assert!(
            matches!(
                accepted,
                Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
            ),
            "{accepted:?}"
        );
        let public = restarted
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &bob.id(),
                &alice.id(),
                None,
                AutoAcceptProofSource::None,
                &bob_signer,
                &bob_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
            ),
            "{public:?}"
        );

        restarted
            .bind_shielded(&seed(BOB_PHRASE), &[0], &after)
            .await
            .expect("bound");
        assert!(
            pending_to(&restarted, BOB, &alice).await,
            "the bind restores the reservation"
        );
        // An identical rebind while a scan holds the store returns without
        // waiting for it. The bind already restored from this store, so the
        // wallet is not held again, and the pair stays held by its restored
        // reservation.
        {
            let scan = after.store().write().await;
            tokio::time::timeout(
                Duration::from_secs(5),
                restarted.bind_shielded(&seed(BOB_PHRASE), &[0], &after),
            )
            .await
            .expect("the rebind does not wait for the store")
            .expect("rebound");
            assert!(
                !restarted.private_payments_held().await,
                "restored from this store already: not held again"
            );
            assert!(pending_to(&restarted, BOB, &alice).await);
            drop(scan);
        }
        assert!(!restarted.private_payments_held().await);
        assert!(pending_to(&restarted, BOB, &alice).await);

        let accepted = restarted
            .identity()
            .dashpay()
            .accept_contact_request_replying_in_kind(
                &incoming,
                &bob_signer,
                &bob_crypto,
                no_payment,
            )
            .await;
        assert!(
            matches!(
                accepted,
                Err(PlatformWalletError::PrivateContactRequestPending(contact))
                    if contact == alice.id()
            ),
            "{accepted:?}"
        );
        let public = restarted
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &bob.id(),
                &alice.id(),
                None,
                AutoAcceptProofSource::None,
                &bob_signer,
                &bob_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactRequestPending(contact))
                    if contact == alice.id()
            ),
            "{public:?}"
        );

        // Once the reply's entry is appended and read back, its reservation
        // settles: the hold resolves.
        let entry = paid_entries.lock().expect("paid").remove(0);
        publish(&restarted, 0, vec![entry.to_vec()]).await;
        restarted
            .identity()
            .dashpay()
            .sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("the store is read");
        assert!(
            !pending_to(&restarted, BOB, &alice).await,
            "settled once read back"
        );
        // Read back and recorded durably, its journal record is discharged:
        // the next restoration finds none, and the pair stays free.
        restarted
            .restore_private_contact_payments(&after)
            .await
            .expect("restored");
        assert!(
            after
                .store()
                .read()
                .await
                .private_payment_journal(restarted.wallet_id())
                .expect("the journal")
                .is_empty(),
            "discharged once read back"
        );
        assert!(!pending_to(&restarted, BOB, &alice).await);
    }

    /// A payment saved with its request is restored only while neither that
    /// request nor a later one is recorded: a request read back before the
    /// restart discharges it, a rotation past the tracked request does not,
    /// and a sender that is not the wallet's identity is skipped.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_restore_a_saved_payment_only_while_its_request_is_unrecorded() {
        use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![]).await;
        let reference = 5;
        let rotated = reference | (1 << ACCOUNT_REFERENCE_VERSION_SHIFT);
        {
            let iw = bob_wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&bob_wallet.wallet_id())
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&bob.id())
                .expect("Bob")
                .add_sent_contact_request(public_request(&bob, &alice, reference), &iw.persister)
                .expect("sent request");
        }
        let view = bob_wallet.identity().dashpay();

        let recorded = view
            .restore_private_payments(
                &[
                    (bob.id(), alice.id(), reference, [9; 32], None),
                    (alice.id(), bob.id(), reference, [8; 32], None),
                ],
                true,
            )
            .await
            .expect("restore");
        assert!(recorded.is_empty(), "{recorded:?}");
        assert!(!pending_to(&bob_wallet, BOB, &alice).await);

        let rotation = view
            .restore_private_payments(&[(bob.id(), alice.id(), rotated, [9; 32], None)], true)
            .await
            .expect("restore");
        assert_eq!(rotation, vec![(bob.id(), alice.id())]);
        assert!(pending_to(&bob_wallet, BOB, &alice).await);
    }

    /// On a network a verified answer shows below protocol version 15 there
    /// is no private store to read: a public send goes on to its broadcast,
    /// as it did before private contact requests, rather than being refused
    /// for a read that cannot run.
    #[tokio::test]
    async fn should_send_publicly_on_a_network_below_protocol_version_15() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let (_manager, bob_wallet) = wallet_at(
            Arc::new(NoPersistence),
            BOB_PHRASE,
            &bob,
            &[&alice, &bob],
            vec![],
            PlatformVersion::get(14).expect("protocol version 14"),
            Some(14),
        )
        .await;
        let sent = bob_wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &bob.id(),
                &alice.id(),
                None,
                AutoAcceptProofSource::None,
                &bob_signer,
                &bob_crypto,
            )
            .await;
        // Past the read and the claim: the transition is being built, and
        // this mock does not answer its nonce fetch.
        assert!(
            matches!(&sent, Err(PlatformWalletError::Sdk(error))
                if error.to_string().contains("GetIdentityContractNonceRequest")),
            "the send goes on to its transition: {sent:?}"
        );
        assert!(!store_read(&bob_wallet, BOB).await, "nothing was read");
    }

    /// An SDK pinned below protocol version 15 refuses to read the private
    /// store whatever the network runs. On a network a verified answer shows
    /// at 15, or one whose version is not verified, the store may hold a
    /// private request, so a public send is refused with that refusal and
    /// sends nothing.
    #[tokio::test]
    async fn should_refuse_a_public_send_from_an_sdk_pinned_below_a_network_at_15() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        for verified_network in [Some(15), None] {
            let (_manager, bob_wallet) = wallet_at(
                Arc::new(NoPersistence),
                BOB_PHRASE,
                &bob,
                &[&alice, &bob],
                vec![],
                PlatformVersion::get(14).expect("protocol version 14"),
                verified_network,
            )
            .await;
            let sent = bob_wallet
                .identity()
                .dashpay()
                .send_contact_request_with_external_signer(
                    &bob.id(),
                    &alice.id(),
                    None,
                    AutoAcceptProofSource::None,
                    &bob_signer,
                    &bob_crypto,
                )
                .await;
            assert!(
                matches!(
                    &sent,
                    Err(PlatformWalletError::Sdk(
                        dash_sdk::Error::ProtocolVersionNotActive { .. }
                    ))
                ),
                "verified {verified_network:?}: {sent:?}"
            );
        }
    }

    /// A public request's claim is released only by its own attempt: a send
    /// that outlived its wallet's removal and re-creation under the same id,
    /// dropped once the new wallet's send claimed the same pair, leaves that
    /// claim in place, and the new send's own release frees the pair.
    #[tokio::test]
    async fn should_release_only_its_own_claim_across_a_wallet_re_creation() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let (manager, old_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let old_claim = old_wallet
            .identity()
            .dashpay()
            .claim_public_pair(&alice.id(), &bob.id(), false, false)
            .await
            .expect("claimed")
            .expect("a claim");

        manager
            .remove_wallet(&old_wallet.wallet_id())
            .await
            .expect("removed");
        let new_wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed(ALICE_PHRASE),
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("re-created");
        assert_eq!(new_wallet.wallet_id(), old_wallet.wallet_id());
        {
            let iw = new_wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&new_wallet.wallet_id())
                .expect("wallet info")
                .identity_manager
                .add_identity(alice.clone(), 0, new_wallet.wallet_id(), &iw.persister)
                .expect("own identity");
        }
        let new_claim = new_wallet
            .identity()
            .dashpay()
            .claim_public_pair(&alice.id(), &bob.id(), false, false)
            .await
            .expect("claimed")
            .expect("a claim");
        let claimed = || async {
            managed(&new_wallet, ALICE, |managed| {
                managed.dashpay().public_contact_request_claimed(&bob.id())
            })
            .await
        };

        drop(old_claim);
        assert!(
            claimed().await,
            "the old send's release leaves the new claim"
        );
        drop(new_claim);
        assert!(!claimed().await, "the new send's release frees the pair");
    }

    /// Unignoring a sender rewinds the private read and clears its
    /// readiness: a pass that read the store with the sender ignored passed
    /// over its private request, so a public send to it reads the store
    /// again first, finds the request, and is refused, publishing nothing.
    #[tokio::test]
    async fn should_read_the_store_again_before_a_public_send_once_a_sender_is_unignored() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let (entry, _) = alice_to_bob([0x55; 43]).await;
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![entry]).await;
        let view = bob_wallet.identity().dashpay();
        view.ignore_contact_sender(&bob.id(), &alice.id())
            .await
            .expect("ignored");
        view.sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("the pass");
        assert!(store_read(&bob_wallet, BOB).await);
        assert!(
            managed(&bob_wallet, BOB, |managed| {
                managed.dashpay().incoming_request(&alice.id()).is_none()
            })
            .await,
            "passed over while ignored"
        );

        view.unignore_contact_sender(&bob.id(), &alice.id())
            .await
            .expect("unignored");
        assert!(!store_read(&bob_wallet, BOB).await, "read again first");
        let public = view
            .send_contact_request_with_external_signer(
                &bob.id(),
                &alice.id(),
                None,
                AutoAcceptProofSource::None,
                &bob_signer,
                &bob_crypto,
            )
            .await;
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(contact))
                    if contact == alice.id()
            ),
            "{public:?}"
        );
    }

    /// A sender unignored while a pass runs, after the pass passed over its
    /// private request: the pass reaches the store's end without taking the
    /// store as read, so a public send to the sender reads it again first,
    /// finds the request, and is refused, publishing nothing. Neither read
    /// deadlocks on SDK calls made while further pages are in flight.
    #[tokio::test]
    async fn should_not_take_the_store_as_read_by_a_pass_a_sender_was_unignored_under() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let (entry, _) = alice_to_bob([0x55; 43]).await;
        // Alice's request first, then pages enough for a second scan batch.
        let mut entries = vec![entry];
        entries.extend((1..=PRIVATE_SCAN_BATCH_PAGES as u8).map(|byte| vec![byte; 589]));
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![]).await;
        publish_chunked(&bob_wallet, &entries, 1).await;
        let view = bob_wallet.identity().dashpay();
        view.ignore_contact_sender(&bob.id(), &alice.id())
            .await
            .expect("ignored");

        // Unignored before the pass scans its second batch, once the first,
        // holding Alice's request, was ingested with her ignored.
        let mut unignoring = HookedCrypto::new(BOB_PHRASE);
        unignoring.before_scan = Some({
            let bob_wallet = Arc::clone(&bob_wallet);
            let scans = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let (bob_id, alice_id) = (bob.id(), alice.id());
            Arc::new(move || {
                let (bob_wallet, scans) = (Arc::clone(&bob_wallet), Arc::clone(&scans));
                Box::pin(async move {
                    if scans.fetch_add(1, Ordering::SeqCst) == 1 {
                        bob_wallet
                            .identity()
                            .dashpay()
                            .unignore_contact_sender(&bob_id, &alice_id)
                            .await
                            .expect("unignored");
                    }
                })
            })
        });
        tokio::time::timeout(
            Duration::from_secs(10),
            view.sync_private_contact_requests(&unignoring, 64),
        )
        .await
        .expect("the pass does not deadlock")
        .expect("the pass");
        assert!(
            !store_read(&bob_wallet, BOB).await,
            "not read for a sender unignored under the pass"
        );

        let public = tokio::time::timeout(
            Duration::from_secs(10),
            view.send_contact_request_with_external_signer(
                &bob.id(),
                &alice.id(),
                None,
                AutoAcceptProofSource::None,
                &bob_signer,
                &bob_crypto,
            ),
        )
        .await
        .expect("the send's read does not deadlock");
        assert!(
            matches!(
                public,
                Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(contact))
                    if contact == alice.id()
            ),
            "{public:?}"
        );
    }

    /// A private send reads the store to its end first. While that read cannot
    /// finish, here because the recipient of a request the store holds from
    /// Alice cannot be read, it is refused as not read, with nothing reserved,
    /// sealed or paid; a sync error comes back as it is; once the store reads,
    /// the send goes on.
    #[tokio::test]
    async fn should_refuse_a_private_send_until_the_store_reads_to_its_end() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, before) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let kept = Arc::new(Mutex::new(Vec::new()));
        before
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                keep_entry(&kept),
            )
            .await
            .expect_err("not read back");
        let entry = kept.lock().expect("kept").remove(0);

        let (_restarted_manager, restarted) =
            wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![entry.to_vec()]).await;
        let view = restarted.identity().dashpay();
        macro_rules! send {
            ($pay:expr) => {
                view.send_private_contact_request(
                    &alice.id(),
                    &bob.id(),
                    None,
                    AutoAcceptProofSource::None,
                    &alice_signer,
                    &alice_crypto,
                    $pay,
                )
                .await
            };
        }

        set_identity_known(&restarted, &bob, false).await;
        let held = send!(no_payment);
        assert!(
            matches!(held, Err(PlatformWalletError::PrivateContactStoreNotRead(identity))
                if identity == alice.id()),
            "{held:?}"
        );
        assert!(!store_read(&restarted, ALICE).await);
        assert!(
            !pending_to(&restarted, ALICE, &bob).await,
            "nothing reserved"
        );

        let contract = dashpay_contract().expect("bundled DashPay");
        let page = PrivateDocumentEntriesQuery::new(
            contract.id(),
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
            0,
        );
        {
            let mut sdk = (*restarted.identity().sdk).clone();
            sdk.mock()
                .remove_fetch_expectation::<PrivateDocumentEntries, _>(page)
                .await;
        }
        let failed = send!(no_payment);
        assert!(
            matches!(failed, Err(PlatformWalletError::Sdk(_))),
            "{failed:?}"
        );

        publish(&restarted, 0, vec![entry.to_vec()]).await;
        set_identity_known(&restarted, &bob, true).await;
        let paid = Arc::new(Mutex::new(Vec::new()));
        let sent = send!(keep_entry(&paid));
        assert!(
            matches!(
                source_of(&sent),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "paid, not read back: {sent:?}"
        );
        assert_eq!(paid.lock().expect("paid").len(), 1, "the send goes on");
        assert!(store_read(&restarted, ALICE).await);
        managed(&restarted, ALICE, |managed| {
            assert!(
                managed.dashpay().outgoing_request(&bob.id()).is_some(),
                "the request paid for before the restart is recorded first"
            );
        })
        .await;
    }

    /// Every private send reads the store from its cursor before it pays, not
    /// only the first since load: once a page read fails, a later send pays
    /// nothing and the read's error comes back.
    #[tokio::test]
    async fn should_read_the_private_store_before_every_private_send() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let carol = identity(BOB_PHRASE, [0xC1; 32]);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) =
            wallet(ALICE_PHRASE, &alice, &[&alice, &bob, &carol], vec![]).await;
        let view = alice_wallet.identity().dashpay();
        macro_rules! send {
            ($recipient:expr, $kept:expr) => {
                view.send_private_contact_request(
                    &alice.id(),
                    &$recipient,
                    None,
                    AutoAcceptProofSource::None,
                    &alice_signer,
                    &alice_crypto,
                    keep_entry($kept),
                )
                .await
            };
        }
        assert!(!store_read(&alice_wallet, ALICE).await);
        let read_when_paid = Arc::new(AtomicBool::new(false));
        view.send_private_contact_request(
            &alice.id(),
            &bob.id(),
            None,
            AutoAcceptProofSource::None,
            &alice_signer,
            &alice_crypto,
            |_: BinaryData, started: PaymentStarted| {
                started.mark();
                let read_when_paid = Arc::clone(&read_when_paid);
                let wallet = &alice_wallet;
                async move {
                    read_when_paid.store(store_read(wallet, ALICE).await, Ordering::SeqCst);
                    Ok(ResponseMetadata {
                        time_ms: BLOCK_TIME_MS,
                        ..Default::default()
                    })
                }
            },
        )
        .await
        .expect_err("not read back");
        assert!(
            read_when_paid.load(Ordering::SeqCst),
            "the store was read before the first payment"
        );

        let contract = dashpay_contract().expect("bundled DashPay");
        {
            let mut sdk = (*alice_wallet.identity().sdk).clone();
            sdk.mock()
                .remove_fetch_expectation::<PrivateDocumentEntries, _>(
                    PrivateDocumentEntriesQuery::new(
                        contract.id(),
                        PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                        0,
                    ),
                )
                .await;
        }
        let second = Arc::new(Mutex::new(Vec::new()));
        let sent = send!(carol.id(), &second);
        assert!(
            matches!(sent, Err(PlatformWalletError::Sdk(_))),
            "the read before paying fails: {sent:?}"
        );
        assert!(second.lock().expect("second").is_empty(), "nothing paid");
        assert!(!pending_to(&alice_wallet, ALICE, &carol).await);
    }

    /// Once the account reference's rotation version is at its last, a
    /// request with the same xpub and key would repeat the tracked one: it is
    /// refused before anything is paid, and nothing stays pending.
    #[tokio::test]
    async fn should_refuse_a_request_once_every_rotation_version_is_used() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let view = alice_wallet.identity().dashpay();
        let kept = Arc::new(Mutex::new(Vec::new()));
        let sent = view
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                append_entry(&alice_wallet, 0, vec![], &kept),
            )
            .await
            .expect("Alice sends the request, read back");
        assert_eq!(account_reference_version(sent.account_reference), 0);

        let mut exhausted = sent.clone();
        exhausted.account_reference = (sent.account_reference & 0x0FFF_FFFF) | (15 << 28);
        assert_eq!(account_reference_version(exhausted.account_reference), 15);
        {
            let iw = alice_wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&alice_wallet.wallet_id())
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&alice.id())
                .expect("Alice")
                .add_sent_contact_request(exhausted, &iw.persister)
                .expect("the version 15 request");
        }

        let result = view
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                |_: BinaryData, _: PaymentStarted| -> std::future::Ready<Result<ResponseMetadata, PlatformWalletError>> {
                    panic!("a request that repeats the tracked one is not paid for")
                },
            )
            .await;
        assert!(
            matches!(&result, Err(PlatformWalletError::InvalidParameter(message))
                if message.contains("no account reference version is left")),
            "{result:?}"
        );
        assert!(!pending_to(&alice_wallet, ALICE, &bob).await);
    }

    /// A cursor rewound under a pass is not advanced again that pass, so the
    /// next reads from the rewind.
    #[tokio::test]
    async fn should_keep_a_cursor_rewound_under_a_pass() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[], vec![]).await;
        let iw = alice_wallet.identity();
        let mut wm = iw.wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&alice_wallet.wallet_id())
            .expect("wallet info")
            .identity_manager
            .managed_identity_mut(&alice.id())
            .expect("Alice");
        let mut scanned = ScannedIdentity {
            key_fingerprint: managed.private_scan_key_fingerprint(),
            identity_id: alice.id(),
            identity_index: 0,
            position: 0,
            failed: false,
            rewound: false,
        };
        scanned.advance(managed, 100);
        assert_eq!(managed.dashpay().private_contact_requests_position(), 100);
        // Unignoring a sender rewinds the cursor while a page is read.
        let carol = Identifier::from([0xC1; 32]);
        managed.ignore_sender(&carol);
        managed.unignore_sender(&carol);
        assert_eq!(managed.dashpay().private_contact_requests_position(), 0);
        scanned.advance(managed, 200);
        scanned.advance(managed, 300);
        assert_eq!(
            managed.dashpay().private_contact_requests_position(),
            0,
            "the rewind stands for the rest of the pass"
        );
        assert!(scanned.rewound);
    }

    /// The record of a private request rebuilds byte for byte from the same
    /// entry, and another entry's record encrypts under other IVs.
    #[test]
    fn should_record_a_private_request_the_same_way_every_time() {
        let request = PrivateContactRequest {
            account_reference: 7,
            extended_public_key: [0x33; COMPACT_XPUB_LEN],
            account_label: Some("label".to_string()),
            auto_accept_proof: None,
            shielded_address: None,
        };
        let record = |commitment: [u8; 32]| {
            private_request_record(
                Identifier::from(ALICE),
                Identifier::from(BOB),
                1,
                2,
                &request,
                &commitment,
                &[9; 32],
                BLOCK_TIME_MS,
            )
        };
        assert_eq!(record([1; 32]), record([1; 32]));
        assert!(record([1; 32]).came_privately());
        assert_ne!(
            record([1; 32]).encrypted_public_key,
            record([2; 32]).encrypted_public_key,
            "another entry encrypts under other IVs"
        );
        assert_eq!(
            decrypt_extended_public_key(&[9; 32], &record([1; 32]).encrypted_public_key)
                .expect("the xpub opens"),
            vec![0x33; COMPACT_XPUB_LEN]
        );
    }

    /// An identity holding a key an entry can be sealed to whose id names no
    /// hardened slot is refused by the private sync rather than read past: a
    /// request sealed to that key would go unseen while the read to the end
    /// clears the identity's sends and replies. (The generic private document
    /// read lists such a key as not scanned instead.)
    #[tokio::test]
    async fn should_refuse_to_sync_an_identity_holding_a_key_with_no_slot() {
        let mut alice = identity(ALICE_PHRASE, ALICE);
        let far_key_id: KeyID = 0x8000_0000;
        alice.public_keys_mut().insert(
            far_key_id,
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id: far_key_id,
                purpose: Purpose::DECRYPTION,
                security_level: SecurityLevel::MEDIUM,
                contract_bounds: None,
                key_type: KeyType::ECDSA_SECP256K1,
                read_only: false,
                data: BinaryData::new(
                    PublicKey::from_secret_key(&identity_secret_key(BOB_PHRASE, DECRYPTION_KEY_ID))
                        .serialize()
                        .to_vec(),
                ),
                disabled_at: None,
            }),
        );
        let (_manager, wallet) = wallet(ALICE_PHRASE, &alice, &[&alice], vec![]).await;
        let crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);

        let error = wallet
            .identity()
            .dashpay()
            .sync_private_contact_requests(&crypto, usize::MAX)
            .await
            .expect_err("a key the sync cannot scan with");

        assert!(
            matches!(&error, PlatformWalletError::InvalidIdentityData(_)),
            "{error:?}"
        );
        let wm = wallet.identity().wallet_manager.read().await;
        let managed = wm
            .get_wallet_info(&wallet.wallet_id())
            .expect("wallet info")
            .identity_manager
            .managed_identity(&alice.id())
            .expect("alice");
        assert_eq!(managed.dashpay().private_contact_requests_position(), 0);
        assert!(!managed.dashpay().private_contact_requests_read());
    }

    /// The id of the second signing key [`with_a_second_signing_key`] gives an identity.
    const SECOND_SIGNING_KEY_ID: KeyID = 4;

    /// `identity` holding a second HIGH AUTHENTICATION key, `SECOND_SIGNING_KEY_ID`, the key
    /// `phrase`'s seed derives at that id, after its signing key `SIGNING_KEY_ID`.
    fn with_a_second_signing_key(phrase: &str, identity: &Identity) -> Identity {
        let mut identity = identity.clone();
        identity.add_public_key(IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: SECOND_SIGNING_KEY_ID,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(
                PublicKey::from_secret_key(&identity_secret_key(phrase, SECOND_SIGNING_KEY_ID))
                    .serialize()
                    .to_vec(),
            ),
            disabled_at: None,
        }));
        identity
    }

    /// A host signer holding both signing keys of [`with_a_second_signing_key`] whose stored
    /// private key for `SIGNING_KEY_ID` is not that key's. Like the hosts, it reports every key
    /// available, since that check does not read the private key; asked to sign with
    /// `SIGNING_KEY_ID` it answers with the signer's key-unavailable error, and it signs with
    /// the other. It records each key it was asked to sign with, in order.
    #[derive(Debug)]
    struct FirstSigningKeyUnavailable {
        inner: simple_signer::signer::SimpleSigner,
        asked: Mutex<Vec<KeyID>>,
        /// While it refuses the first key, the wallet's copy of this identity has this key
        /// disabled, as an identity update landing meanwhile leaves it.
        disables: Option<(Arc<PlatformWallet>, Identifier, KeyID)>,
        /// While it refuses the first key, this wallet is removed and imported again from the
        /// same seed: the manager holds the same wallet and identities under a new generation.
        replaces: Option<Arc<PlatformWallet>>,
    }

    impl FirstSigningKeyUnavailable {
        fn new(phrase: &str, identity: &Identity) -> Self {
            let mut inner = signer(phrase, identity);
            inner.add_identity_public_key(
                identity
                    .get_public_key_by_id(SECOND_SIGNING_KEY_ID)
                    .expect("the second signing key")
                    .clone(),
                identity_secret_key(phrase, SECOND_SIGNING_KEY_ID).to_secret_bytes(),
            );
            Self {
                inner,
                asked: Mutex::default(),
                disables: None,
                replaces: None,
            }
        }

        /// [`Self::new`], removing `wallet` and importing it again while it refuses the first
        /// key.
        fn replacing(phrase: &str, identity: &Identity, wallet: &Arc<PlatformWallet>) -> Self {
            Self {
                replaces: Some(Arc::clone(wallet)),
                ..Self::new(phrase, identity)
            }
        }

        /// [`Self::new`], disabling `disables` of `identity` in `wallet` while it refuses the
        /// first key.
        fn disabling(
            phrase: &str,
            identity: &Identity,
            wallet: &Arc<PlatformWallet>,
            disables: KeyID,
        ) -> Self {
            Self {
                disables: Some((Arc::clone(wallet), identity.id(), disables)),
                ..Self::new(phrase, identity)
            }
        }

        fn asked(&self) -> Vec<KeyID> {
            self.asked.lock().expect("asked").clone()
        }
    }

    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for FirstSigningKeyUnavailable {
        async fn sign(
            &self,
            key: &IdentityPublicKey,
            data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            self.asked.lock().expect("asked").push(key.id());
            if key.id() == SIGNING_KEY_ID {
                if let Some((wallet, identity_id, disables)) = &self.disables {
                    let iw = wallet.identity();
                    let mut wm = iw.wallet_manager.write().await;
                    wm.get_wallet_info_mut(&wallet.wallet_id())
                        .expect("wallet info")
                        .identity_manager
                        .managed_identity_mut(identity_id)
                        .expect("the identity")
                        .identity
                        .public_keys_mut()
                        .get_mut(disables)
                        .expect("the key")
                        .set_disabled_at(1);
                }
                if let Some(wallet) = &self.replaces {
                    use crate::wallet::core::WalletGeneration;

                    let iw = wallet.identity();
                    let mut wm = iw.wallet_manager.write().await;
                    wm.get_wallet_info_mut(&wallet.wallet_id())
                        .expect("wallet info")
                        .generation = Arc::new(WalletGeneration::new());
                }
                return Err(ProtocolError::Generic(format!(
                    "{}the stored private key is not key {}'s",
                    crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX,
                    key.id()
                )));
            }
            self.inner.sign(key, data).await
        }
        async fn sign_create_witness(
            &self,
            _: &IdentityPublicKey,
            _: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            panic!("a contact request creates no witness")
        }
        fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
            true
        }
    }

    /// A public contact request whose first signing key the host reports unavailable when
    /// asked to sign is signed with the next eligible key (#6588). The signer is asked for the
    /// first key, which signs nothing, then for the second: one request is signed, so one is
    /// sent, the one held as unconfirmed after the mock answered no result, signed with the
    /// second key.
    #[tokio::test]
    async fn should_sign_a_public_request_with_the_next_key_the_signer_holds() {
        let alice = with_a_second_signing_key(ALICE_PHRASE, &identity(ALICE_PHRASE, ALICE));
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = FirstSigningKeyUnavailable::new(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) =
            classical_wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        expect_dashpay_nonce(&alice_wallet, &alice, 3).await;

        let sent = alice_wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;

        assert!(
            matches!(&sent, Err(PlatformWalletError::Sdk(error))
                if error.is_state_transition_result_unconfirmed()),
            "{sent:?}"
        );
        assert_eq!(
            alice_signer.asked(),
            vec![SIGNING_KEY_ID, SECOND_SIGNING_KEY_ID],
            "one refused signature, then one signature"
        );
        let (transition, _) = unconfirmed_to(&alice_wallet, ALICE, &bob)
            .await
            .expect("the request is held");
        assert_eq!(
            transition.signature_public_key_id(),
            Some(SECOND_SIGNING_KEY_ID)
        );
        assert!(broadcasts_of(&alice_wallet, &transition).await > 0, "sent");
    }

    /// The document type and the properties of the contact request the signed `transition`
    /// creates.
    fn created_contact_request(transition: &StateTransition) -> (String, BTreeMap<String, Value>) {
        use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
        use dpp::state_transition::batch_transition::batched_transition::document_transition::{
            DocumentTransition, DocumentTransitionV0Methods,
        };
        use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
        use dpp::state_transition::batch_transition::document_create_transition::v0::v0_methods::DocumentCreateTransitionV0Methods;

        let StateTransition::Batch(batch) = transition else {
            panic!("a contact request is a batch transition");
        };
        let Some(BatchedTransitionRef::Document(document)) = batch.transitions_iter().next() else {
            panic!("a contact request is one document transition");
        };
        let DocumentTransition::Create(create) = document else {
            panic!("a contact request is a create");
        };
        (document.document_type_name().clone(), create.data().clone())
    }

    /// Send a public contact request from Alice to Bob on `alice_wallet` and return the
    /// request it holds as sent and not confirmed: the mock network takes no broadcast.
    async fn held_public_request(
        alice_wallet: &PlatformWallet,
        alice: &Identity,
        bob: &Identity,
    ) -> (StateTransition, u32) {
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, alice);
        expect_dashpay_nonce(alice_wallet, alice, 3).await;
        let sent = alice_wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert!(
            matches!(&sent, Err(PlatformWalletError::Sdk(error))
                if error.is_state_transition_result_unconfirmed()),
            "{sent:?}"
        );
        unconfirmed_to(alice_wallet, ALICE, bob)
            .await
            .expect("the request is held")
    }

    /// [`wallet_at`] at `platform_version`, on a network a verified answer showed at
    /// `network_version`.
    async fn wallet_proved_at(
        phrase: &str,
        own: &Identity,
        known: &[&Identity],
        platform_version: &'static PlatformVersion,
        network_version: u32,
    ) -> (PlatformWalletManager<NoPersistence>, Arc<PlatformWallet>) {
        wallet_at(
            Arc::new(NoPersistence),
            phrase,
            own,
            known,
            vec![],
            platform_version,
            Some(network_version),
        )
        .await
    }

    /// The wallet tells a host whether an identity has yet to add the key a key exchange is
    /// written to, and where: the key id after the identity's highest, at its identity index.
    /// It derives the key there from its own seed only, and reads no seed to say the key is
    /// not needed. On a network that proves a version without key exchanges neither applies.
    #[tokio::test]
    async fn should_give_the_slot_of_the_key_exchange_key_an_identity_lacks_and_derive_it() {
        let with_key = identity(ALICE_PHRASE, ALICE);
        let without = without_key(&with_key, KEY_EXCHANGE_KEY_ID);
        let bob = identity(BOB_PHRASE, BOB);
        let latest = PlatformVersion::latest();

        let (_manager, alice_wallet) = wallet_proved_at(
            ALICE_PHRASE,
            &with_key,
            &[&with_key, &bob],
            latest,
            latest.protocol_version,
        )
        .await;
        let iw = alice_wallet.identity();
        assert_eq!(
            iw.key_exchange_key_slot(&with_key.id())
                .await
                .expect("a slot"),
            None
        );
        assert!(!iw
            .identity_needs_key_exchange_key(&with_key.id())
            .await
            .expect("the answer"));

        let (_manager, alice_wallet) = wallet_proved_at(
            ALICE_PHRASE,
            &without,
            &[&without, &bob],
            latest,
            latest.protocol_version,
        )
        .await;
        let iw = alice_wallet.identity();
        let slot = iw
            .key_exchange_key_slot(&without.id())
            .await
            .expect("an answer")
            .expect("the identity lacks the key");
        // Keys 0, 1 and 2 remain: the key goes after them.
        assert_eq!(slot.key_id, DECRYPTION_KEY_ID + 1);
        assert_eq!(slot.identity_index, 0);
        assert_eq!(slot.identity_id, without.id());
        assert!(iw
            .identity_needs_key_exchange_key(&without.id())
            .await
            .expect("the answer"));
        let derived = iw
            .key_exchange_key_at(&seed(ALICE_PHRASE), &slot)
            .await
            .expect("the wallet's own seed derives it");
        assert_eq!(derived.key.id(), slot.key_id);
        assert_eq!(
            derived.key.data().as_slice(),
            ml_kem_public_key(ALICE_PHRASE, slot.key_id).as_slice(),
            "the key the identity registers at that id"
        );
        assert_eq!(derived.key.purpose(), Purpose::DECRYPTION);
        let refused = iw.key_exchange_key_at(&seed(BOB_PHRASE), &slot).await;
        assert!(
            matches!(
                source_of(&refused),
                Err(PlatformWalletError::SeedMismatch { .. })
            ),
            "{refused:?}"
        );

        // A network that proves protocol version 15 has no key exchanges: no slot.
        let (_manager, alice_wallet) =
            wallet_proved_at(ALICE_PHRASE, &without, &[&without, &bob], classical(), 15).await;
        assert_eq!(
            alice_wallet
                .identity()
                .key_exchange_key_slot(&without.id())
                .await
                .expect("an answer"),
            None
        );
    }

    /// Whether the key is needed is the network's proved version's answer, not the SDK's: an
    /// SDK pinned at the latest version on a network that proves 15 offers no slot, and one
    /// pinned at 15 on a network that proves the latest is told the identity lacks the key
    /// and refused the key it cannot build an identity update with.
    #[tokio::test]
    async fn should_decide_the_key_exchange_key_by_the_network_version_not_the_sdk_pin() {
        let without = without_key(&identity(ALICE_PHRASE, ALICE), KEY_EXCHANGE_KEY_ID);
        let bob = identity(BOB_PHRASE, BOB);
        let latest = PlatformVersion::latest();

        let (_manager, ahead) =
            wallet_proved_at(ALICE_PHRASE, &without, &[&without, &bob], latest, 15).await;
        assert_eq!(
            ahead
                .identity()
                .key_exchange_key_slot(&without.id())
                .await
                .expect("an answer"),
            None,
            "an SDK pinned above the network offers no key the network does not take"
        );

        let (_manager, behind) = wallet_proved_at(
            ALICE_PHRASE,
            &without,
            &[&without, &bob],
            classical(),
            latest.protocol_version,
        )
        .await;
        let slot = behind
            .identity()
            .key_exchange_key_slot(&without.id())
            .await
            .expect("an answer")
            .expect("the network has key exchanges");
        // Asked with no seed, as a host asks before it unlocks the mnemonic
        let refused = behind
            .identity()
            .refuse_if_sdk_cannot_add_key_exchange_key(&slot);
        assert!(
            matches!(
                source_of(&refused),
                Err(PlatformWalletError::IdentityKeysNeedNewerSdkVersion { .. })
            ),
            "{refused:?}"
        );
        let refused = behind
            .identity()
            .key_exchange_key_at(&seed(ALICE_PHRASE), &slot)
            .await;
        assert!(
            matches!(
                source_of(&refused),
                Err(PlatformWalletError::IdentityKeysNeedNewerSdkVersion { .. })
            ),
            "{refused:?}"
        );
    }

    /// The slot is planned from the identity as the network holds it, not the wallet's cache:
    /// a key another device added at the id after the cached highest moves the slot past it,
    /// and an update that landed without its confirmation, so the network already holds the
    /// key, leaves nothing to add.
    #[tokio::test]
    async fn should_plan_the_key_exchange_key_slot_from_the_identity_the_network_holds() {
        let with_key = identity(ALICE_PHRASE, ALICE);
        let without = without_key(&with_key, KEY_EXCHANGE_KEY_ID);
        let bob = identity(BOB_PHRASE, BOB);
        let latest = PlatformVersion::latest();

        let mut public_keys = without.public_keys().clone();
        let mut another = public_keys.get(&DECRYPTION_KEY_ID).expect("a key").clone();
        let IdentityPublicKey::V0(v0) = &mut another else {
            panic!("a v0 key");
        };
        v0.id = DECRYPTION_KEY_ID + 1;
        v0.data = vec![3u8; 33].into();
        public_keys.insert(DECRYPTION_KEY_ID + 1, another);
        let added_elsewhere = Identity::V0(IdentityV0 {
            id: without.id(),
            public_keys,
            balance: without.balance(),
            revision: without.revision() + 1,
        });

        let (_manager, alice_wallet) = wallet_proved_at(
            ALICE_PHRASE,
            &without,
            &[&added_elsewhere, &bob],
            latest,
            latest.protocol_version,
        )
        .await;
        let slot = alice_wallet
            .identity()
            .key_exchange_key_slot(&without.id())
            .await
            .expect("an answer")
            .expect("the identity lacks the key");
        assert_eq!(
            slot.key_id,
            DECRYPTION_KEY_ID + 2,
            "past the key another device added"
        );

        let (_manager, alice_wallet) = wallet_proved_at(
            ALICE_PHRASE,
            &without,
            &[&with_key, &bob],
            latest,
            latest.protocol_version,
        )
        .await;
        assert_eq!(
            alice_wallet
                .identity()
                .key_exchange_key_slot(&without.id())
                .await
                .expect("an answer"),
            None,
            "the network already holds the key"
        );
    }

    /// A slot derives a key only on the wallet that holds its identity at its identity
    /// index: a slot for an identity the wallet does not hold, or at another index, is
    /// refused before the seed is read, as a key derived there is not the one the identity's
    /// wallet opens exchanges with.
    #[tokio::test]
    async fn should_derive_the_key_exchange_key_only_for_a_slot_of_this_wallet() {
        let without = without_key(&identity(ALICE_PHRASE, ALICE), KEY_EXCHANGE_KEY_ID);
        let bob = identity(BOB_PHRASE, BOB);
        let latest = PlatformVersion::latest();
        let (_manager, alice_wallet) = wallet_proved_at(
            ALICE_PHRASE,
            &without,
            &[&without, &bob],
            latest,
            latest.protocol_version,
        )
        .await;
        let iw = alice_wallet.identity();
        let slot = iw
            .key_exchange_key_slot(&without.id())
            .await
            .expect("an answer")
            .expect("the identity lacks the key");

        let of_another_identity = KeyExchangeKeySlot {
            identity_id: bob.id(),
            ..slot.clone()
        };
        let refused = iw
            .key_exchange_key_at(&seed(ALICE_PHRASE), &of_another_identity)
            .await;
        assert!(
            matches!(
                source_of(&refused),
                Err(PlatformWalletError::IdentityNotFound(id)) if *id == bob.id()
            ),
            "{refused:?}"
        );

        let at_another_index = KeyExchangeKeySlot {
            identity_index: slot.identity_index + 1,
            ..slot.clone()
        };
        let refused = iw
            .key_exchange_key_at(&seed(ALICE_PHRASE), &at_another_index)
            .await;
        assert!(
            matches!(
                source_of(&refused),
                Err(PlatformWalletError::KeyDerivation(_))
            ),
            "{refused:?}"
        );

        // Another wallet that holds the same identity at the same index, from the same seed
        // (a wallet restored beside this one, or one that found the identity after a master
        // key rotation): the slot is this wallet's, and the other wallet does not derive at it
        let (_other_manager, other_wallet) = wallet_proved_at(
            ALICE_PHRASE,
            &without,
            &[&without, &bob],
            latest,
            latest.protocol_version,
        )
        .await;
        let refused = other_wallet
            .identity()
            .key_exchange_key_at(&seed(ALICE_PHRASE), &slot)
            .await;
        assert!(
            matches!(
                source_of(&refused),
                Err(PlatformWalletError::KeyDerivation(message)) if message.contains("another wallet")
            ),
            "{refused:?}"
        );
        // The wallet that gave it still derives there
        iw.key_exchange_key_at(&seed(ALICE_PHRASE), &slot)
            .await
            .expect("the issuing wallet derives the key");
    }

    /// The answer is about an identity this wallet holds, on every network: one it does not
    /// hold is `IdentityNotFound` there too, and a wallet removed since its handle was taken is
    /// `WalletNotFound`, not an answer about whatever wallet the manager holds under its id.
    #[tokio::test]
    async fn should_answer_the_key_exchange_key_check_only_for_a_held_identity_of_the_wallet() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        for (platform_version, network_version) in [
            (
                PlatformVersion::latest(),
                PlatformVersion::latest().protocol_version,
            ),
            (classical(), 15),
        ] {
            let (manager, alice_wallet) = wallet_proved_at(
                ALICE_PHRASE,
                &alice,
                &[&alice, &bob],
                platform_version,
                network_version,
            )
            .await;
            let iw = alice_wallet.identity().clone();
            let not_held = iw.identity_needs_key_exchange_key(&bob.id()).await;
            assert!(
                matches!(
                    source_of(&not_held),
                    Err(PlatformWalletError::IdentityNotFound(id)) if *id == bob.id()
                ),
                "{network_version}: {not_held:?}"
            );

            manager
                .remove_wallet(&alice_wallet.wallet_id())
                .await
                .expect("removed");
            let removed = iw.identity_needs_key_exchange_key(&alice.id()).await;
            assert!(
                matches!(
                    source_of(&removed),
                    Err(PlatformWalletError::WalletNotFound(_))
                ),
                "{network_version}: {removed:?}"
            );
        }
    }

    /// On a network whose DashPay takes no new `contactRequest` (protocol version 16), a
    /// public contact request is a `contactRequestV2` document that names the key exchange
    /// between the two identities and no key of either. The wallet uses the exchange that
    /// is stored, whichever of the two wrote it: one Bob wrote to Alice, which her signer
    /// decapsulates, or one Alice wrote to Bob, which her signer opens again with the
    /// recovery key of the pair. Either way the other side comes to the same request key
    /// and finds the sender's receiving key for the pair; and the account reference is
    /// masked with the sender recovery secret, at version 0 whatever the pair exchanged
    /// before.
    #[tokio::test]
    async fn should_send_a_contact_request_that_names_the_stored_key_exchange_of_the_pair() {
        use crate::wallet::identity::network::contact_requests::sender_recovery_derivation_path;
        use dash_sdk::platform::dashpay::contact_request_v2_key_of;
        use dash_sdk::platform::key_exchange::KeyExchange;
        use dpp::document::DocumentV0Getters;

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let contract = key_exchange_contract(PlatformVersion::latest()).expect("the contract");

        for alice_wrote_it in [true, false] {
            // The network holds the exchange the first of `known` wrote to the second.
            let (writer, other) = if alice_wrote_it {
                (&alice, &bob)
            } else {
                (&bob, &alice)
            };
            let (_manager, alice_wallet) =
                wallet(ALICE_PHRASE, &alice, &[writer, other], vec![]).await;
            let (exchange_document, shared_secret) = stored_key_exchange(&contract, writer, other)
                .await
                .expect("the stored exchange");

            let (transition, account_reference) =
                held_public_request(&alice_wallet, &alice, &bob).await;

            let (document_type, properties) = created_contact_request(&transition);
            assert_eq!(document_type, "contactRequestV2");
            assert_eq!(
                properties["keyExchangeId"]
                    .to_identifier()
                    .expect("an identifier"),
                exchange_document.id(),
                "alice wrote it: {alice_wrote_it}"
            );
            assert!(!properties.contains_key("senderKeyIndex"));
            assert!(!properties.contains_key("recipientKeyIndex"));
            assert_eq!(
                properties["accountReference"]
                    .to_integer::<u32>()
                    .expect("a reference"),
                account_reference,
                "the held reference is the request's"
            );

            // Bob comes to the secret his own way: by decapsulating what Alice wrote to
            // his key, or by opening the recovery field of what he wrote.
            let exchange = KeyExchange::from_document(&exchange_document).expect("an exchange");
            let bobs_secret = if alice_wrote_it {
                bob_crypto
                    .key_exchange_shared_secret(
                        0,
                        KEY_EXCHANGE_KEY_ID,
                        bob.public_keys()[&KEY_EXCHANGE_KEY_ID].data().as_slice(),
                        &exchange.kem_ciphertext,
                    )
                    .await
                    .expect("Bob decapsulates")
            } else {
                let recovery_path = sender_recovery_derivation_path(Network::Testnet, 0)
                    .expect("the recovery path");
                let recovery_key = bob_crypto
                    .key_exchange_sender_recovery_key(&recovery_path, &bob.id(), &alice.id())
                    .await
                    .expect("Bob's recovery key");
                exchange
                    .shared_secret_for_writer(
                        &dash_sdk::platform::key_exchange::SenderRecovery::Key(recovery_key),
                    )
                    .expect("Bob opens his own exchange")
            };
            assert_eq!(*bobs_secret, *shared_secret);
            if alice_wrote_it {
                // A key the seed does not derive at the slot (Alice's key 4, not Bob's) is
                // one Bob's wallet does not hold: nothing is decapsulated.
                let not_held = bob_crypto
                    .key_exchange_shared_secret(
                        0,
                        KEY_EXCHANGE_KEY_ID,
                        alice.public_keys()[&KEY_EXCHANGE_KEY_ID].data().as_slice(),
                        &exchange.kem_ciphertext,
                    )
                    .await
                    .expect_err("the registered key is not the one the seed derives");
                assert!(
                    matches!(not_held, PlatformWalletError::KeyDerivation(_)),
                    "{not_held}"
                );
            }

            // The request key is the one of Alice's use of the exchange, and decrypts her
            // receiving key for the pair.
            let request_key = contact_request_v2_key_of(&alice.id(), &exchange.id, &bobs_secret);
            let compact_xpub = platform_encryption::decrypt_extended_public_key(
                &request_key,
                &properties["encryptedPublicKey"]
                    .to_binary_bytes()
                    .expect("bytes"),
            )
            .expect("the extended public key decrypts under the request's key");
            let receiving = alice_crypto
                .receiving_xpub(
                    &key_wallet::account::AccountType::DashpayReceivingFunds {
                        index: ChildIndex::ZERO,
                        user_identity_id: alice.id().to_buffer(),
                        friend_identity_id: bob.id().to_buffer(),
                    }
                    .derivation_path(Network::Testnet),
                )
                .await
                .expect("Alice's receiving key for the pair");
            assert_eq!(
                compact_xpub,
                platform_encryption::CompactXpub {
                    parent_fingerprint: receiving.parent_fingerprint.to_bytes(),
                    chain_code: receiving.chain_code.to_bytes(),
                    public_key: receiving.public_key.to_compressed(),
                }
                .to_bytes()
                .to_vec()
            );
            // Not the key of the request Bob writes back over the same exchange.
            let answer_key = contact_request_v2_key_of(&bob.id(), &exchange.id, &bobs_secret);
            assert_ne!(*answer_key, *request_key);

            // The reference is masked with the sender recovery secret.
            let recovery_path =
                sender_recovery_derivation_path(Network::Testnet, 0).expect("the recovery path");
            assert_eq!(
                alice_crypto
                    .unmask_account_reference(&recovery_path, &compact_xpub, account_reference)
                    .await
                    .expect("the reference un-masks"),
                (0, 0),
                "version 0 of account 0"
            );
        }
    }

    /// With no key exchange stored between the two, the sender writes one first, to a key of
    /// the recipient. A recipient that holds no such key, and has written no exchange to the
    /// sender, cannot be reached: the send is refused before anything is signed or sent,
    /// nothing is held as unconfirmed and the pair is free afterwards. The refusal names the
    /// key type, since an identity gets the key with an identity update. The sender needs no
    /// such key of its own.
    #[tokio::test]
    async fn should_refuse_a_contact_request_to_an_identity_no_key_exchange_reaches() {
        let alice = without_key(&identity(ALICE_PHRASE, ALICE), KEY_EXCHANGE_KEY_ID);
        let bob = without_key(&identity(BOB_PHRASE, BOB), KEY_EXCHANGE_KEY_ID);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;

        let sent = alice_wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;

        assert!(
            matches!(source_of(&sent), Err(PlatformWalletError::InvalidIdentityData(message))
                if message.contains("ML_KEM_768_ECDH_P384")
                    && message.contains(&format!("{}", bob.id()))),
            "{sent:?}"
        );
        assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());
        managed(&alice_wallet, ALICE, |managed| {
            assert!(managed.dashpay().outgoing_request(&bob.id()).is_none());
            assert!(!managed.dashpay().public_contact_request_claimed(&bob.id()));
        })
        .await;
    }

    /// A sender that holds no key for a key exchange still sends: the stored exchange is the
    /// one it wrote to the recipient's key, which it opens with its recovery key, and a
    /// writer needs no key of its own.
    #[tokio::test]
    async fn should_send_a_contact_request_from_an_identity_without_a_key_exchange_key() {
        let alice = without_key(&identity(ALICE_PHRASE, ALICE), KEY_EXCHANGE_KEY_ID);
        let bob = identity(BOB_PHRASE, BOB);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;

        let (transition, _) = held_public_request(&alice_wallet, &alice, &bob).await;
        let (document_type, properties) = created_contact_request(&transition);
        assert_eq!(document_type, "contactRequestV2");
        assert!(properties.contains_key("keyExchangeId"));
    }

    /// With no key exchange stored between the two and a recipient that holds a key for
    /// one, the sender writes the exchange first, as a state transition of its own. Where
    /// that write does not go through (the mock network takes no broadcast), the request is
    /// not signed: nothing is held as unconfirmed and the pair is free for the retry, which
    /// looks for the exchange again.
    #[tokio::test]
    async fn should_write_the_key_exchange_before_the_request_when_none_is_stored() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let contract = key_exchange_contract(PlatformVersion::latest()).expect("the contract");
        let mut sdk = (*alice_wallet.identity().sdk).clone();
        expect_key_exchanges_from_to(&mut sdk, &contract, &alice, &bob, vec![]).await;
        expect_key_exchanges_from_to(&mut sdk, &contract, &bob, &alice, vec![]).await;
        expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
        expect_key_exchange_nonce(&alice_wallet, &alice, 1).await;

        let sent = alice_wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;

        assert!(sent.is_err(), "the exchange was not stored: {sent:?}");
        // The mock refused the broadcast before taking it: nothing was dispatched.
        assert_eq!(
            sent.as_ref()
                .err()
                .map(PlatformWalletError::payment_delivery),
            Some(crate::PaymentDelivery::NotSent)
        );
        assert!(
            unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none(),
            "no request is signed before its exchange is stored: {sent:?}"
        );
        managed(&alice_wallet, ALICE, |managed| {
            assert!(managed.dashpay().outgoing_request(&bob.id()).is_none());
            assert!(!managed.dashpay().public_contact_request_claimed(&bob.id()));
        })
        .await;
    }

    /// An auto-accept proof the SDK refuses (shorter than 38 bytes) is refused while the
    /// request is prepared, before the key exchange a first contact writes and pays for:
    /// nothing is signed, nothing is held, and the pair is free afterwards.
    #[tokio::test]
    async fn should_refuse_a_short_auto_accept_proof_before_writing_the_key_exchange() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = FirstSigningKeyUnavailable::new(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let contract = key_exchange_contract(PlatformVersion::latest()).expect("the contract");
        let mut sdk = (*alice_wallet.identity().sdk).clone();
        expect_key_exchanges_from_to(&mut sdk, &contract, &alice, &bob, vec![]).await;
        expect_key_exchanges_from_to(&mut sdk, &contract, &bob, &alice, vec![]).await;
        expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
        expect_key_exchange_nonce(&alice_wallet, &alice, 1).await;

        let sent = alice_wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::Provided(vec![1; 10]),
                &alice_signer,
                &alice_crypto,
            )
            .await;

        assert!(
            matches!(source_of(&sent), Err(PlatformWalletError::InvalidParameter(message))
                if message.contains("autoAcceptProof")),
            "{sent:?}"
        );
        assert!(alice_signer.asked().is_empty(), "nothing is signed");
        assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());
        managed(&alice_wallet, ALICE, |managed| {
            assert!(!managed.dashpay().public_contact_request_claimed(&bob.id()));
        })
        .await;
    }

    /// A context provider that cannot resolve `contactRequestV2` (it serves DashPay from before
    /// protocol version 16 and keeps nothing it is given) could not verify the proof that
    /// confirms the request, so the send is refused before the key exchange a first contact
    /// writes and pays for: nothing is signed and nothing is held.
    #[tokio::test]
    async fn should_refuse_a_request_the_provider_cannot_confirm_before_writing_the_key_exchange() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = FirstSigningKeyUnavailable::new(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let latest = PlatformVersion::latest();
        let contract = key_exchange_contract(latest).expect("the contract");
        let mut sdk = (*alice_wallet.identity().sdk).clone();
        expect_key_exchanges_from_to(&mut sdk, &contract, &alice, &bob, vec![]).await;
        expect_key_exchanges_from_to(&mut sdk, &contract, &bob, &alice, vec![]).await;
        expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
        expect_key_exchange_nonce(&alice_wallet, &alice, 1).await;
        let dashpay_before_v4 = dpp::system_data_contracts::load_system_data_contract(
            dpp::data_contracts::SystemDataContract::Dashpay,
            PlatformVersion::get(15).expect("protocol version 15"),
        )
        .expect("DashPay v3");
        sdk.set_context_provider(DashpayContractProvider(
            Arc::new(dashpay_before_v4),
            Some(contract),
        ))
        .expect("the provider is set");

        let sent = alice_wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;

        assert!(
            matches!(
                source_of(&sent),
                Err(PlatformWalletError::Sdk(
                    dash_sdk::Error::ContextProviderError(
                        ContextProviderError::DataContractFailure(_)
                    )
                ))
            ),
            "{sent:?}"
        );
        assert!(alice_signer.asked().is_empty(), "nothing is signed");
        assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());
    }

    /// Opening an exchange tells apart a ciphertext that never decapsulates, a key this
    /// wallet does not hold, and a signer or keystore that could not answer: a reader stops
    /// trying only the first, and a sender writes an exchange of its own only in place of the
    /// first two.
    #[tokio::test]
    async fn should_tell_an_exchange_that_never_opens_from_a_signer_that_could_not_answer() {
        use super::super::contact_requests::KeyExchangeUnopened;
        use dash_sdk::platform::key_exchange::KeyExchange;

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let contract = key_exchange_contract(PlatformVersion::latest()).expect("the contract");
        let (exchange_document, _) = stored_key_exchange(&contract, &alice, &bob)
            .await
            .expect("the stored exchange");
        let exchange = KeyExchange::from_document(&exchange_document).expect("an exchange");
        let (_manager, bob_wallet) = wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![]).await;
        let bob_crypto = HookedCrypto::new(BOB_PHRASE);
        let iw = bob_wallet.identity();
        let view = iw.dashpay();
        let open = |exchange: KeyExchange, crypto: HookedCrypto| {
            let view = &view;
            let bob = &bob;
            async move { view.key_exchange_secret(&exchange, bob, 0, &crypto).await }
        };

        assert!(open(exchange.clone(), HookedCrypto::new(BOB_PHRASE))
            .await
            .is_ok());

        // An ephemeral P-384 point that is not on the curve: the ciphertext never
        // decapsulates
        let mut invalid_point = exchange.clone();
        let point = &mut invalid_point.kem_ciphertext
            [platform_encryption::KEY_EXCHANGE_KEM_CIPHERTEXT_LEN - 49..];
        point[0] = 0x02;
        point[1..].fill(0xff);
        assert!(matches!(
            open(invalid_point, bob_crypto).await,
            Err(KeyExchangeUnopened::Unopenable(
                PlatformWalletError::KeyExchangeUnopenable(_)
            ))
        ));

        let not_held = HookedCrypto {
            key_exchange_error: Some(|| PlatformWalletError::KeyDerivation("another key".into())),
            ..HookedCrypto::new(BOB_PHRASE)
        };
        assert!(matches!(
            open(exchange.clone(), not_held).await,
            Err(KeyExchangeUnopened::NotHeld(_))
        ));

        let unreachable = HookedCrypto {
            key_exchange_error: Some(|| {
                PlatformWalletError::InvalidIdentityData("the keystore is locked".into())
            }),
            ..HookedCrypto::new(BOB_PHRASE)
        };
        assert!(matches!(
            open(exchange, unreachable).await,
            Err(KeyExchangeUnopened::Unavailable(_))
        ));
    }

    /// A signer that cannot answer for the sender recovery secret says nothing about the
    /// exchange Alice already wrote to Bob: the send stops, and writes and pays for no
    /// exchange in its place. Nothing is signed and nothing is held.
    #[tokio::test]
    async fn should_not_write_a_replacement_exchange_when_the_signer_cannot_answer() {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let contract = key_exchange_contract(PlatformVersion::latest()).expect("the contract");
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        stored_key_exchange(&contract, &alice, &bob)
            .await
            .expect("the stored exchange");
        expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
        expect_key_exchange_nonce(&alice_wallet, &alice, 1).await;
        let alice_signer = FirstSigningKeyUnavailable::new(ALICE_PHRASE, &alice);
        let locked = HookedCrypto {
            key_exchange_error: Some(|| {
                PlatformWalletError::InvalidIdentityData("the keystore is locked".into())
            }),
            ..HookedCrypto::new(ALICE_PHRASE)
        };

        let sent = alice_wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &locked,
            )
            .await;

        assert!(
            matches!(source_of(&sent), Err(PlatformWalletError::InvalidIdentityData(message))
                if message.contains("keystore")),
            "{sent:?}"
        );
        assert!(alice_signer.asked().is_empty(), "nothing is signed");
        assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());
    }

    /// A stored key exchange written to a key its recipient has since disabled does not key
    /// a new request: whoever holds that private key opens it. Alice wrote one to Bob's key
    /// 4, which Bob disabled; it is passed over, and as Bob holds no other key an exchange is
    /// written to, the send is refused before anything is signed.
    #[tokio::test]
    async fn should_not_name_an_exchange_written_to_a_key_its_recipient_disabled() {
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;

        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let mut revoked = bob.clone();
        revoked
            .public_keys_mut()
            .get_mut(&KEY_EXCHANGE_KEY_ID)
            .expect("the key exchange key")
            .set_disabled_at(1);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = FirstSigningKeyUnavailable::new(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) =
            wallet(ALICE_PHRASE, &alice, &[&alice, &revoked], vec![]).await;
        let contract = key_exchange_contract(PlatformVersion::latest()).expect("the contract");
        // Written while Bob's key was enabled.
        let (exchange, _) = stored_key_exchange(&contract, &alice, &bob)
            .await
            .expect("the exchange Alice wrote");
        let mut sdk = (*alice_wallet.identity().sdk).clone();
        expect_key_exchanges_from_to(&mut sdk, &contract, &alice, &revoked, vec![exchange]).await;
        expect_key_exchanges_from_to(&mut sdk, &contract, &revoked, &alice, vec![]).await;

        let sent = alice_wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;

        assert!(
            matches!(source_of(&sent), Err(PlatformWalletError::InvalidIdentityData(message))
                if message.contains("ML_KEM_768_ECDH_P384")),
            "{sent:?}"
        );
        assert!(alice_signer.asked().is_empty(), "nothing is signed");
        assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());
    }

    /// The key exchange a first contact writes is signed as the request is: a first key the
    /// host reports unavailable when asked to sign is passed over and the next eligible key
    /// signs it. The mock takes no broadcast, so the write does not go through, and the
    /// request is not signed.
    #[tokio::test]
    async fn should_sign_the_key_exchange_with_the_next_key_the_signer_holds() {
        let alice = with_a_second_signing_key(ALICE_PHRASE, &identity(ALICE_PHRASE, ALICE));
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = FirstSigningKeyUnavailable::new(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let contract = key_exchange_contract(PlatformVersion::latest()).expect("the contract");
        let mut sdk = (*alice_wallet.identity().sdk).clone();
        expect_key_exchanges_from_to(&mut sdk, &contract, &alice, &bob, vec![]).await;
        expect_key_exchanges_from_to(&mut sdk, &contract, &bob, &alice, vec![]).await;
        expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
        expect_key_exchange_nonce(&alice_wallet, &alice, 1).await;

        let sent = alice_wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;

        assert!(sent.is_err(), "the exchange was not stored: {sent:?}");
        assert_eq!(
            alice_signer.asked(),
            vec![SIGNING_KEY_ID, SECOND_SIGNING_KEY_ID],
            "one refused signature, then the exchange's"
        );
        assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());
    }

    /// A wallet removed and imported again while the host signs the key exchange publishes
    /// nothing: the signature is refused once it returns, as a request's is, and the send
    /// reports the removal.
    #[tokio::test]
    async fn should_publish_no_key_exchange_signed_after_the_wallet_was_replaced() {
        let alice = with_a_second_signing_key(ALICE_PHRASE, &identity(ALICE_PHRASE, ALICE));
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let alice_signer =
            FirstSigningKeyUnavailable::replacing(ALICE_PHRASE, &alice, &alice_wallet);
        let contract = key_exchange_contract(PlatformVersion::latest()).expect("the contract");
        let mut sdk = (*alice_wallet.identity().sdk).clone();
        expect_key_exchanges_from_to(&mut sdk, &contract, &alice, &bob, vec![]).await;
        expect_key_exchanges_from_to(&mut sdk, &contract, &bob, &alice, vec![]).await;
        expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
        expect_key_exchange_nonce(&alice_wallet, &alice, 1).await;

        let sent = alice_wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
            .await;

        assert!(
            matches!(
                source_of(&sent),
                Err(PlatformWalletError::WalletRemovedBeforeSend(_))
            ),
            "{sent:?}"
        );
        assert_eq!(
            sent.as_ref()
                .err()
                .map(PlatformWalletError::payment_delivery),
            Some(crate::PaymentDelivery::NotSent)
        );
    }

    /// A private contact request whose first signing key the host reports unavailable when
    /// asked to sign is signed with the next eligible key (#6588): one entry is sealed and
    /// paid for, and its recipient reads it, the signature checked against the sender's second
    /// key.
    #[tokio::test]
    async fn should_sign_a_private_request_with_the_next_key_the_signer_holds() {
        let alice = with_a_second_signing_key(ALICE_PHRASE, &identity(ALICE_PHRASE, ALICE));
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let bob_crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);
        let alice_signer = FirstSigningKeyUnavailable::new(ALICE_PHRASE, &alice);
        let (_alice_manager, alice_wallet) =
            wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let kept = Arc::new(Mutex::new(Vec::new()));

        alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                append_entry(&alice_wallet, 0, vec![], &kept),
            )
            .await
            .expect("Alice sends with her second signing key");

        assert_eq!(
            alice_signer.asked(),
            vec![SIGNING_KEY_ID, SECOND_SIGNING_KEY_ID],
            "one refused signature, then one signature"
        );
        let entries = kept.lock().expect("kept").clone();
        assert_eq!(entries.len(), 1, "one entry paid for");
        let (_bob_manager, bob_wallet) =
            wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![entries[0].to_vec()]).await;
        bob_wallet
            .identity()
            .dashpay()
            .sync_private_contact_requests(&bob_crypto, 4)
            .await
            .expect("Bob reads the store");
        managed(&bob_wallet, BOB, |managed| {
            assert!(
                managed.dashpay().incoming_request(&alice.id()).is_some(),
                "Bob holds Alice's request: its signature is her second key's"
            );
        })
        .await;
    }

    /// A `contactInfo` publish whose first signing key the host reports unavailable when asked
    /// to sign puts its document with the next eligible key (#6588). The signer is asked for
    /// the first key, which signs nothing, then for the second: one document transition is
    /// signed, so one is sent, which the mock refuses (it answers no broadcast).
    #[tokio::test]
    async fn should_publish_contact_info_with_the_next_key_the_signer_holds() {
        use dash_sdk::query_types::Documents;

        let alice = with_a_second_signing_key(ALICE_PHRASE, &identity(ALICE_PHRASE, ALICE));
        let bob = identity(BOB_PHRASE, BOB);
        let carol = identity(CAROL_PHRASE, CAROL);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let alice_signer = FirstSigningKeyUnavailable::new(ALICE_PHRASE, &alice);
        let (_manager, alice_wallet) =
            wallet(ALICE_PHRASE, &alice, &[&alice, &bob, &carol], vec![]).await;
        // Two established contacts: DIP-15 publishes contactInfo only from two on.
        {
            let iw = alice_wallet.identity();
            let mut wm = iw.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&alice_wallet.wallet_id())
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&alice.id())
                .expect("alice");
            let request = |sender: &Identity, recipient: &Identity| {
                ContactRequest::new(
                    sender.id(),
                    recipient.id(),
                    ENCRYPTION_KEY_ID,
                    DECRYPTION_KEY_ID,
                    0,
                    vec![7u8; 96],
                    100,
                    BLOCK_TIME_MS,
                )
            };
            for contact in [&bob, &carol] {
                managed.add_established_contact(EstablishedContact::new(
                    contact.id(),
                    request(&alice, contact),
                    request(contact, &alice),
                ));
            }
        }
        // Alice holds no contactInfo document yet.
        let mut sdk = (*alice_wallet.identity().sdk).clone();
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(
                contact_info_docs_query(&alice.id(), None).expect("the query"),
                Some(Documents::new()),
            )
            .await
            .expect("the contactInfo read");
        expect_dashpay_nonce(&alice_wallet, &alice, 3).await;

        let published = alice_wallet
            .identity()
            .dashpay()
            .set_contact_info_with_external_signer(
                &alice.id(),
                &bob.id(),
                Some("Bob".to_string()),
                None,
                false,
                &alice_signer,
                &alice_crypto,
            )
            .await;

        assert_eq!(
            alice_signer.asked(),
            vec![SIGNING_KEY_ID, SECOND_SIGNING_KEY_ID],
            "one refused signature, then one signature: {published:?}"
        );
        assert!(
            format!("{published:?}").contains("BroadcastStateTransitionRequest"),
            "expected the mock's refusal of the one broadcast, got {published:?}"
        );
    }

    /// A key disabled while the host refuses the first one is not chosen next: each attempt
    /// chooses from the identity as the wallet holds it then. With the second signing key
    /// disabled meanwhile no key is left, so the signer's report about the first is the
    /// result, and nothing was signed, held or paid for, for a public and for a private
    /// request.
    #[tokio::test]
    async fn should_not_choose_a_key_disabled_while_the_first_was_refused() {
        let alice = with_a_second_signing_key(ALICE_PHRASE, &identity(ALICE_PHRASE, ALICE));
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
        let refused = |result: &Result<ContactRequest, PlatformWalletError>| {
            format!("{result:?}").contains(crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX)
        };

        let (_manager, alice_wallet) =
            classical_wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
        let signer = FirstSigningKeyUnavailable::disabling(
            ALICE_PHRASE,
            &alice,
            &alice_wallet,
            SECOND_SIGNING_KEY_ID,
        );
        let public = alice_wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &signer,
                &alice_crypto,
            )
            .await;
        assert!(refused(&public), "{public:?}");
        assert_eq!(signer.asked(), vec![SIGNING_KEY_ID]);
        assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());

        let (_manager, alice_wallet) =
            classical_wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let signer = FirstSigningKeyUnavailable::disabling(
            ALICE_PHRASE,
            &alice,
            &alice_wallet,
            SECOND_SIGNING_KEY_ID,
        );
        let kept = Arc::new(Mutex::new(Vec::new()));
        let private = alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &signer,
                &alice_crypto,
                append_entry(&alice_wallet, 0, vec![], &kept),
            )
            .await;
        assert!(refused(&private), "{private:?}");
        assert_eq!(signer.asked(), vec![SIGNING_KEY_ID]);
        assert!(
            kept.lock().expect("kept").is_empty(),
            "nothing was paid for"
        );
    }

    /// The next key is chosen only from the wallet generation the send started on: the wallet,
    /// removed and imported again from the same seed while the host refused the first key,
    /// supplies no key, so the second is never asked, and nothing was signed, held or paid
    /// for, for a public and for a private request.
    #[tokio::test]
    async fn should_not_choose_a_key_of_a_wallet_imported_again_while_the_first_was_refused() {
        let alice = with_a_second_signing_key(ALICE_PHRASE, &identity(ALICE_PHRASE, ALICE));
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);

        let (_manager, alice_wallet) =
            classical_wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
        let signer = FirstSigningKeyUnavailable::replacing(ALICE_PHRASE, &alice, &alice_wallet);
        let public = alice_wallet
            .identity()
            .dashpay()
            .send_contact_request_with_external_signer(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &signer,
                &alice_crypto,
            )
            .await;
        assert!(public.is_err(), "{public:?}");
        assert_eq!(signer.asked(), vec![SIGNING_KEY_ID], "{public:?}");
        assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());

        let (_manager, alice_wallet) =
            classical_wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
        let signer = FirstSigningKeyUnavailable::replacing(ALICE_PHRASE, &alice, &alice_wallet);
        let kept = Arc::new(Mutex::new(Vec::new()));
        let private = alice_wallet
            .identity()
            .dashpay()
            .send_private_contact_request(
                &alice.id(),
                &bob.id(),
                None,
                AutoAcceptProofSource::None,
                &signer,
                &alice_crypto,
                append_entry(&alice_wallet, 0, vec![], &kept),
            )
            .await;
        assert!(private.is_err(), "{private:?}");
        assert_eq!(signer.asked(), vec![SIGNING_KEY_ID], "{private:?}");
        assert!(
            kept.lock().expect("kept").is_empty(),
            "nothing was paid for"
        );
    }
}
