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
        let PreparedContactRequest {
            sender_identity,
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
mod tests;
