//! Contact request sync, ingest, collapse, account-build queueing, sent query,
//! and ignore/unignore operations.

use std::collections::BTreeMap;

use dpp::document::{Document, DocumentV0Getters};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::platform_value::Value;
use dpp::prelude::Identifier;
use key_wallet::account::account_collection::DashpayAccountKey;
use key_wallet::bip32::ChildIndex;
use key_wallet::wallet::Wallet;
use platform_encryption::account_reference_version;

use super::ENCRYPTED_SHIELDED_ADDRESS;
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{
    upsert_pending_contact_crypto, ContactChangeSet, Merge, PendingContactCrypto,
    PendingContactCryptoOp, PlatformWalletChangeSet,
};
use crate::error::PlatformWalletError;
use crate::util::now_ms;
use crate::wallet::identity::network::private_contact_requests::with_journaled_marker;
use crate::wallet::identity::network::DashPayView;
use crate::wallet::identity::state::managed_identity::{
    freshness, predates, SentContactRequestOutcome,
};
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::types::dashpay::established_contact::EstablishedContact;
use crate::wallet::identity::ManagedIdentity;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::PlatformWalletInfo;

/// High-water rewind window applied to incremental contact-request queries.
pub(super) const SYNC_OVERLAP_MS: u64 = 10 * 60_000;

/// Max `AutoAccept` ops queued per owner.
const MAX_AUTO_ACCEPT_QUEUED_PER_OWNER: usize = 64;

pub(super) fn query_lower_bound(high_water: Option<u64>) -> Option<u64> {
    high_water.map(|hw| hw.saturating_sub(SYNC_OVERLAP_MS))
}

/// Collapse received contact requests to the newest per sender.
pub(in crate::wallet::identity::network) fn newest_received_per_sender(
    requests: impl IntoIterator<Item = ContactRequest>,
) -> BTreeMap<Identifier, ContactRequest> {
    collapse_newest(requests, |r| r.sender_id)
}

/// Collapse sent contact requests to the newest per recipient.
pub(in crate::wallet::identity::network) fn newest_sent_per_recipient(
    requests: impl IntoIterator<Item = ContactRequest>,
) -> BTreeMap<Identifier, ContactRequest> {
    collapse_newest(requests, |r| r.recipient_id)
}

fn collapse_newest(
    requests: impl IntoIterator<Item = ContactRequest>,
    key_of: impl Fn(&ContactRequest) -> Identifier,
) -> BTreeMap<Identifier, ContactRequest> {
    let mut newest: BTreeMap<Identifier, ContactRequest> = BTreeMap::new();
    for req in requests {
        let key = key_of(&req);
        let replace = newest
            .get(&key)
            .is_none_or(|cur| freshness(&req) > freshness(cur));
        if replace {
            newest.insert(key, req);
        }
    }
    newest
}

/// Run the sweep's sent-side pipeline: record earliest heights, collapse to
/// newest per recipient, ingest, and mark sent sweep completed when `fetch_ok`.
pub(in crate::wallet::identity::network) fn ingest_sent_sweep(
    managed: &mut ManagedIdentity,
    persister: &WalletPersister,
    identity_id: Identifier,
    requests: impl IntoIterator<Item = ContactRequest>,
    fetch_ok: bool,
) -> bool {
    let requests: Vec<ContactRequest> = requests.into_iter().collect();
    for request in &requests {
        managed.note_sent_request_core_height(request.recipient_id, request.core_height_created_at);
    }
    let newest_by_recipient = newest_sent_per_recipient(requests);
    let persisted = ingest_sent_requests(
        managed,
        persister,
        identity_id,
        newest_by_recipient,
        &mut Vec::new(),
    );
    if fetch_ok && persisted {
        managed.mark_sent_sweep_completed();
    }
    persisted
}

/// Whether `tracked` records `account_reference` or supersedes it by version.
pub(in crate::wallet::identity::network) fn records_or_supersedes(
    tracked: &ContactRequest,
    account_reference: u32,
) -> bool {
    tracked.account_reference == account_reference
        || account_reference_version(account_reference)
            < account_reference_version(tracked.account_reference)
}

/// Ingest collapsed received contact requests for one identity.
pub(in crate::wallet::identity::network) fn ingest_received_requests(
    managed: &mut ManagedIdentity,
    persister: &WalletPersister,
    identity_id: Identifier,
    newest_by_sender: BTreeMap<Identifier, ContactRequest>,
    rotated_contacts: &mut Vec<Identifier>,
    all_requests: &mut Vec<ContactRequest>,
) -> bool {
    for (sender_id, contact_request) in newest_by_sender {
        if managed.is_sender_ignored(&sender_id) {
            tracing::debug!(
                sender = %sender_id,
                recipient = %identity_id,
                account_reference = contact_request.account_reference,
                "Skipping ignored sender's contact request"
            );
            continue;
        }
        let tracked = managed.dashpay().incoming_request(&sender_id);
        let tracked_reference = tracked.map(|r| r.account_reference);
        if tracked_reference == Some(contact_request.account_reference) {
            continue;
        }
        if tracked.is_some_and(|tracked| predates(&contact_request, tracked)) {
            continue;
        }
        if tracked_reference.is_some() {
            match managed.apply_rotated_incoming_request(contact_request.clone(), persister) {
                Ok(true) => rotated_contacts.push(sender_id),
                Ok(false) => {}
                Err(e) => {
                    tracing::error!(
                        recipient = %identity_id, error = %e,
                        "received-request rotation persist failed; leaving received cursor for retry"
                    );
                    return false;
                }
            }
            all_requests.push(contact_request);
            continue;
        }
        if let Err(e) = managed.add_incoming_contact_request(contact_request.clone(), persister) {
            tracing::error!(
                recipient = %identity_id, error = %e,
                "received-request ingest persist failed; leaving received cursor for retry"
            );
            return false;
        }
        all_requests.push(contact_request);
    }
    true
}

/// Ingest collapsed sent contact requests for one identity.
pub(in crate::wallet::identity::network) fn ingest_sent_requests(
    managed: &mut ManagedIdentity,
    persister: &WalletPersister,
    identity_id: Identifier,
    newest_by_recipient: BTreeMap<Identifier, ContactRequest>,
    recorded: &mut Vec<ContactRequest>,
) -> bool {
    for contact_request in newest_by_recipient.into_values() {
        match managed.track_sent_contact_request(contact_request.clone(), persister) {
            Ok(SentContactRequestOutcome::Recorded) => recorded.push(contact_request),
            Ok(
                SentContactRequestOutcome::AlreadyTracked | SentContactRequestOutcome::Superseded,
            ) => {}
            Err(e) => {
                tracing::error!(
                    owner = %identity_id, error = %e,
                    "sent-request ingest persist failed; leaving sent cursor for retry"
                );
                return false;
            }
        }
    }
    true
}

/// Tear down stale external accounts for rotated or reference-mismatched contacts.
pub(in crate::wallet::identity::network) fn tear_down_stale_external_accounts(
    wallet: &mut Wallet,
    info: &mut PlatformWalletInfo,
    identity_id: &Identifier,
    mut rotated: Vec<Identifier>,
) {
    let key_for = |contact_id: &Identifier| DashpayAccountKey {
        index: ChildIndex::ZERO,
        user_identity_id: identity_id.to_buffer(),
        friend_identity_id: contact_id.to_buffer(),
    };
    if let Some(managed) = info.identity_manager.managed_identity(identity_id) {
        for (contact_id, contact) in managed.dashpay().established_contacts() {
            let has_external = info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .contains_key(&key_for(contact_id));
            if external_account_needs_rebuild(contact, has_external)
                && !rotated.contains(contact_id)
            {
                rotated.push(*contact_id);
            }
        }
    }
    for contact_id in &rotated {
        let key = key_for(contact_id);
        wallet.accounts.dashpay_external_accounts.remove(&key);
        info.core_wallet
            .accounts
            .dashpay_external_accounts
            .remove(&key);
    }
}

/// Whether a registered outbound external account is stale against the contact's
/// live `incoming_request.account_reference`.
pub(in crate::wallet::identity::network) fn external_account_needs_rebuild(
    contact: &EstablishedContact,
    has_external: bool,
) -> bool {
    has_external
        && !contact.payment_channel_broken
        && contact.external_account_reference != Some(contact.incoming_request.account_reference)
}

/// Contact accounts to build after releasing the sync sweep's write guard.
pub(in crate::wallet::identity::network) struct AccountBuildCandidate {
    pub(super) contact_id: Identifier,
    pub(super) external: Option<ExternalAccountBuild>,
}

pub(super) struct ExternalAccountBuild {
    pub(super) encrypted_public_key: Vec<u8>,
    pub(super) our_decryption_key_index: u32,
    pub(super) contact_encryption_key_index: u32,
}

/// What one contact-request sync pass reached.
#[derive(Debug, Default, Clone)]
pub struct ContactSyncReport {
    /// Newly discovered incoming contact requests.
    pub requests: Vec<ContactRequest>,
    /// Identities the pass tried to fetch for.
    pub identities_attempted: usize,
    /// Identities whose received-side fetch failed.
    pub failed_identities: Vec<Identifier>,
    /// Identities whose received side succeeded but sent-side fetch failed.
    pub degraded_identities: Vec<Identifier>,
    /// Identities whose local ingest failed to persist.
    pub unpersisted_identities: Vec<Identifier>,
}

impl ContactSyncReport {
    /// True when every identity's fetches and local writes succeeded.
    pub fn is_complete(&self) -> bool {
        self.failed_identities.is_empty()
            && self.degraded_identities.is_empty()
            && self.unpersisted_identities.is_empty()
    }

    /// True when at least one identity was attempted and every received fetch failed.
    pub fn is_fully_degraded(&self) -> bool {
        self.identities_attempted > 0 && self.failed_identities.len() == self.identities_attempted
    }
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Fetch and process contact requests for all local identities.
    pub async fn sync_contact_requests(&self) -> Result<Vec<ContactRequest>, PlatformWalletError> {
        let report = self.sync_contact_requests_reporting().await?;
        if report.is_fully_degraded() {
            return Err(PlatformWalletError::ContactSyncUnreachable {
                identities: report.identities_attempted,
            });
        }
        Ok(report.requests)
    }

    /// [`Self::sync_contact_requests`], returning the full [`ContactSyncReport`].
    pub async fn sync_contact_requests_reporting(
        &self,
    ) -> Result<ContactSyncReport, PlatformWalletError> {
        self.settle_unconfirmed_public_requests().await;
        let identities: Vec<(Identifier, Option<u64>, Option<u64>)> = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            info.identity_manager
                .all_identities()
                .into_iter()
                .map(|i| {
                    let id = i.id();
                    let (hwr, hws) = info
                        .identity_manager
                        .managed_identity(&id)
                        .map(|m| {
                            (
                                m.dashpay().high_water_received_ms(),
                                m.dashpay().high_water_sent_ms(),
                            )
                        })
                        .unwrap_or((None, None));
                    (id, hwr, hws)
                })
                .collect()
        };

        let mut report = ContactSyncReport {
            identities_attempted: identities.len(),
            ..Default::default()
        };
        let mut all_requests = Vec::new();

        for (identity_id, hw_received, hw_sent) in identities {
            let received_docs = match self
                .sdk
                .fetch_received_contact_requests(identity_id, query_lower_bound(hw_received))
                .await
            {
                Ok(docs) => docs,
                Err(e) => {
                    tracing::warn!(
                        identity = %identity_id,
                        error = %e,
                        "Failed to fetch received contact requests; skipping this identity"
                    );
                    report.failed_identities.push(identity_id);
                    continue;
                }
            };
            let mut sent_ok = true;
            let sent_docs = match self
                .sdk
                .fetch_sent_contact_requests(identity_id, query_lower_bound(hw_sent))
                .await
            {
                Ok(docs) => docs,
                Err(e) => {
                    tracing::warn!(
                        identity = %identity_id,
                        error = %e,
                        "Failed to fetch sent contact requests; reconciling received side only"
                    );
                    sent_ok = false;
                    report.degraded_identities.push(identity_id);
                    Default::default()
                }
            };

            let max_received = received_docs
                .values()
                .filter_map(|d| d.as_ref().and_then(DocumentV0Getters::created_at))
                .max();
            let max_sent = sent_docs
                .values()
                .filter_map(|d| d.as_ref().and_then(DocumentV0Getters::created_at))
                .max();

            let candidates = {
                let mut wm = self.wallet_manager.write().await;
                let Some((wallet, info)) = wm.get_wallet_mut_and_info_mut(&self.wallet_id) else {
                    report.unpersisted_identities.push(identity_id);
                    continue;
                };
                let Some(managed) = info.identity_manager.managed_identity_mut(&identity_id) else {
                    report.unpersisted_identities.push(identity_id);
                    continue;
                };
                let mut rotated_contacts = Vec::new();
                let parsed_received = received_docs.values().filter_map(|maybe_doc| {
                    let doc = maybe_doc.as_ref()?;
                    Self::parse_contact_request_doc(doc, doc.owner_id(), identity_id)
                });
                let received_persist_ok = ingest_received_requests(
                    managed,
                    &self.persister,
                    identity_id,
                    newest_received_per_sender(parsed_received),
                    &mut rotated_contacts,
                    &mut all_requests,
                );
                let parsed_sent = sent_docs.values().filter_map(|maybe_doc| {
                    let doc = maybe_doc.as_ref()?;
                    let recipient_id = doc
                        .properties()
                        .get("toUserId")
                        .and_then(|v: &Value| v.to_identifier().ok())?;
                    Self::parse_sent_contact_request_doc(doc, identity_id, recipient_id)
                });
                let sent_persist_ok =
                    ingest_sent_sweep(managed, &self.persister, identity_id, parsed_sent, sent_ok);

                if received_persist_ok {
                    managed.advance_high_water_received(hw_received, max_received);
                }
                if sent_ok && sent_persist_ok {
                    managed.advance_high_water_sent(hw_sent, max_sent);
                }
                if !received_persist_ok || !sent_persist_ok {
                    report.unpersisted_identities.push(identity_id);
                }
                tear_down_stale_external_accounts(wallet, info, &identity_id, rotated_contacts);
                Self::collect_account_build_candidates(info, &identity_id)
            };

            for candidate in candidates {
                self.build_contact_accounts(&identity_id, candidate).await;
            }
            self.enqueue_pending_auto_accepts(&identity_id).await;
        }

        report.requests = all_requests;
        Ok(report)
    }

    pub(super) fn parse_contact_request_doc(
        doc: &Document,
        sender_id: Identifier,
        recipient_id: Identifier,
    ) -> Option<ContactRequest> {
        let props = doc.properties();
        let sender_key_index = props
            .get("senderKeyIndex")
            .and_then(|v: &Value| v.to_integer::<u32>().ok());
        let recipient_key_index = props
            .get("recipientKeyIndex")
            .and_then(|v: &Value| v.to_integer::<u32>().ok());
        let account_reference = props
            .get("accountReference")
            .and_then(|v: &Value| v.to_integer::<u32>().ok());
        let encrypted_public_key = props
            .get("encryptedPublicKey")
            .and_then(|v: &Value| v.to_binary_bytes().ok());
        let auto_accept_proof = props
            .get("autoAcceptProof")
            .and_then(|v: &Value| v.to_binary_bytes().ok());
        let encrypted_account_label = props
            .get("encryptedAccountLabel")
            .and_then(|v: &Value| v.to_binary_bytes().ok());
        let encrypted_shielded_address = props
            .get(ENCRYPTED_SHIELDED_ADDRESS)
            .and_then(|v: &Value| v.to_binary_bytes().ok());

        match (
            sender_key_index,
            recipient_key_index,
            account_reference,
            encrypted_public_key,
        ) {
            (Some(ski), Some(rki), Some(ar), Some(epk)) => {
                let mut request = ContactRequest::new(
                    sender_id,
                    recipient_id,
                    ski,
                    rki,
                    ar,
                    epk,
                    doc.created_at_core_block_height().unwrap_or(0),
                    doc.created_at().unwrap_or(0),
                );
                request.auto_accept_proof = auto_accept_proof;
                request.encrypted_account_label = encrypted_account_label;
                request.encrypted_shielded_address = encrypted_shielded_address;
                Some(request)
            }
            _ => {
                tracing::warn!(
                    sender = %sender_id,
                    recipient = %recipient_id,
                    "Skipping contact request document: missing required field"
                );
                None
            }
        }
    }

    pub(super) fn parse_sent_contact_request_doc(
        doc: &Document,
        owner_id: Identifier,
        recipient_id: Identifier,
    ) -> Option<ContactRequest> {
        Self::parse_contact_request_doc(doc, owner_id, recipient_id)
    }

    pub(super) fn parse_own_sent_contact_request_doc(doc: &Document) -> Option<ContactRequest> {
        let recipient_id = doc
            .properties()
            .get("toUserId")
            .and_then(|v: &Value| v.to_identifier().ok())?;
        Self::parse_sent_contact_request_doc(doc, doc.owner_id(), recipient_id)
    }

    /// Upsert pending contact-crypto entries for `identity_id` under the write
    /// lock (serialized with identity removal) and persist the add-delta.
    async fn persist_pending_crypto_entries(
        &self,
        identity_id: &Identifier,
        entries: Vec<PendingContactCrypto>,
        label: &'static str,
    ) {
        let mut wm = self.wallet_manager.write().await;
        let Ok(info) = self.current_wallet_info_mut(&mut wm) else {
            return;
        };
        let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) else {
            tracing::warn!(owner = %identity_id, label, "enqueue for non-resident identity; dropping");
            return;
        };
        for entry in &entries {
            upsert_pending_contact_crypto(
                managed.dashpay_pending_contact_crypto_mut(),
                entry.clone(),
            );
        }
        let changeset = PlatformWalletChangeSet {
            pending_contact_crypto_added: entries,
            ..Default::default()
        };
        if let Err(e) = self.persister.store(changeset) {
            tracing::warn!(
                owner = %identity_id, label, error = %e,
                "failed to persist pending contact-crypto enqueue; will re-enqueue next sweep"
            );
        }
    }

    pub(super) async fn enqueue_pending_auto_accepts(&self, identity_id: &Identifier) {
        let to_enqueue: Vec<Identifier> = {
            let wm = self.wallet_manager.read().await;
            let Some(managed) = wm
                .get_wallet_info(&self.wallet_id)
                .and_then(|info| info.identity_manager.managed_identity(identity_id))
            else {
                return;
            };
            let mut already = managed
                .dashpay()
                .pending_contact_crypto
                .iter()
                .filter(|e| matches!(e.op, PendingContactCryptoOp::AutoAccept))
                .count();
            let mut picked = Vec::new();
            for (sender, request) in managed.dashpay().incoming_contact_requests() {
                if already >= MAX_AUTO_ACCEPT_QUEUED_PER_OWNER {
                    tracing::warn!(
                        owner = %identity_id,
                        "auto-accept enqueue cap reached; leaving further requests manually acceptable"
                    );
                    break;
                }
                if managed.should_enqueue_auto_accept(sender, request) {
                    picked.push(*sender);
                    already += 1;
                }
            }
            picked
        };
        if to_enqueue.is_empty() {
            return;
        }
        let enqueued_at_ms = now_ms();
        let entries = to_enqueue
            .into_iter()
            .map(|sender| PendingContactCrypto {
                owner_identity_id: *identity_id,
                contact_id: sender,
                op: PendingContactCryptoOp::AutoAccept,
                enqueued_at_ms,
            })
            .collect();
        self.persist_pending_crypto_entries(identity_id, entries, "auto-accept")
            .await;
    }

    pub(in crate::wallet::identity::network) fn collect_account_build_candidates(
        info: &PlatformWalletInfo,
        identity_id: &Identifier,
    ) -> Vec<AccountBuildCandidate> {
        let Some(managed) = info.identity_manager.managed_identity(identity_id) else {
            return Vec::new();
        };
        let key_for = |contact_id: &Identifier| DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: identity_id.to_buffer(),
            friend_identity_id: contact_id.to_buffer(),
        };
        let mut out = Vec::new();
        for contact_id in managed.dashpay().sent_contact_requests().keys() {
            if !info
                .core_wallet
                .accounts
                .dashpay_receival_accounts
                .contains_key(&key_for(contact_id))
            {
                out.push(AccountBuildCandidate {
                    contact_id: *contact_id,
                    external: None,
                });
            }
        }
        for (contact_id, contact) in managed.dashpay().established_contacts() {
            let key = key_for(contact_id);
            let has_receiving = info
                .core_wallet
                .accounts
                .dashpay_receival_accounts
                .contains_key(&key);
            let has_external = info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .contains_key(&key);
            let external = if has_external || contact.payment_channel_broken {
                None
            } else {
                let incoming = &contact.incoming_request;
                Some(ExternalAccountBuild {
                    encrypted_public_key: incoming.encrypted_public_key.clone(),
                    our_decryption_key_index: incoming.recipient_key_index,
                    contact_encryption_key_index: incoming.sender_key_index,
                })
            };
            if !has_receiving || external.is_some() {
                out.push(AccountBuildCandidate {
                    contact_id: *contact_id,
                    external,
                });
            }
        }
        out
    }

    pub(in crate::wallet::identity::network) async fn build_contact_accounts(
        &self,
        identity_id: &Identifier,
        candidate: AccountBuildCandidate,
    ) {
        let is_ours = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .and_then(|info| info.identity_manager.managed_identity(identity_id))
                .is_some_and(|managed| managed.identity_index.is_some())
        };
        if !is_ours {
            tracing::info!(
                identity = %identity_id,
                contact = %candidate.contact_id,
                "Skipping DashPay account build for unmanaged/out-of-wallet identity"
            );
            return;
        }
        self.enqueue_deferred_contact_crypto(identity_id, &candidate)
            .await;
        tracing::info!(
            identity = %identity_id,
            contact = %candidate.contact_id,
            "Deferred DashPay account build: enqueued for the signer-backed drain"
        );
    }

    pub(super) async fn enqueue_deferred_contact_crypto(
        &self,
        identity_id: &Identifier,
        candidate: &AccountBuildCandidate,
    ) {
        let enqueued_at_ms = now_ms();
        let mut entries = vec![PendingContactCrypto {
            owner_identity_id: *identity_id,
            contact_id: candidate.contact_id,
            op: PendingContactCryptoOp::RegisterReceiving,
            enqueued_at_ms,
        }];
        if let Some(external) = &candidate.external {
            entries.push(PendingContactCrypto {
                owner_identity_id: *identity_id,
                contact_id: candidate.contact_id,
                op: PendingContactCryptoOp::RegisterExternal {
                    encrypted_public_key: external.encrypted_public_key.clone(),
                    our_decryption_key_index: external.our_decryption_key_index,
                    contact_encryption_key_index: external.contact_encryption_key_index,
                },
                enqueued_at_ms,
            });
        }
        self.persist_pending_crypto_entries(identity_id, entries, "deferred contact-crypto")
            .await;
    }

    /// Fetch sent contact requests for `identity_id` ordered by creation time.
    pub async fn sent_contact_requests(
        &self,
        identity_id: &Identifier,
    ) -> Result<Vec<ContactRequest>, PlatformWalletError> {
        let sent_docs = self
            .sdk
            .fetch_sent_contact_requests(*identity_id, None)
            .await
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch sent contact requests: {e}"
                ))
            })?;
        let mut requests: Vec<ContactRequest> = sent_docs
            .values()
            .filter_map(|maybe_doc| maybe_doc.as_ref())
            .filter_map(Self::parse_own_sent_contact_request_doc)
            .collect();
        requests.sort_by_key(|r| r.created_at);
        Ok(requests)
    }

    /// Ignore a contact sender (per-sender local mute; propagates store errors).
    pub async fn ignore_contact_sender(
        &self,
        identity_id: &Identifier,
        contact_identity_id: &Identifier,
    ) -> Result<(), PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?
            .identity_manager
            .managed_identity_mut(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        let cs = managed.ignore_sender(contact_identity_id);
        self.persister
            .store(cs.into())
            .map_err(|e| PlatformWalletError::Persistence(format!("ignore not persisted: {e}")))?;
        tracing::info!(
            identity = %identity_id,
            ignored_sender = %contact_identity_id,
            "Contact sender ignored (local-only)"
        );
        Ok(())
    }

    /// Un-ignore a contact sender, rewinding the receive cursor and persisting.
    pub async fn unignore_contact_sender(
        &self,
        identity_id: &Identifier,
        contact_identity_id: &Identifier,
    ) -> Result<(), PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?
            .identity_manager
            .managed_identity_mut(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        let mut cs = managed.unignore_sender(contact_identity_id);
        if <ContactChangeSet as Merge>::is_empty(&cs) {
            return Ok(());
        }
        if self.persister.persists_private_contact_scan_state() {
            cs.private_contact_requests_positions.insert(
                *identity_id,
                with_journaled_marker(
                    &self.persister,
                    *identity_id,
                    managed.private_contact_requests_position_record(),
                ),
            );
        }
        self.persister.store(cs.into()).map_err(|e| {
            PlatformWalletError::Persistence(format!("un-ignore not persisted: {e}"))
        })?;
        tracing::info!(
            identity = %identity_id,
            unignored_sender = %contact_identity_id,
            "Contact sender un-ignored (cursor rewound)"
        );
        Ok(())
    }
}
