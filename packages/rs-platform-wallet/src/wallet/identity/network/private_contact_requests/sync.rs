//! Private contact request store scanning, readiness/coverage checks,
//! discharge release, and reservation restoration.

use std::collections::{BTreeMap, BTreeSet};

use dash_sdk::error::StaleNodeError;
use dash_sdk::platform::dashpay::{
    private_contact_request_identities, private_contact_requests_from_scan, PrivateContactRequest,
    PrivateContactRequestScan, ProvedIdentity, PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
};
use dash_sdk::platform::private_document_entries::{PrivateDocumentEntries, PrivateDocumentEntry};
use dash_sdk::platform::private_document_scan::{
    PrivateDocumentPageHeights, MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES,
};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::decode_private_document_payload;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::Purpose;
use dpp::identity::KeyID;
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use futures::StreamExt;
use key_wallet::bip32::KeyDerivationType;
use secp256k1::PublicKey;

#[cfg(all(test, feature = "shielded"))]
use super::restore_journaled_private_payments;
use super::{
    identity_public_key, private_marker_stale, private_request_record,
    reserve_unresolved_private_payments, scanning_key, scans_private_store,
    shielded_address_changeset, store_private_payment_marker, store_private_position,
    JournaledPrivatePayment, PrivateContactReadiness, PrivateContactSyncReport,
};
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::contact_requests::{
    ingest_received_requests, ingest_sent_requests, newest_received_per_sender,
    newest_sent_per_recipient, predates, tear_down_stale_external_accounts, ContactCryptoProvider,
};
use crate::wallet::identity::network::loading::FoldStoreFailure;
use crate::wallet::identity::network::private_documents::PrivateDocumentKeyPaths;
use crate::wallet::identity::network::{dashpay_contract, DashPayView, IdentityWallet};
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::ManagedIdentity;

const PRIVATE_STORE_READ_PAGES: usize = 16 * MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;
const PRIVATE_SCAN_BATCH_PAGES: usize = MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;
const PRIVATE_STORE_READ_PASSES: usize = 4;
const PRIVATE_KEY_COVERAGE_ATTEMPTS: usize = 3;

enum PrivateStoreCoverage {
    Covered,
    Unread,
    IdentityBelow {
        identity_height: u64,
        store_height: u64,
    },
}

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
        if !self.keys_current(managed)
            || managed.dashpay().private_contact_requests_position() != self.position
        {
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

/// Decoded page records ready for wallet-locked ingest.
struct PageRecords {
    entries: Vec<(Identifier, ContactRequest, bool, Option<[u8; 43]>)>,
    sent_commitments: Vec<([u8; 32], ContactRequest)>,
    held: BTreeSet<Identifier>,
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    async fn read_private_store_to_end<C>(
        &self,
        identity_id: &Identifier,
        crypto: &C,
    ) -> Result<bool, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        self.reconcile_private_scan_keys().await?;
        let (identities, _) = self.private_scan_identities().await?;
        if !identities.iter().any(|id| id.identity_id == *identity_id) {
            return Ok(false);
        }
        let mut position = identities
            .iter()
            .map(|id| id.position)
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

    /// Read the private store to its end and prove the read covers `identity_id`'s
    /// current Platform keys.
    pub(super) async fn read_private_store_and_keys<C>(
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

    /// Read the private store before a public send or acceptance; treats a
    /// verified pre-v15 network as having no private store.
    pub(in crate::wallet::identity::network) async fn read_private_store_before_deciding<C>(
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

    /// Rewind the private read position for any identity whose scanning keys changed.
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
            if let Some(position) = info
                .identity_manager
                .managed_identity_mut(&identity_id)
                .and_then(|m| m.reconcile_private_scan_keys())
            {
                if persists_scan_state {
                    store_private_position(&self.persister, identity_id, position);
                }
            }
        }
        Ok(())
    }

    /// Whether `identity_id` still waits for private payments to be restored,
    /// retrying a deferred/failed restoration once when `shielded` is enabled.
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

    /// Whether `identity_id` was loaded with an unrestored private payment marker.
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

    /// Readiness summary for `identity_id` after applying any pending discharges.
    pub async fn private_contact_readiness(
        &self,
        identity_id: &Identifier,
    ) -> Result<PrivateContactReadiness, PlatformWalletError> {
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

    /// Whether `(sender, recipient)` is currently held by a pending private
    /// reservation or journaled private payment.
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

    /// Whether any resident identity still carries an unrestored private-payment flag.
    pub(crate) async fn any_private_payments_unrestored(&self) -> bool {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id).is_some_and(|info| {
            info.identity_manager
                .all_identities()
                .iter()
                .filter_map(|id| info.identity_manager.managed_identity(&id.id()))
                .any(|m| m.dashpay().private_payments_unrestored())
        })
    }

    /// Release pending private requests whose journal records were discharged.
    pub(crate) async fn release_discharged_private_requests(
        &self,
    ) -> Result<(), PlatformWalletError> {
        #[cfg(feature = "shielded")]
        self.persister.note_read_back_once_durable([]);
        if !self.persister.has_unreleased_discharged_private_entries() {
            return Ok(());
        }
        let mut wm = self.wallet_manager.write().await;
        let info = self.current_wallet_info_mut(&mut wm)?;
        let discharged = self.persister.take_unreleased_discharged_private_entries();
        let identity_ids: Vec<Identifier> = info
            .identity_manager
            .all_identities()
            .iter()
            .map(|id| id.id())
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

    async fn fetch_stale_recipients(
        &self,
        sent: &[dash_sdk::platform::dashpay::SentPrivateContactRequest],
        recipients: &mut BTreeMap<Identifier, ProvedIdentity>,
    ) -> BTreeSet<Identifier> {
        let mut stale: BTreeMap<Identifier, u64> = BTreeMap::new();
        for s in sent {
            let h = stale.entry(s.recipient_id).or_default();
            *h = (*h).max(s.block_height);
        }
        stale.retain(|id, h| recipients.get(id).is_none_or(|p| p.proved_at_height < *h));

        let mut unreadable = BTreeSet::new();
        for (recipient_id, height) in stale {
            match self
                .sdk
                .fetch_private_contact_request_identities(&BTreeMap::from([(recipient_id, height)]))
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
                    unreadable.insert(recipient_id);
                }
            }
        }
        unreadable
    }

    async fn build_page_records<C: ContactCryptoProvider + Sync>(
        &self,
        read: &PrivateContactRequestScan,
        proved_identities: &BTreeMap<Identifier, ProvedIdentity>,
        recipients: &BTreeMap<Identifier, ProvedIdentity>,
        unreadable_recipients: &BTreeSet<Identifier>,
        identity_indexes: &BTreeMap<Identifier, u32>,
        crypto: &C,
    ) -> Result<PageRecords, PlatformWalletError> {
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
        let held: BTreeSet<Identifier> = read
            .sent
            .iter()
            .filter(|s| unreadable_recipients.contains(&s.recipient_id))
            .map(|s| s.sender_id)
            .collect();

        let mut entries = Vec::new();
        let mut sent_commitments = Vec::new();
        for received in &read.received {
            let Some(sender) = proved_identities
                .get(&received.sender_id)
                .and_then(|p| p.identity.as_ref())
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
            entries.push((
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
            let recipient_key_id = recipients
                .get(&sent.recipient_id)
                .and_then(|p| p.identity.as_ref())
                .and_then(|recipient| {
                    recipient
                        .public_keys()
                        .iter()
                        .find(|(_, key)| {
                            scanning_key(key)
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
            entries.push((sent.sender_id, record, false, None));
        }
        Ok(PageRecords {
            entries,
            sent_commitments,
            held,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn ingest_page_for_identity(
        &self,
        identity: &mut ScannedIdentity,
        managed: &mut ManagedIdentity,
        page_records: &PageRecords,
        next_position: u64,
        heights: PrivateDocumentPageHeights,
        reaches_end: bool,
        persists_scan_state: bool,
        report: &mut PrivateContactSyncReport,
    ) -> Vec<Identifier> {
        let identity_id = identity.identity_id;
        if page_records.held.contains(&identity_id) && !identity.failed {
            identity.failed = true;
            report.unpersisted_identities.push(identity_id);
        }
        let mut received = Vec::new();
        let mut addresses = Vec::new();
        let mut sent = Vec::new();
        for (owner, record, is_received, shielded_address) in &page_records.entries {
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
            let cs = shielded_address_changeset(managed, identity_id, &addresses);
            if let Err(error) = self.persister.store(cs.into()) {
                tracing::error!(
                    owner = %identity_id, %error,
                    "private contacts' shielded addresses not stored; leaving private cursor for retry"
                );
                stored = false;
            }
        }
        if stored {
            let unresolved = managed.dashpay().private_payments_unresolved();
            #[cfg(feature = "shielded")]
            let mut read_back: Vec<[u8; 32]> = Vec::new();
            for (commitment, record) in page_records
                .sent_commitments
                .iter()
                .filter(|(_, r)| r.sender_id == identity_id)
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
            identity.advance(managed, next_position);
            if !identity.failed && !identity.rewound {
                managed.note_private_store_page_read(heights.max);
            }
            let after = managed.dashpay().private_contact_requests_position();
            if persists_scan_state
                && (after != before
                    || managed.dashpay().private_payments_unresolved() != unresolved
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
                self.persister.note_read_back_once_durable(read_back);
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
        rotated
    }

    /// Scan up to `max_pages` pages of DashPay's `privateContactRequest` store
    /// from the earliest resident identity cursor and ingest all valid entries.
    pub async fn sync_private_contact_requests<C>(
        &self,
        crypto: &C,
        max_pages: usize,
    ) -> Result<PrivateContactSyncReport, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        Box::pin(async move {
            self.release_discharged_private_requests().await?;
            self.reconcile_private_scan_keys().await?;
            let (mut identities, paths) = self.private_scan_identities().await?;
            let mut report = PrivateContactSyncReport::default();
            let Some(start) = identities.iter().map(|id| id.position).min() else {
                report.complete = true;
                return Ok(report);
            };
            self.verify_seed_binds(crypto).await?;

            let identity_indexes: BTreeMap<Identifier, u32> = identities
                .iter()
                .map(|id| (id.identity_id, id.identity_index))
                .collect();
            let contract = dashpay_contract()?;
            let mut proved_identities: BTreeMap<Identifier, ProvedIdentity> = BTreeMap::new();
            let mut recipients: BTreeMap<Identifier, ProvedIdentity> = BTreeMap::new();
            report.next_position = start;
            let mut pass_total: u64 = self.persister.private_store_size_proved();
            let persists_scan_state = self.persister.persists_private_contact_scan_state();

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
                    let stale: BTreeMap<Identifier, u64> =
                        private_contact_request_identities(&scan)
                            .into_iter()
                            .filter(|(id, h)| {
                                proved_identities
                                    .get(id)
                                    .is_none_or(|p| p.proved_at_height < *h)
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

                    let unreadable = self
                        .fetch_stale_recipients(&read.sent, &mut recipients)
                        .await;
                    let page_records = self
                        .build_page_records(
                            &read,
                            &proved_identities,
                            &recipients,
                            &unreadable,
                            &identity_indexes,
                            crypto,
                        )
                        .await?;
                    for rejected in &read.rejected {
                        tracing::debug!(
                            position = rejected.position,
                            reason = ?rejected.reason,
                            "private contact request refused"
                        );
                    }
                    report.rejected.extend(read.rejected.iter().cloned());

                    let mut candidates = Vec::new();
                    {
                        let mut wm = self.wallet_manager.write().await;
                        let (wallet, info) = self.current_wallet_and_info_mut(&mut wm)?;
                        for identity in identities.iter_mut() {
                            let identity_id = identity.identity_id;
                            let Some(managed) =
                                info.identity_manager.managed_identity_mut(&identity_id)
                            else {
                                continue;
                            };
                            let rotated = self.ingest_page_for_identity(
                                identity,
                                managed,
                                &page_records,
                                read.next_position,
                                heights,
                                reaches_end,
                                persists_scan_state,
                                &mut report,
                            );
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
        })
        .await
    }

    /// Restore pending private contact request reservations from unconfirmed entries.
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

    /// Restore reservations from journaled private payment records (tests).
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

    /// Retarget `(sender, recipient)` to an unresolved journaled private payment if any.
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

    /// Retarget `(sender, recipient)` to a restored unconfirmed entry if any (tests).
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
