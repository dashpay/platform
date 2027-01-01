//! DashPay private contact requests (protocol version 15): send, sync, accept.

use crate::WalletResult;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dash_sdk::dapi_client::CanRetry;
use dash_sdk::error::StaleNodeError;
use dash_sdk::platform::dashpay::{
    private_contact_request_identities, private_contact_request_signature,
    private_contact_request_signing_data, private_contact_request_signing_keys,
    private_contact_requests_from_scan, recipient_key_purpose_is_valid, PrivateContactRequest,
    ProvedIdentity, RejectedPrivateContactRequest, SentPrivateContactRequest,
    PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
};
use dash_sdk::platform::private_document_entries::{PrivateDocumentEntries, PrivateDocumentEntry};
use dash_sdk::platform::private_document_scan::{
    PrivateDocumentPageHeights, MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES,
};
use dash_sdk::RequestSettings;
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
use platform_encryption::{encrypt_account_label, encrypt_extended_public_key, COMPACT_XPUB_LEN};
use secp256k1::PublicKey;
use zeroize::Zeroizing;

use super::contact_claim::ContactClaim;
use super::contact_request_intent::OlderRequestAskedFor;
use super::contact_request_standing::{refuse_unsettled_private_request, refuse_unsettled_request};
use super::contact_requests::{
    adopted_from_platform, ingest_received_requests, ingest_sent_requests,
    newest_received_per_sender, newest_sent_per_recipient, predates, records_or_supersedes,
    tear_down_stale_external_accounts, tracked_as_sent, AutoAcceptProofSource,
    ContactCryptoProvider, PreparedContactRequest, ReplyOutcome, SentRequestsRead,
};
use super::contacts::has_receiving_account;
use super::loading::FoldStoreFailure;
use super::private_documents::PrivateDocumentKeyPaths;
use super::signing_key::{first_available, SigningAttempts};
use super::{
    dashpay_contract, AcceptedContactRequest, ContactRequestIntent, ContactRequestOutcome,
    DashPayView, IdentityWallet, ShieldedAddressChoice,
};
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{ContactChangeSet, PrivateContactRequestsPosition};
use crate::error::PlatformWalletError;
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::ManagedIdentity;
#[cfg(feature = "shielded")]
use crate::wallet::ledger::WalletLedger;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::write_evidence::{WaitResult, WriteEvidence, WriteStep, Written};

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
    /// Whether a private sync read DashPay's private contact request store to its end for the
    /// identity with its current keys. Every contact request and acceptance reads it again from the
    /// cursor before it is decided, and is refused with
    /// [`PlatformWalletError::PrivateContactStoreNotRead`] while that read cannot finish.
    pub private_store_read: bool,
    /// Whether a private contact request the identity paid for may still be unresolved: the marker
    /// its position record stores (`PrivateContactRequestsPosition::private_payments_unresolved`),
    /// set while it holds a private request it is paying for or has not read back.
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
    /// records them: new ones and rotations.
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
    /// Identities this pass read the store to its end for, with their current keys and nothing held
    /// back (`DashPayState::private_contact_requests_read`).
    pub read_to_end: Vec<Identifier>,
}

/// A pass over the store ([`DashPayView::sync_private_contact_requests`]), with the height its
/// read of the store's end rests on.
struct PrivateStorePass {
    report: PrivateContactSyncReport,
    /// The lowest height a read of the page that reached the store's end was proved at, when the
    /// pass reached it: every entry appended by then is in what the pass read.
    end_height: Option<u64>,
}

const POST_SEND_SYNC_PAGES: usize = MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;

/// The settings, over the SDK's, of a lookup of the recipient of a private contact request: the
/// one before the request is sealed and paid for, and the one a read of the store makes for a
/// request it shows sent. Each goes to a node outside the client's active set when the node is
/// picked (`RequestSettings::outside_active_set`), which makes it less likely that a node taking
/// the payment or the reads of the store also answers which identity the wallet looked up. It
/// does not rule that out: with no other live node the lookup goes to the active set, and the
/// set changes over time, so the node that answers may take those requests too.
pub(super) const PRIVATE_RECIPIENT_LOOKUP: RequestSettings = RequestSettings {
    outside_active_set: Some(true),
    ..RequestSettings::default()
};

/// How many times, in all, a paid private request is read back from the store before it is
/// reported pending, while the reads come from blocks before its payment's or fail in a way
/// another node may not.
pub(crate) const POST_SEND_READ_BACK_ATTEMPTS: usize = 3;

/// The wait before a paid private request is read back again: about a block, for the node that
/// answers to have the payment's.
pub(crate) const POST_SEND_READ_BACK_RETRY_DELAY: Duration = Duration::from_secs(2);

const PRIVATE_STORE_READ_PAGES: usize = 16 * MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;

const PRIVATE_SCAN_BATCH_PAGES: usize = MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;

const PRIVATE_STORE_READ_PASSES: usize = 4;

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

/// Whether the request `managed` tracks as sent to `recipient` went through a key exchange.
fn sent_through_exchange(managed: &ManagedIdentity, recipient: &Identifier) -> bool {
    managed
        .dashpay()
        .outgoing_request(recipient)
        .is_some_and(ContactRequest::came_through_key_exchange)
}

/// One of the wallet's identities, as a pass reads the store for it.
struct ScannedIdentity {
    identity_id: Identifier,
    identity_index: u32,
    position: u64,
    failed: bool,
    rewound: bool,
    key_fingerprint: [u8; 32],
}

impl ScannedIdentity {
    fn advance(&mut self, managed: &mut ManagedIdentity, next_position: u64) {
        if self.failed || self.rewound {
            return;
        }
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

    fn keys_current(&self, managed: &ManagedIdentity) -> bool {
        managed.private_scan_key_fingerprint() == self.key_fingerprint
            && managed
                .private_contact_requests_position_record()
                .key_fingerprint
                == self.key_fingerprint
    }
}

/// Handed to a private request's `pay`, which marks it right before anything
/// it does may reach the network.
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

    /// The payment's transition provably never left the wallet, and the shielded store's journal
    /// record of it is discharged: nothing can execute it, so its reservation may be released.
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

    /// The sender identity's private store read position when the send paid: its entry is appended
    /// at or after it, so the payment's journal record keeps it for the expiry's read of the store
    /// to start there (`PrivatePaymentRecord::store_position`).
    pub fn store_position(&self) -> Option<u64> {
        self.store_position
    }

    fn for_request(&self, account_reference: u32, store_position: u64) -> Self {
        Self {
            marked: Arc::clone(&self.marked),
            never_delivered: Arc::clone(&self.never_delivered),
            account_reference: Some(account_reference),
            store_position: Some(store_position),
        }
    }
}

struct PrivateReplyReservation {
    attempt: u64,
    payment_started: PaymentStarted,
    payment_may_have_executed: bool,
}

pub(super) fn removed_before_send(error: PlatformWalletError) -> PlatformWalletError {
    match error {
        PlatformWalletError::WalletNotFound(wallet_id) => {
            PlatformWalletError::WalletRemovedBeforeSend(wallet_id)
        }
        other => other,
    }
}

pub(crate) type JournaledPrivatePayment = (Identifier, Identifier, u32, [u8; 32], Option<u64>);

/// A request through a key exchange that a saved spend pays for: its sender, its recipient and the
/// hash of its entry.
#[cfg(feature = "shielded")]
pub(crate) type SavedKeyExchangeRequest = (Identifier, Identifier, [u8; 32]);

/// What [`reserve_unresolved_private_payments`] reserved.
#[derive(Debug, Default)]
pub(crate) struct ReservedPrivatePayments {
    pub(crate) restored: Vec<(Identifier, Identifier)>,
    #[cfg_attr(not(feature = "shielded"), allow(dead_code))]
    pub(crate) unresolved: Vec<([u8; 32], Identifier, Identifier)>,
    #[cfg_attr(not(feature = "shielded"), allow(dead_code))]
    pub(crate) settled: Vec<[u8; 32]>,
}

pub(crate) fn reserve_unresolved_private_payments(
    info: &mut PlatformWalletInfo,
    persister: &WalletPersister,
    payments: &[JournaledPrivatePayment],
    paying: Option<(Identifier, Identifier)>,
) -> ReservedPrivatePayments {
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
    reserved
}

#[cfg(feature = "shielded")]
pub(crate) async fn restore_journaled_private_payments(
    ledger: &WalletLedger,
    persister: &WalletPersister,
    payments: &[JournaledPrivatePayment],
    through_key_exchange: &[SavedKeyExchangeRequest],
    journal_authoritative: bool,
) -> Result<(Vec<(Identifier, Identifier)>, Vec<[u8; 32]>), PlatformWalletError> {
    // Held to the end: an identity added meanwhile finds its mark, or its holds, and never neither
    let mut info = ledger.write().await?;
    // Before the marks go: they are what keeps a request of an older type from passing these. A
    // sender the wallet does not hold yet waits for the next restoration
    for (sender, recipient, entry_hash) in through_key_exchange {
        match info.identity_manager.managed_identity_mut(sender) {
            Some(managed) => managed.restore_key_exchange_request(*recipient, *entry_hash),
            None => info
                .identity_manager
                .retain_private_payment_markers([*sender]),
        }
    }
    let ReservedPrivatePayments {
        restored,
        unresolved,
        settled,
    } = reserve_unresolved_private_payments(&mut info, persister, payments, None);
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
    persister.note_journaled_private_payments(unresolved);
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

/// Store `owner`'s private read position record again, for a backend that keeps it, as whether a
/// private payment of `owner` may be unresolved
/// (`PrivateContactRequestsPosition::private_payments_unresolved`) may have changed: a reservation
/// was released or settled. A store that fails is logged and
/// leaves the marker set, which holds the identity after a restart only until the next restoration:
/// that one clears it, the shielded store's journal being open by then and showing the payment
/// resolved. Never the other way round.
pub(super) fn store_private_payment_marker(
    persister: &WalletPersister,
    info: &PlatformWalletInfo,
    owner: &Identifier,
) {
    if !persister.persists_private_contact_scan_state() {
        return;
    }
    if let Some(managed) = info.identity_manager.managed_identity(owner) {
        store_private_position(
            persister,
            *owner,
            managed.private_contact_requests_position_record(),
        );
    }
}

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

/// `position`, `owner`'s record, marked as holding a private payment that may be unresolved while
/// the wallet's journal keeps one of `owner`'s (`WalletPersister::private_sender_journaled`): a
/// marker is never stored cleared while a payment the identity's own state no longer shows may
/// still execute.
pub(super) fn with_journaled_marker(
    persister: &WalletPersister,
    owner: Identifier,
    mut position: PrivateContactRequestsPosition,
) -> PrivateContactRequestsPosition {
    position.private_payments_unresolved |= persister.private_sender_journaled(&owner).is_some();
    position
}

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

/// The id of the key of `recipient` that an entry sealed to the point `sealed_to` is for: one of
/// the keys a recipient's entries are scanned with ([`scanning_key`]).
fn key_id_sealed_to(recipient: &Identity, sealed_to: &PublicKey) -> Option<KeyID> {
    recipient
        .public_keys()
        .iter()
        .find(|(_, key)| {
            scanning_key(key)
                && PublicKey::from_slice(key.data().as_slice())
                    .is_ok_and(|point| point == *sealed_to)
        })
        .map(|(key_id, _)| *key_id)
}

fn scanning_key(key: &IdentityPublicKey) -> bool {
    key.key_type() == KeyType::ECDSA_SECP256K1 && recipient_key_purpose_is_valid(key.purpose())
}

fn scans_private_store(managed: &ManagedIdentity) -> bool {
    managed.identity_index.is_some() && managed.identity.public_keys().values().any(scanning_key)
}

fn identity_public_key(identity: &Identity, key_id: KeyID) -> WalletResult<PublicKey> {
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

/// What a private send that was about to reserve its pair comes to.
enum PrivatePairReservation {
    /// The request asked for was sent before: nothing is paid.
    AlreadySent(ContactRequest),
    /// The attempt that holds the pair.
    Reserved(u64),
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Send a private contact request from `sender_identity_id` to `recipient_identity_id`: the
    /// request a `contactRequest` document would carry (our receiving xpub for the pair, the masked
    /// account reference, the label and the auto-accept proof) plus the shielded address the wallet
    /// derives for the recipient (`IdentityWallet::contact_shielded_address`), signed by `signer`
    /// with one of the sender's signing keys, sealed in the crypto provider to the recipient's
    /// DashPay key, then appended by `pay`, which pays for it from the shielded pool and returns
    /// the metadata of the proof that it was appended
    /// (`PlatformWallet::send_private_contact_request`).
    ///
    /// The proof `pay` waits for shows the notes spent, not the entry appended, so a paid request
    /// is recorded only once read back: a private sync of a few pages follows the payment, and
    /// records the request from the store as it records any request the identity sent. The store
    /// holds the entry from the block of the metadata `pay` returns, so a sync that read it from an
    /// earlier block, or did not finish, is made again, a few times at most. If it is not read back
    /// yet, the send returns `PrivateContactRequestPending` and the request stays pending until a
    /// later sync reads it. Any outcome of the payment keeps it pending the same way,
    /// unless its transition provably never left the wallet, which releases it, as does a send
    /// dropped before its payment started: `pay` gets a [`PaymentStarted`] it marks right before
    /// anything it does may reach the network, after any resolving it awaits first. `pay` itself
    /// may return `PrivateContactRequestPending` to keep the request pending unpaid. The
    /// reservation is in memory; a payment that may reach the network is first journaled in the
    /// shielded store, whose restoration after a restart holds its pair again
    /// (`PlatformWallet::restore_private_contact_payments`).
    ///
    /// A public request to the recipient whose outcome is not proved is settled first, by a proved
    /// read, as a public send settles it. While it may still land the send is refused
    /// ([`PlatformWalletError::PublicContactRequestUnconfirmed`]). Found on Platform, it is
    /// recorded as sent and the send is refused with
    /// [`PlatformWalletError::PublicContactRequestAlreadyDelivered`], nothing signed or paid: the
    /// relationship is public already, and the caller decides whether to send a private request
    /// as well, which the next call does with [`ContactRequestIntent::Again`].
    ///
    /// `intent` says which request is wanted, as for
    /// [`Self::send_contact_request_with_external_signer`]: a first one to a contact who has a
    /// request from the sender, private or public, is answered with it, and nothing is paid.
    ///
    /// # The evidence
    ///
    /// The request is one state transition, the private document create that `pay` sends and
    /// waits for ([`WriteStep::DashPayPrivateContactRequest`]):
    /// - [`ContactRequestOutcome::Sent`] comes with what `pay`'s wait established. The request
    ///   was read back after it, and that read adds nothing to the evidence;
    /// - [`ContactRequestOutcome::AlreadySent`] for a public request that a proved read of this
    ///   call returned (the settle of a request held as unconfirmed, or the read of the
    ///   sender's public requests) names that request's step,
    ///   [`WriteStep::DashPayContactRequest`], with [`AbsentWait::EarlierResultAdopted`], as a
    ///   public send does. Nothing was paid. Only the very request the read returned is named
    ///   so: the same sender, recipient, account reference and kind;
    /// - [`ContactRequestOutcome::AlreadySent`] has no step otherwise
    ///   ([`WriteEvidence::none`]): the wallet tracked the request as sent, and nothing was
    ///   paid. That says that this call holds no result of a wait, not that nothing was ever
    ///   sent. A private request that this call's read of the private store brought in is
    ///   answered this way too: that read is not followed request by request.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_private_contact_request<S, C, F, Fut>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        intent: ContactRequestIntent,
        shielded_address_choice: ShieldedAddressChoice,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
        pay: F,
    ) -> WalletResult<Written<ContactRequestOutcome>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = WalletResult<WaitResult>> + Send,
    {
        let asked_for = self
            .older_request_asked_for(sender_identity_id, recipient_identity_id, intent)
            .await?;
        self.send_private_request(
            sender_identity_id,
            recipient_identity_id,
            asked_for,
            shielded_address_choice,
            account_label,
            auto_accept_proof,
            signer,
            crypto,
            pay,
        )
        .await
    }

    pub(super) async fn send_private_reply<S, C, F, Fut>(
        &self,
        request: &ContactRequest,
        shielded_address_choice: ShieldedAddressChoice,
        signer: &S,
        crypto: &C,
        pay: F,
    ) -> WalletResult<Written<ReplyOutcome>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = WalletResult<WaitResult>> + Send,
    {
        self.send_private_request(
            &request.recipient_id,
            &request.sender_id,
            OlderRequestAskedFor::Reply,
            shielded_address_choice,
            None,
            AutoAcceptProofSource::None,
            signer,
            crypto,
            pay,
        )
        .await
        .map(|sent| sent.map(ReplyOutcome::from))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn send_private_request<S, C, F, Fut>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        asked_for: OlderRequestAskedFor,
        shielded_address_choice: ShieldedAddressChoice,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
        pay: F,
    ) -> WalletResult<Written<ContactRequestOutcome>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = WalletResult<WaitResult>> + Send,
    {
        if !self.persister.persists_private_contact_scan_state() {
            return Err(PlatformWalletError::PrivateContactRecoveryUnsupported);
        }
        if self
            .private_payments_still_unrestored(sender_identity_id)
            .await?
        {
            return Err(PlatformWalletError::PrivateContactPaymentsNotRestored);
        }
        if let Err(error) =
            Box::pin(self.read_private_store_and_keys(sender_identity_id, crypto)).await
        {
            return Err(self
                .private_store_read_failure(sender_identity_id, recipient_identity_id, error)
                .await);
        }
        self.release_discharged_private_requests().await?;
        // A public request to the recipient whose outcome was not proved, which this read finds on
        // Platform, is recorded as sent, unless the wallet tracks a newer one. Either way it
        // publishes the relationship a private request is meant to keep off chain, so a send is
        // told so before it pays for one. An accept goes on: its reply is the request the wallet
        // tracks, which the check below adopts.
        let settled = Box::pin(self.settle_unconfirmed_public_request_logged(
            sender_identity_id,
            recipient_identity_id,
            false,
        ))
        .await;
        // The request the settle's proved read returned and recorded, kept for the evidence: a
        // reply that this call answers with it was found on Platform by this call.
        let settled_now = settled.recorded.clone();
        let is_news = settled.delivered
            && settled
                .recorded
                .is_none_or(|request| asked_for.is_answered_by(&request));
        if is_news && !matches!(asked_for, OlderRequestAskedFor::Reply) {
            return Err(PlatformWalletError::PublicContactRequestAlreadyDelivered(
                *recipient_identity_id,
            ));
        }
        // What this call's own proved reads find on Platform, the settle above and the read of
        // the sender's public requests: a public request it answers with is then adopted from
        // there.
        let mut swept = SentRequestsRead::default().and(settled_now);
        if asked_for.reads_sent_public_requests() {
            match Box::pin(self.read_sent_public_requests(sender_identity_id)).await {
                Ok(found) => swept.extend(found),
                Err(error) => {
                    return Err(self
                        .private_store_read_failure(
                            sender_identity_id,
                            recipient_identity_id,
                            error,
                        )
                        .await)
                }
            }
        }
        let held_by_wallet = self
            .persister
            .private_pair_journaled(sender_identity_id, recipient_identity_id);
        let reserved = self
            .with_managed(sender_identity_id, |managed| {
                if !matches!(asked_for, OlderRequestAskedFor::Reply) {
                    // "Already sent" with an older one would say nothing of the one under way
                    refuse_unsettled_request(
                        managed,
                        &self.persister,
                        recipient_identity_id,
                        false,
                    )?;
                }
                if let Some(sent) = managed
                    .dashpay()
                    .outgoing_request(recipient_identity_id)
                    .filter(|sent| asked_for.is_answered_by(sent))
                {
                    return Ok(PrivatePairReservation::AlreadySent(sent.clone()));
                }
                if managed
                    .dashpay()
                    .public_contact_request_unconfirmed(recipient_identity_id)
                {
                    return Err(PlatformWalletError::PublicContactRequestUnconfirmed(
                        *recipient_identity_id,
                    )
                    .before_dispatch());
                }
                (!held_by_wallet)
                    .then(|| managed.reserve_private_reply(*recipient_identity_id))
                    .flatten()
                    .map(PrivatePairReservation::Reserved)
                    .ok_or(PlatformWalletError::PrivateContactRequestPending(
                        *recipient_identity_id,
                    ))
            })
            .await
            .map_err(removed_before_send)??;
        let attempt = match reserved {
            PrivatePairReservation::Reserved(attempt) => attempt,
            PrivatePairReservation::AlreadySent(sent) => {
                return Ok(match swept.found(&sent) {
                    true => adopted_from_platform(sent),
                    false => tracked_as_sent(sent),
                })
            }
        };
        let mut reservation = PrivateReplyReservation {
            attempt,
            payment_started: PaymentStarted::default(),
            payment_may_have_executed: false,
        };
        let claim = ContactClaim::new(
            &self.core,
            *sender_identity_id,
            *recipient_identity_id,
            attempt,
            Some((&self.persister, &reservation.payment_started)),
        );
        let sent = Box::pin(self.send_reserved_private_contact_request(
            sender_identity_id,
            recipient_identity_id,
            &asked_for,
            shielded_address_choice,
            account_label,
            auto_accept_proof,
            signer,
            crypto,
            &mut reservation,
            pay,
        ))
        .await;
        let keep_pending = reservation.payment_may_have_executed
            || matches!(
                sent.as_ref()
                    .map_err(PlatformWalletError::dispatched_source),
                Err(PlatformWalletError::PrivateContactRequestPending(_)
                    | PlatformWalletError::ShieldedSpendUnconfirmed { .. }
                    | PlatformWalletError::ShieldedBroadcastMaybeDelivered(_))
            );
        if keep_pending {
            claim.keep();
        } else {
            claim.release().await;
        }
        // Only `pay` sends, and the payment is marked started by the time it returns.
        let payment_started = reservation.payment_started.is_marked();
        sent.map_err(|error| match payment_started {
            true => error,
            false => error.before_dispatch(),
        })
    }

    async fn read_private_store_to_end<C>(
        &self,
        identity_id: &Identifier,
        crypto: &C,
    ) -> WalletResult<bool>
    where
        C: ContactCryptoProvider + Sync,
    {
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

    /// After reading the store, prove the identity at least as high as every page. A new
    /// encryption or decryption key rewinds the read. Retry lagging proofs or changed keys up to
    /// [`PRIVATE_KEY_COVERAGE_ATTEMPTS`]; then report stale height or
    /// `PrivateContactStoreNotRead` respectively. Propagate fetch errors. Never reserve or send
    /// before coverage is established.
    async fn read_private_store_and_keys<C>(
        &self,
        identity_id: &Identifier,
        crypto: &C,
    ) -> WalletResult<bool>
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

    pub(super) async fn read_private_store_before_deciding<C>(
        &self,
        identity_id: &Identifier,
        crypto: &C,
    ) -> WalletResult<bool>
    where
        C: ContactCryptoProvider + Sync,
    {
        if self.private_payments_still_unrestored(identity_id).await? {
            return Err(PlatformWalletError::PrivateContactPaymentsNotRestored);
        }
        match Box::pin(self.read_private_store_and_keys(identity_id, crypto)).await {
            Err(PlatformWalletError::Sdk(
                refusal @ dash_sdk::Error::ProtocolVersionNotActive { required, .. },
            )) => match self.core.sdk.network_proven_below(required).await {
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

    /// Brings what the wallet tracks of `sender`'s requests of DashPay's older types up to date
    /// before a reply to `recipient` through a key exchange is paid for, so that one already sent is
    /// adopted: the private ones, and the public ones, which a wallet restored from its seed has
    /// not read before its first sync. Refused while the outcome of one to `recipient` is not known,
    /// and while either cannot be read.
    ///
    /// Returns the public requests its proved reads returned from Platform, the settle of one
    /// held as unconfirmed and the read of the sender's own: a reply the accept then adopts is
    /// reported as adopted from Platform only when it is one of them.
    #[cfg(feature = "shielded")]
    pub(crate) async fn reconcile_older_requests<C>(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        crypto: &C,
    ) -> WalletResult<SentRequestsRead>
    where
        C: ContactCryptoProvider + Sync,
    {
        let read = Box::pin(self.read_private_store_before_deciding(sender, crypto)).await;
        self.release_discharged_private_requests()
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let settled =
            Box::pin(self.settle_unconfirmed_public_request_logged(sender, recipient, false)).await;
        let mut found = SentRequestsRead::default().and(settled.recorded);
        let read = match read {
            Ok(_) => self.read_sent_public_requests(sender).await,
            Err(error) => Err(error),
        };
        match read {
            Ok(swept) => found.extend(swept),
            Err(error) => {
                return Err(self
                    .private_store_read_failure(sender, recipient, error)
                    .await)
            }
        }
        let info = self
            .core
            .ledger()
            .read()
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let dashpay = info
            .identity_manager
            .managed_identity(sender)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender))?
            .dashpay();
        if dashpay.outgoing_request(recipient).is_some() {
            return Ok(found);
        }
        if dashpay.public_contact_request_unconfirmed(recipient) {
            return Err(
                PlatformWalletError::PublicContactRequestUnconfirmed(*recipient).before_dispatch(),
            );
        }
        if dashpay.private_reply_pending(recipient)
            || self.persister.private_pair_journaled(sender, recipient)
        {
            return Err(PlatformWalletError::PrivateContactRequestPending(
                *recipient,
            ));
        }
        Ok(found)
    }

    /// `error`, which ended the store read a request from `sender` to `recipient` starts with, as
    /// a refusal before dispatch: the pair is not claimed yet and nothing is signed. It is kept
    /// as it is while an earlier request of the pair, public or private, has no proved outcome,
    /// or the wallet cannot tell: that one may still execute.
    pub(super) async fn private_store_read_failure(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        error: PlatformWalletError,
    ) -> PlatformWalletError {
        let earlier_open = self.persister.private_pair_journaled(sender, recipient)
            || self.core.ledger().read().await.map_or(true, |info| {
                info.identity_manager
                    .managed_identity(sender)
                    .is_none_or(|managed| {
                        let dashpay = managed.dashpay();
                        dashpay.public_contact_request_unconfirmed(recipient)
                            || dashpay.private_reply_pending(recipient)
                    })
            });
        if earlier_open {
            error
        } else {
            error.before_dispatch()
        }
    }

    async fn private_store_coverage(
        &self,
        identity_id: &Identifier,
        identity_height: u64,
    ) -> WalletResult<PrivateStoreCoverage> {
        let info = self.core.ledger().read().await?;
        let managed = info
            .identity_manager
            .managed_identity(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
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

    pub(crate) async fn reconcile_private_scan_keys(&self) -> WalletResult<()> {
        let persists_scan_state = self.persister.persists_private_contact_scan_state();
        let mut info = self.core.ledger().write().await?;
        let info = &mut *info;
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

    async fn store_private_payment_marker_before_paying(
        &self,
        owner: &Identifier,
        marker: PrivateContactRequestsPosition,
    ) -> WalletResult<()> {
        if !self.persister.persists_private_contact_scan_state() {
            return Err(PlatformWalletError::PrivateContactRecoveryUnsupported);
        }
        let Ok(state) = self.core.ledger().read().await else {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.core.wallet_id,
            )));
        };
        let mut changeset = ContactChangeSet::default();
        changeset
            .private_contact_requests_positions
            .insert(*owner, marker);
        self.persister.note_private_marker_stored(*owner, None);
        self.persister.store(changeset.into()).map_err(|error| {
            PlatformWalletError::Persistence(format!(
                "the private contact request's unresolved payment was not stored durably, so \
                     it is not paid for: {error}"
            ))
        })?;
        self.persister
            .note_private_marker_stored(*owner, Some(marker.private_payments_unresolved));
        drop(state);
        Ok(())
    }

    pub(crate) async fn private_payments_still_unrestored(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<bool> {
        let held = self.persister.private_payments_unrestored()
            || self.private_payments_unrestored(identity_id).await?;
        #[cfg(feature = "shielded")]
        if held && self.persister.retry_private_payment_restore().await {
            return Ok(self.persister.private_payments_unrestored()
                || self.private_payments_unrestored(identity_id).await?);
        }
        Ok(held)
    }

    pub(crate) async fn private_payments_unrestored(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<bool> {
        let info = self.core.ledger().read().await?;
        let managed = info
            .identity_manager
            .managed_identity(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        Ok(managed.dashpay().private_payments_unrestored())
    }

    /// What a contact request from `identity_id` waits for, as the wallet
    /// decides it ([`PrivateContactReadiness`]).
    pub async fn private_contact_readiness(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<PrivateContactReadiness> {
        self.release_discharged_private_requests().await?;
        let wallet_held = self.persister.private_payments_unrestored();
        let journaled = self
            .persister
            .private_sender_journaled(identity_id)
            .is_some();
        let info = self.core.ledger().read().await?;
        let dashpay = info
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

    /// Whether a contact request from `sender` to `recipient`, public or private, is held for a
    /// private one, as a send decides it: a private request to the recipient, of either version, is
    /// reserved (being paid for, or paid and not read back), or a private payment the shielded store's journal
    /// keeps unresolved holds the pair, whether or not the sender identity was removed and added
    /// again since (`WalletPersister::private_pair_journaled`).
    pub async fn private_pair_held(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
    ) -> WalletResult<bool> {
        self.release_discharged_private_requests().await?;
        let info = self.core.ledger().read().await?;
        let managed = info
            .identity_manager
            .managed_identity(sender)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender))?;
        Ok(refuse_unsettled_private_request(managed, &self.persister, recipient).is_err())
    }

    pub(crate) async fn any_private_payments_unrestored(&self) -> bool {
        self.core.ledger().read().await.is_ok_and(|info| {
            info.identity_manager
                .all_identities()
                .iter()
                .filter_map(|identity| info.identity_manager.managed_identity(&identity.id()))
                .any(|managed| managed.dashpay().private_payments_unrestored())
        })
    }

    /// Release the pending private requests whose payment's journal record was discharged
    /// (`WalletPersister::note_discharged_private_entries`): one proven expired, its anchor pruned
    /// with an input still unspent, can never be read back. Run before a private request is
    /// reserved, before a public one claims its pair, and by the private sync, so a retry needs no
    /// restart. Each identity's marker, its own part and the journal's, is stored again when it
    /// differs from the one last stored (`private_marker_stale`): a discharge clears the journal's
    /// part also for an identity whose own reservation a read-back already settled, so a reload
    /// does not hold it on a marker no payment backs.
    pub(crate) async fn release_discharged_private_requests(&self) -> WalletResult<()> {
        if !self.persister.has_unreleased_discharged_private_entries() {
            return Ok(());
        }
        let mut state = self.core.ledger().write().await?;
        let info = &mut *state;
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
            store_private_payment_marker(&self.persister, &state, &identity_id);
        }
        Ok(())
    }

    async fn with_managed<R>(
        &self,
        identity_id: &Identifier,
        f: impl FnOnce(&mut ManagedIdentity) -> R,
    ) -> WalletResult<R> {
        let mut info = self.core.ledger().write().await?;
        let managed = info
            .identity_manager
            .managed_identity_mut(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        Ok(f(managed))
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_reserved_private_contact_request<S, C, F, Fut>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        asked_for: &OlderRequestAskedFor,
        shielded_address_choice: ShieldedAddressChoice,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
        reservation: &mut PrivateReplyReservation,
        pay: F,
    ) -> WalletResult<Written<ContactRequestOutcome>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = WalletResult<WaitResult>> + Send,
    {
        // Before the provider is asked for a key and before anything is signed, sealed or
        // paid. The entry is built against the DashPay this build bundles, which says nothing
        // of what the network takes.
        self.refuse_dashpay_type_closed_to_new_documents(
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
        )
        .await?;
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
                PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                auto_accept_proof,
                crypto,
                Some(PRIVATE_RECIPIENT_LOOKUP),
            )
            .await?;
        let shielded_address = self
            .shielded_address_for(
                (sender_identity_id, recipient_identity_id),
                account_reference,
                asked_for,
                shielded_address_choice,
                crypto,
            )
            .await?;
        let missing_shielded_address = shielded_address.as_ref().err().copied();
        let shielded_address = shielded_address.ok();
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
            self.core.sdk.version(),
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
        let signing_identity = signing_identity
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let mut esk_seed = Zeroizing::new([0u8; 32]);
        StdRng::try_from_os_rng()
            .map_err(PlatformWalletError::identity_failure(
                "the OS RNG failed while sealing a private contact request",
            ))?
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
                self.core.sdk.version(),
            )
            .await;
        drop(esk_seed);
        let entry = sealed?;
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
        self.store_private_payment_marker_before_paying(sender_identity_id, marker)
            .await?;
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

        if let Some(shielded_address) = &shielded_address {
            self.check_contact_shielded_address(shielded_address)
                .await?;
        }

        // A sync can have read a request to the contact since the pair was reserved, and the
        // reference of this one was then made to follow it
        let answered = self
            .with_managed(sender_identity_id, |managed| {
                managed
                    .dashpay()
                    .outgoing_request(recipient_identity_id)
                    .filter(|sent| asked_for.is_answered_by(sent))
                    .cloned()
            })
            .await
            .map_err(removed_before_send)?;
        if let Some(sent) = answered {
            return Ok(tracked_as_sent(sent));
        }

        // `pay` marks the payment started right before it may reach the
        // network: from then on the reservation is the sync's to settle,
        // whatever happens to this send.
        //
        // Nothing is held across this call, and nothing may be: a payment
        // from the shielded pool (`PlatformWallet::pay_private_contact_request`)
        // takes the wallet generation's lifecycle gate itself, before the
        // shielded store and the wallet manager lock. The gate is write-preferring and not reentrant, so holding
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
        let paid = paid?;

        let recorded = Box::pin(self.read_back_private_request(
            sender_identity_id,
            &recipient_identity,
            &expected,
            paid.metadata.height,
            crypto,
        ))
        .await;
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
        Ok(Written {
            value: ContactRequestOutcome::Sent {
                request: contact_request,
                missing_shielded_address,
            },
            evidence: WriteEvidence::waited(WriteStep::DashPayPrivateContactRequest, paid),
        })
    }

    /// Read a paid private request back from the store with a private sync, and return the
    /// sender's tracked request to `recipient` when it is `expected`, the one paid for.
    ///
    /// `recipient` is the copy the send sealed the entry to, so the entry's recipient key is
    /// resolved from it and the read fetches the recipient only for another entry to it
    /// (`scan_private_contacts`).
    ///
    /// The payment's proof was made at `paid_height`, so the store holds the entry in every block
    /// from it on. A node may still answer from an earlier block, which the SDK takes within its
    /// height tolerance: a page from it ends before the entry, and a fetch of an identity the
    /// entry is checked against fails or holds the read. The read is made again, after
    /// [`POST_SEND_READ_BACK_RETRY_DELAY`] and up to [`POST_SEND_READ_BACK_ATTEMPTS`] reads in
    /// all, while it does not reach the store's end from a block at or after `paid_height` with
    /// every identity's entries recorded, or fails in a way another node may not. A read that
    /// reached the end from such a block and recorded no matching request is not made again: the
    /// request is not one the store shows, and stays pending for a later sync.
    async fn read_back_private_request<C>(
        &self,
        sender_identity_id: &Identifier,
        recipient: &Identity,
        expected: &ContactRequest,
        paid_height: u64,
        crypto: &C,
    ) -> Option<ContactRequest>
    where
        C: ContactCryptoProvider + Sync,
    {
        let recipient_identity_id = &recipient.id();
        // What the last read that returned showed, for the warning when no read recorded it.
        let mut last_complete = None;
        let mut last_end_height = None;
        for attempt in 0..POST_SEND_READ_BACK_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(POST_SEND_READ_BACK_RETRY_DELAY).await;
            }
            let read_again = match Box::pin(self.scan_private_contacts(
                crypto,
                POST_SEND_SYNC_PAGES,
                Some(recipient),
            ))
            .await
            {
                Ok(pass) => {
                    last_complete = Some(pass.report.complete);
                    last_end_height = pass.end_height;
                    let read_again = !pass.report.complete
                        || pass.end_height.is_some_and(|height| height < paid_height);
                    if read_again {
                        tracing::debug!(
                            sender = %sender_identity_id,
                            recipient = %recipient_identity_id,
                            attempt,
                            complete = pass.report.complete,
                            end_height = ?pass.end_height,
                            paid_height,
                            "private contact request paid for; the read back did not finish \
                             or came from before the payment's block"
                        );
                    }
                    read_again
                }
                Err(error) => {
                    tracing::warn!(
                        sender = %sender_identity_id,
                        recipient = %recipient_identity_id,
                        attempt,
                        %error,
                        "private contact request paid for; reading it back failed"
                    );
                    matches!(&error, PlatformWalletError::Sdk(error) if error.can_retry())
                }
            };
            let recorded = match self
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
            {
                Ok(recorded) => recorded,
                Err(error) => {
                    tracing::warn!(
                        sender = %sender_identity_id,
                        recipient = %recipient_identity_id,
                        %error,
                        "private contact request paid for; it cannot be read back on this \
                         handle, so it is reported pending"
                    );
                    return None;
                }
            };
            if recorded.is_some() || !read_again {
                return recorded;
            }
        }
        tracing::warn!(
            sender = %sender_identity_id,
            recipient = %recipient_identity_id,
            paid_height,
            last_complete = ?last_complete,
            last_end_height = ?last_end_height,
            "private contact request paid for; it was not read back yet, a later sync reads it"
        );
        None
    }

    /// Accept a contact request that came privately, replying privately: as
    /// [`Self::accept_contact_request_with_external_signer`], with the reply sent by
    /// [`Self::send_private_contact_request`], signed by `signer` and paid for by `pay`.
    ///
    /// The evidence is the reply's ([`WriteStep::DashPayPrivateContactRequest`]): what `pay`'s
    /// wait established, or no step where the wallet tracked a reply already and nothing was
    /// paid.
    pub async fn accept_private_contact_request<S, C, F, Fut>(
        &self,
        request: &ContactRequest,
        shielded_address_choice: ShieldedAddressChoice,
        signer: &S,
        crypto: &C,
        pay: F,
    ) -> WalletResult<Written<AcceptedContactRequest>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = WalletResult<WaitResult>> + Send,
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
        if let Err(error) =
            Box::pin(self.read_private_store_and_keys(&request.recipient_id, crypto)).await
        {
            return Err(self
                .private_store_read_failure(&request.recipient_id, &request.sender_id, error)
                .await);
        }
        Box::pin(
            self.accept_contact_request_replying_with(request, crypto, || {
                self.send_private_reply(request, shielded_address_choice, signer, crypto, pay)
            }),
        )
        .await
    }

    /// Accept `request` replying the way it came: privately, paid by `pay`, when it came privately
    /// and we have sent its sender no request yet ([`Self::accept_private_contact_request`]);
    /// otherwise with a `contactRequest` document, or by adopting the reply already sent
    /// ([`Self::accept_contact_request_with_external_signer`]). The evidence is that of the
    /// accept it went as, so its step says which reply was sent.
    pub async fn accept_contact_request_replying_in_kind<S, C, F, Fut>(
        &self,
        request: &ContactRequest,
        shielded_address_choice: ShieldedAddressChoice,
        signer: &S,
        crypto: &C,
        pay: F,
    ) -> WalletResult<Written<AcceptedContactRequest>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = WalletResult<WaitResult>> + Send,
    {
        if let Err(error) =
            Box::pin(self.read_private_store_before_deciding(&request.recipient_id, crypto)).await
        {
            return Err(self
                .private_store_read_failure(&request.recipient_id, &request.sender_id, error)
                .await);
        }
        if self.needs_private_reply(request).await {
            Box::pin(self.accept_private_contact_request(
                request,
                shielded_address_choice,
                signer,
                crypto,
                pay,
            ))
            .await
        } else {
            Box::pin(self.accept_contact_request_with_external_signer(
                request,
                shielded_address_choice,
                signer,
                crypto,
            ))
            .await
        }
    }

    async fn private_scan_identities(
        &self,
    ) -> WalletResult<(Vec<ScannedIdentity>, PrivateDocumentKeyPaths)> {
        let info = self.core.read_info().await?;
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
                    self.core.sdk.network,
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

    /// Read DashPay's private contact request store for the wallet's identities, at most
    /// `max_pages` pages from the earliest of their cursors, and ingest what it holds for them:
    /// requests to them, each checked against the keys of its sender and of the identity it is to,
    /// and requests they sent, recovered from the store alone and checked to be theirs.
    ///
    /// Refused with [`PlatformWalletError::SeedMismatch`], before any page is read and with no
    /// position moved, when `crypto` does not resolve this wallet's seed
    /// ([`IdentityWallet::verify_seed_binds`]): another seed derives valid but unrelated keys,
    /// which open nothing, so its pass would record as read pages holding requests it never saw,
    /// and nothing rewinds them once the provider is fixed.
    pub async fn sync_private_contact_requests<C>(
        &self,
        crypto: &C,
        max_pages: usize,
    ) -> WalletResult<PrivateContactSyncReport>
    where
        C: ContactCryptoProvider + Sync,
    {
        Ok(
            Box::pin(self.scan_private_contacts(crypto, max_pages, None))
                .await?
                .report,
        )
    }

    /// A pass over the store, as [`Self::sync_private_contact_requests`] makes it.
    ///
    /// `sealed_to` is a copy of the recipient of a request the wallet just sealed and paid for,
    /// which the send fetched before paying. A sent entry to it sealed to a key that copy holds
    /// takes its key id from the copy, with no fetch of the recipient: a key id names the same key
    /// in every copy of an identity, as Platform never changes or removes a key, and a fetch right
    /// after the payment would tell the node that serves it which identity the new entry is likely
    /// to. Any other sent entry is resolved from a fetch proved at or after its block, as an older
    /// copy may lack the key it was sealed to.
    async fn scan_private_contacts<C: ContactCryptoProvider + Sync>(
        &self,
        crypto: &C,
        max_pages: usize,
        sealed_to: Option<&Identity>,
    ) -> WalletResult<PrivateStorePass> {
        self.release_discharged_private_requests().await?;
        self.reconcile_private_scan_keys().await?;
        let (mut identities, paths) = self.private_scan_identities().await?;
        let mut report = PrivateContactSyncReport::default();
        let mut end_height = None;
        let Some(start) = identities.iter().map(|identity| identity.position).min() else {
            report.complete = true;
            return Ok(PrivateStorePass { report, end_height });
        };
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
                self.core.sdk.network,
                KeyDerivationType::ECDSA,
                identity_index,
                key_id,
            )
        };
        let contract = dashpay_contract()?;
        let mut proved_identities: BTreeMap<Identifier, ProvedIdentity> = BTreeMap::new();
        let mut recipients: BTreeMap<Identifier, ProvedIdentity> = BTreeMap::new();
        report.next_position = start;
        let mut pass_total: u64 = self.persister.private_store_size_proved();
        let persists_scan_state = self.persister.persists_private_contact_scan_state();

        let mut batches = std::pin::pin!(self
            .core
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
                    self.core
                        .sdk
                        .fetch_private_contact_request_identities(&stale)
                        .await?,
                );
                let read = private_contact_requests_from_scan(
                    &contract,
                    scan,
                    &proved_identities,
                    self.core.sdk.version(),
                )?;
                pass_total = pass_total.max(read.total_count);
                self.persister
                    .note_private_store_size_proved(read.total_count);
                let reaches_end = read.next_position >= pass_total;
                let sealed_to_key = |sent: &SentPrivateContactRequest| {
                    sealed_to
                        .filter(|recipient| recipient.id() == sent.recipient_id)
                        .and_then(|recipient| {
                            key_id_sealed_to(recipient, &sent.recipient_public_key)
                        })
                };
                let mut stale_recipients: BTreeMap<Identifier, u64> = BTreeMap::new();
                for sent in read
                    .sent
                    .iter()
                    .filter(|sent| sealed_to_key(sent).is_none())
                {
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
                        .core
                        .sdk
                        .fetch_private_contact_request_identities_with_settings(
                            &BTreeMap::from([(recipient_id, height)]),
                            Some(PRIVATE_RECIPIENT_LOOKUP),
                        )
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

                let mut records: Vec<(Identifier, ContactRequest, bool, Option<[u8; 43]>)> =
                    Vec::new();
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
                    let from_sealed_copy = sealed_to_key(sent);
                    if from_sealed_copy.is_none()
                        && unreadable_recipients.contains(&sent.recipient_id)
                    {
                        continue;
                    }
                    let recipient_key_id = from_sealed_copy.or_else(|| {
                        recipients
                            .get(&sent.recipient_id)
                            .and_then(|proved| proved.identity.as_ref())
                            .and_then(|recipient| {
                                key_id_sealed_to(recipient, &sent.recipient_public_key)
                            })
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

                // Nothing reads these entries again once the position is past them, so where a
                // request through a key exchange stands in place of one, the account it gave its
                // recipient a key of is put on file first
                let behind_key_exchange = {
                    let info = self.core.ledger().read().await?;
                    records
                        .iter()
                        .filter(|(_, _, is_received, _)| !is_received)
                        .map(|(owner, record, ..)| (*owner, record.recipient_id))
                        .filter(|(owner, recipient)| {
                            info.identity_manager
                                .managed_identity(owner)
                                .is_some_and(|managed| sent_through_exchange(managed, recipient))
                        })
                        .collect()
                };
                self.build_receiving_accounts(behind_key_exchange, crypto)
                    .await;

                let mut candidates = Vec::new();
                {
                    let mut state = self.core.ledger().write().await?;
                    let (wallet, info) = state.wallet_mut_and_info_mut();
                    for identity in identities.iter_mut() {
                        let identity_id = identity.identity_id;
                        let Some(managed) =
                            info.identity_manager.managed_identity_mut(&identity_id)
                        else {
                            continue;
                        };
                        let account_missing = records.iter().any(|(owner, record, received, _)| {
                            *owner == identity_id
                                && !received
                                && sent_through_exchange(managed, &record.recipient_id)
                                && !has_receiving_account(
                                    &info.core_wallet,
                                    owner,
                                    &record.recipient_id,
                                )
                        });
                        if (held.contains(&identity_id) || account_missing) && !identity.failed {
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
                        for (record, shielded_address) in &addresses {
                            managed.note_private_shielded_address(record, *shielded_address);
                        }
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
                            if !identity.failed && !identity.rewound {
                                managed.note_private_store_page_read(heights.max);
                            }
                            let after = managed.dashpay().private_contact_requests_position();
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
                            #[cfg(feature = "shielded")]
                            if !read_back.is_empty() {
                                self.persister.note_read_back_private_entries(read_back);
                            }
                        } else if !identity.failed {
                            identity.failed = true;
                            report.unpersisted_identities.push(identity_id);
                        }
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
                    report.complete = report.unpersisted_identities.is_empty();
                    end_height = Some(heights.min);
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
        Ok(PrivateStorePass { report, end_height })
    }

    /// Restore, after a restart, the pending private requests whose payment is unconfirmed:
    /// `entries` are those of the signed transitions the shielded store keeps for unconfirmed
    /// spends to DashPay's `privateContactRequest` store
    /// (`PlatformWallet::restore_pending_private_contact_requests` reads them). Each opens with the
    /// keys of the wallet's identities, and every one an identity sent reserves its recipient again
    /// under the entry's commitment, so no second request to it is sent, privately or publicly,
    /// until a private sync reads the entry back and settles it. A recipient already reserved keeps
    /// its reservation, which gets the entry's commitment only when it has none yet. Returns the
    /// (sender, recipient) pairs restored.
    ///
    /// An entry whose request does not decode is left alone: no sync could record it, so its
    /// reservation would never settle. A record saved with the request it pays for is restored
    /// without this call when the wallet binds to its shielded coordinator
    /// (`PlatformWallet::restore_private_contact_payments`); this call stays for records saved
    /// before that.
    pub async fn restore_pending_private_contact_requests<C>(
        &self,
        entries: &[BinaryData],
        crypto: &C,
    ) -> WalletResult<Vec<(Identifier, Identifier)>>
    where
        C: ContactCryptoProvider + Sync,
    {
        self.restore_private_reservations(entries, crypto, None)
            .await
    }

    #[cfg(all(test, feature = "shielded"))]
    pub(crate) async fn restore_private_payments(
        &self,
        payments: &[JournaledPrivatePayment],
        journal_authoritative: bool,
    ) -> WalletResult<Vec<(Identifier, Identifier)>> {
        restore_journaled_private_payments(
            self.core.ledger(),
            &self.persister,
            payments,
            &[],
            journal_authoritative,
        )
        .await
        .map(|(restored, _)| restored)
    }

    /// Whether an earlier private payment from `sender` to `recipient` that the shielded store's
    /// journal keeps, `journaled` being each one's (account reference, entry commitment), may still
    /// execute, neither its request nor a later one being recorded: then the recipient stays
    /// reserved for that entry instead of the one about to be paid, which must not be.
    #[cfg(feature = "shielded")]
    pub(crate) async fn hold_for_journaled_private_payment(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        journaled: &[(u32, [u8; 32])],
    ) -> WalletResult<bool> {
        if journaled.is_empty() {
            return Ok(false);
        }
        let payments: Vec<JournaledPrivatePayment> = journaled
            .iter()
            .map(|&(account_reference, commitment)| {
                (*sender, *recipient, account_reference, commitment, None)
            })
            .collect();
        let mut info = self.core.write_info().await?;
        if info.identity_manager.managed_identity(sender).is_none() {
            return Err(PlatformWalletError::IdentityNotFound(*sender));
        }
        let reserved = reserve_unresolved_private_payments(
            &mut info,
            &self.persister,
            &payments,
            Some((*sender, *recipient)),
        );
        Ok(!reserved.restored.is_empty())
    }

    #[cfg(test)]
    pub(crate) async fn hold_for_restored_private_contact_request<C>(
        &self,
        entries: &[BinaryData],
        crypto: &C,
        sender: &Identifier,
        recipient: &Identifier,
    ) -> WalletResult<bool>
    where
        C: ContactCryptoProvider + Sync,
    {
        let pair = (*sender, *recipient);
        Ok(self
            .restore_private_reservations(entries, crypto, Some(pair))
            .await?
            .contains(&pair))
    }

    async fn restore_private_reservations<C>(
        &self,
        entries: &[BinaryData],
        crypto: &C,
        paying: Option<(Identifier, Identifier)>,
    ) -> WalletResult<Vec<(Identifier, Identifier)>>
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
            if Identifier::from(*sent.entry.sender_identity_id()) != sender {
                continue;
            }
            let recipient = Identifier::from(*sent.entry.recipient_identity_id());
            let request = decode_private_document_payload(
                document_type,
                sent.entry.payload(),
                self.core.sdk.version(),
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
        let mut info = self.core.write_info().await?;
        let reserved =
            reserve_unresolved_private_payments(&mut info, &self.persister, &payments, paying);
        Ok(reserved.restored)
    }
}

#[cfg(test)]
mod tests;
