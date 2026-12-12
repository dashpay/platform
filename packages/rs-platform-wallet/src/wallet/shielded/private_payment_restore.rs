//! Restoration of unconfirmed private contact request payments from the
//! shielded store's durable private payment journal.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use dash_sdk::platform::dashpay::PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME;
use dashcore::Network;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contracts::SystemDataContract;
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::accessors::PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use key_wallet_manager::WalletManager;
use sha2::{Digest, Sha256};
use tokio::sync::RwLock;

use super::operations::discharge_read_back_private_payments;
use super::store::{
    PendingRedrive, PrivateContactPayment, PrivatePaymentEntry, PrivatePaymentRecord,
};
use super::{FileBackedShieldedStore, NetworkShieldedCoordinator, ShieldedStore};
use crate::error::PlatformWalletError;
use crate::util::lock_unpoisoned;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::network::{
    dashpay_contract, restore_journaled_private_payments, JournaledPrivatePayment,
};
use crate::wallet::persister::{PrivatePaymentRestoreRetry, WalletPersister};
use crate::wallet::platform_wallet::{PlatformWallet, PlatformWalletInfo, WalletId};
use crate::ContactCryptoProvider;

/// Extract commitments and entry hashes for a legacy private contact request
/// payment redrive record.
fn associated_payment_commitments(
    redrive: &PendingRedrive,
    dashpay_id: Identifier,
) -> Result<Vec<PrivatePaymentEntry>, PlatformWalletError> {
    let corrupted = |reason: String| PlatformWalletError::ShieldedRecoveryCorrupted {
        account_index: None,
        reason,
    };
    let transition = match StateTransition::deserialize_from_bytes_trusted(&redrive.st_bytes) {
        Ok(StateTransition::PrivateDocumentCreateFromShieldedPool(transition)) => transition,
        Ok(_) => {
            return Err(corrupted(
                "a saved private contact request payment's transition is not a private \
                 document create"
                    .to_string(),
            ))
        }
        Err(error) => {
            return Err(corrupted(format!(
                "a saved private contact request payment's transition does not decode: {error}"
            )))
        }
    };
    if transition.data_contract_id() != dashpay_id
        || transition.document_type_name() != PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME
    {
        return Err(corrupted(format!(
            "a saved private contact request payment appends to {} {}, not DashPay's \
             {PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME}",
            transition.data_contract_id(),
            transition.document_type_name()
        )));
    }
    if transition.entries().is_empty() {
        return Err(corrupted(
            "a saved private contact request payment carries no entry".to_string(),
        ));
    }
    transition
        .entries()
        .iter()
        .map(|entry| {
            let commitment = entry
                .as_slice()
                .get(..32)
                .and_then(|c| <[u8; 32]>::try_from(c).ok())
                .ok_or_else(|| {
                    corrupted(
                        "a saved private contact request payment's entry is shorter than its \
                         commitment"
                            .to_string(),
                    )
                })?;
            Ok(PrivatePaymentEntry {
                commitment,
                entry_hash: Sha256::digest(entry.as_slice()).into(),
            })
        })
        .collect()
}

/// Owned handles for restoring a wallet's private contact request payments
/// (supporting deferred background tasks when the shielded store is busy).
pub(crate) struct PrivatePaymentRestore {
    pub(crate) coordinator: Arc<NetworkShieldedCoordinator>,
    pub(crate) wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    pub(crate) persister: WalletPersister,
    pub(crate) generation: Arc<WalletGeneration>,
    pub(crate) restores: Arc<Mutex<PrivatePaymentRestores>>,
    pub(crate) wallet_id: WalletId,
    pub(crate) network: Network,
}

/// Releases the deferred-restore queue slot even on panic, abort, or drop before poll.
struct DeferredFinish(PrivatePaymentRestore);

impl Drop for DeferredFinish {
    fn drop(&mut self) {
        self.0.finish_deferred();
    }
}

/// Per-generation restoration state tracking which store was restored from
/// and whether a deferred restoration task is already queued.
#[derive(Default)]
pub(crate) struct PrivatePaymentRestores {
    restored_from: Weak<RwLock<FileBackedShieldedStore>>,
    restorations: u64,
    queued_for: Weak<RwLock<FileBackedShieldedStore>>,
    #[cfg(test)]
    pub(crate) queued: usize,
}

impl PrivatePaymentRestore {
    /// Restore and update the wallet's hold state. Returns `Ok(None)` when
    /// `wait` is false and the store is busy.
    async fn restore_and_release(
        &self,
        wait: bool,
    ) -> Result<Option<Vec<(Identifier, Identifier)>>, PlatformWalletError> {
        let restored = self.restore(wait).await;
        match &restored {
            Ok(Some(_)) => {
                self.persister.note_private_payment_restore(None);
                let mut restores = self.restores_lock();
                restores.restored_from = Arc::downgrade(self.coordinator.store());
                restores.restorations += 1;
                self.persister.private_payments_restored();
            }
            Ok(None) if self.restored_from_this_store() => {}
            Ok(None) => self.raise_hold().await,
            Err(error) => {
                self.persister
                    .note_private_payment_restore(Some(error.to_string()));
                self.raise_hold().await;
            }
        }
        restored
    }

    async fn raise_hold(&self) {
        let restorations = self.restores_lock().restorations;
        self.persister
            .hold_until_private_payments_restored_while(|| {
                let restores = self.restores_lock();
                let overtaken = restores.restorations != restorations
                    && restores
                        .restored_from
                        .upgrade()
                        .is_some_and(|store| Arc::ptr_eq(&store, self.coordinator.store()));
                (!overtaken).then_some(restores)
            })
            .await;
    }

    fn settled_requests_durable(&self) -> bool {
        match self.persister.flush_durably() {
            Ok(()) => true,
            Err(reason) => {
                tracing::warn!(
                    wallet_id = %hex::encode(self.wallet_id),
                    ?reason,
                    "the requests settling private payments are not known to be durable; \
                     their journal records stay for a later restoration"
                );
                false
            }
        }
    }

    fn restores_lock(&self) -> MutexGuard<'_, PrivatePaymentRestores> {
        lock_unpoisoned(&self.restores)
    }

    fn restored_from_this_store(&self) -> bool {
        self.restores_lock()
            .restored_from
            .upgrade()
            .is_some_and(|store| Arc::ptr_eq(&store, self.coordinator.store()))
    }

    fn queue_deferred(&self) -> bool {
        let mut restores = self.restores_lock();
        if restores
            .queued_for
            .upgrade()
            .is_some_and(|store| Arc::ptr_eq(&store, self.coordinator.store()))
        {
            return false;
        }
        restores.queued_for = Arc::downgrade(self.coordinator.store());
        #[cfg(test)]
        {
            restores.queued += 1;
        }
        true
    }

    fn finish_deferred(&self) {
        let mut restores = self.restores_lock();
        if restores
            .queued_for
            .upgrade()
            .is_some_and(|store| Arc::ptr_eq(&store, self.coordinator.store()))
        {
            restores.queued_for = Weak::new();
        }
    }

    async fn acquire_store(
        &self,
        wait: bool,
    ) -> Option<tokio::sync::RwLockWriteGuard<'_, FileBackedShieldedStore>> {
        if wait {
            Some(self.coordinator.store().write().await)
        } else {
            self.coordinator.store().try_write().ok()
        }
    }

    async fn restore(
        &self,
        wait: bool,
    ) -> Result<Option<Vec<(Identifier, Identifier)>>, PlatformWalletError> {
        if self.coordinator.network() != self.network {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "the shielded coordinator is for {:?}, this wallet for {:?}",
                self.coordinator.network(),
                self.network
            )));
        }
        let current = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .is_some_and(|info| Arc::ptr_eq(&info.generation, &self.generation))
        };
        if !current {
            return Err(PlatformWalletError::WalletNotFound(hex::encode(
                self.wallet_id,
            )));
        }
        let dashpay_id = SystemDataContract::Dashpay.id();
        self.persister
            .note_read_back_once_durable(std::iter::empty());
        let (payments, journal_authoritative) = {
            let Some(mut store) = self.acquire_store(wait).await else {
                return Ok(None);
            };
            read_private_payment_journal(&mut *store, &self.persister, self.wallet_id, dashpay_id)?
        };
        let (restored, settled) = restore_journaled_private_payments(
            &self.wallet_manager,
            &self.generation,
            &self.persister,
            self.wallet_id,
            &payments,
            journal_authoritative,
        )
        .await?;
        let settled: Vec<[u8; 32]> = settled
            .into_iter()
            .filter(|commitment| !self.persister.read_back_awaiting_flush(commitment))
            .collect();
        if !settled.is_empty() && self.settled_requests_durable() {
            if let Some(mut store) = self.acquire_store(wait).await {
                let discharged: Vec<[u8; 32]> = settled
                    .into_iter()
                    .filter(|commitment| {
                        store
                            .discharge_private_payment(self.wallet_id, commitment)
                            .inspect_err(|error| {
                                tracing::warn!(
                                    wallet_id = %hex::encode(self.wallet_id),
                                    %error,
                                    "a settled private payment's journal record was not \
                                     discharged; the next restoration discharges it"
                                )
                            })
                            .is_ok()
                    })
                    .collect();
                drop(store);
                self.persister.note_discharged_private_entries(discharged);
            }
        }
        if !journal_authoritative {
            if let Some(mut store) = self.acquire_store(wait).await {
                if let Err(error) = store.open_private_payment_journal(self.wallet_id) {
                    tracing::warn!(
                        wallet_id = %hex::encode(self.wallet_id),
                        %error,
                        "the private payment journal was not opened; the next restoration opens it"
                    );
                }
            }
        }
        Ok(Some(restored))
    }
}

/// Read `wallet_id`'s private payment journal, discharging read-back notices
/// and migrating any pre-journal redrive records while the journal is still new.
pub(crate) fn read_private_payment_journal<S: ShieldedStore>(
    store: &mut S,
    persister: &WalletPersister,
    wallet_id: WalletId,
    dashpay_id: Identifier,
) -> Result<(Vec<JournaledPrivatePayment>, bool), PlatformWalletError>
where
    PlatformWalletError: From<S::Error>,
{
    discharge_read_back_private_payments(store, persister, wallet_id);
    let journal_authoritative = store.private_payment_journal_open(wallet_id)?;
    let mut records = store.private_payment_journal(wallet_id)?;
    let journaled: BTreeSet<[u8; 32]> = records.iter().map(|r| r.commitment).collect();
    let accounted: BTreeSet<[u8; 32]> = records.iter().map(|r| r.activity_id).collect();
    let corrupted =
        |account_index: u32, reason: &str| PlatformWalletError::ShieldedRecoveryCorrupted {
            account_index: Some(account_index),
            reason: reason.to_string(),
        };

    let mut unjournaled = Vec::new();
    let saved_before_the_journal = if journal_authoritative {
        Vec::new()
    } else {
        store.pending_redrives_for_wallet(wallet_id)?
    };
    for (id, redrive) in saved_before_the_journal {
        if redrive.nullifiers.is_empty() || accounted.contains(&redrive.activity_id) {
            continue;
        }
        let transition = match StateTransition::deserialize_from_bytes_trusted(&redrive.st_bytes) {
            Ok(StateTransition::PrivateDocumentCreateFromShieldedPool(transition)) => transition,
            Ok(_) => continue,
            Err(_) => {
                return Err(corrupted(
                    id.account_index,
                    "a saved spend's transition does not decode, and no private payment journal \
                     record shows it pays for no private contact request",
                ))
            }
        };
        if transition.data_contract_id() == dashpay_id
            && transition.document_type_name() == PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME
        {
            unjournaled.push((id, redrive));
        }
    }

    let associations: BTreeMap<[u8; 32], PrivateContactPayment> = if journal_authoritative {
        BTreeMap::new()
    } else {
        store
            .private_contact_redrives_for_wallet(wallet_id)?
            .into_iter()
            .map(|(redrive, payment)| (redrive.activity_id, payment))
            .collect()
    };

    let mut migrated = Vec::new();
    for (id, redrive) in unjournaled {
        let Some(payment) = associations.get(&redrive.activity_id) else {
            return Err(corrupted(
                id.account_index,
                "a private contact request payment saved before the journal kept them carries \
                 no request, so its pair cannot be restored",
            ));
        };
        for entry in associated_payment_commitments(&redrive, dashpay_id)? {
            if !journaled.contains(&entry.commitment) {
                migrated.push(PrivatePaymentRecord {
                    account_index: id.account_index,
                    activity_id: redrive.activity_id,
                    anchor: redrive.anchor,
                    anchor_height: redrive.anchor_height,
                    commitment: entry.commitment,
                    payment: *payment,
                    nullifiers: redrive.nullifiers.clone(),
                    entry_hash: Some(entry.entry_hash),
                    store_position: None,
                });
            }
        }
    }
    if !migrated.is_empty() {
        store.journal_private_payments(wallet_id, &migrated)?;
        records.extend(migrated);
    }

    Ok((
        records
            .into_iter()
            .map(|r| {
                (
                    Identifier::from(r.payment.sender),
                    Identifier::from(r.payment.recipient),
                    r.payment.account_reference,
                    r.commitment,
                    r.store_position,
                )
            })
            .collect(),
        journal_authoritative,
    ))
}

/// Extract DashPay `privateContactRequest` entries from pending redrives.
pub(crate) fn private_contact_request_redrive_entries<'a>(
    redrives: impl IntoIterator<Item = &'a PendingRedrive>,
    dashpay_id: Identifier,
) -> Vec<BinaryData> {
    redrives
        .into_iter()
        .filter_map(|redrive| {
            match StateTransition::deserialize_from_bytes_trusted(&redrive.st_bytes) {
                Ok(StateTransition::PrivateDocumentCreateFromShieldedPool(transition))
                    if transition.data_contract_id() == dashpay_id
                        && transition.document_type_name()
                            == PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME =>
                {
                    Some(transition.entries().to_vec())
                }
                _ => None,
            }
        })
        .flatten()
        .collect()
}

impl PlatformWallet {
    /// Restore this wallet's private contact request payments immediately, or
    /// queue one deferred task if the shielded store is busy.
    pub(crate) async fn restore_private_payments_or_defer(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let restore = self.private_payment_restore(coordinator);
        match restore.restore_and_release(false).await {
            Ok(Some(_)) => None,
            Ok(None) => {
                if restore.restored_from_this_store() || !restore.queue_deferred() {
                    return None;
                }
                tracing::debug!(
                    wallet_id = %hex::encode(self.wallet_id),
                    "the shielded store is busy; private contact request payments are \
                     restored once it frees"
                );
                let restore = DeferredFinish(restore);
                Some(tokio::spawn(async move {
                    if let Err(error) = restore.0.restore_and_release(true).await {
                        tracing::warn!(
                            wallet_id = %hex::encode(restore.0.wallet_id),
                            %error,
                            "private contact request payments not restored; the wallet's \
                             contact requests stay held"
                        );
                    }
                }))
            }
            Err(error) => {
                tracing::warn!(
                    wallet_id = %hex::encode(self.wallet_id),
                    %error,
                    "private contact request payments not restored at bind; the wallet's \
                     contact requests stay held until a restoration succeeds"
                );
                None
            }
        }
    }

    /// Restore pending DashPay private contact requests from unconfirmed redrives
    /// by opening them with `crypto`.
    pub async fn restore_pending_private_contact_requests<C>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        crypto: &C,
    ) -> Result<Vec<(Identifier, Identifier)>, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        let entries = self
            .unconfirmed_private_contact_requests(coordinator)
            .await?;
        self.identity
            .dashpay()
            .restore_pending_private_contact_requests(&entries, crypto)
            .await
    }

    /// Restore private contact request payment reservations from the shielded
    /// store's private payment journal and release load-time holds.
    pub async fn restore_private_contact_payments(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Result<Vec<(Identifier, Identifier)>, PlatformWalletError> {
        self.private_payment_restore(coordinator)
            .restore_and_release(true)
            .await
            .map(Option::unwrap_or_default)
    }

    fn private_payment_restore(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> PrivatePaymentRestore {
        let retry: PrivatePaymentRestoreRetry = {
            let coordinator = Arc::downgrade(coordinator);
            let wallet_manager = Arc::clone(&self.wallet_manager);
            let generation = Arc::clone(&self.generation);
            let restores = Arc::clone(&self.shielded.private_payment_restores);
            let (wallet_id, network) = (self.wallet_id, self.sdk.network);
            Arc::new(move |persister: WalletPersister| {
                let restore = coordinator
                    .upgrade()
                    .map(|coordinator| PrivatePaymentRestore {
                        coordinator,
                        wallet_manager: Arc::clone(&wallet_manager),
                        persister,
                        generation: Arc::clone(&generation),
                        restores: Arc::clone(&restores),
                        wallet_id,
                        network,
                    });
                Box::pin(async move {
                    let Some(restore) = restore else {
                        return;
                    };
                    if let Err(error) = restore.restore_and_release(false).await {
                        tracing::warn!(
                            wallet_id = %hex::encode(wallet_id),
                            %error,
                            "private contact request payments not restored before a send; \
                             the wallet's contact requests stay held"
                        );
                    }
                })
            })
        };
        self.persister.set_private_payment_restore_retry(retry);
        PrivatePaymentRestore {
            coordinator: Arc::clone(coordinator),
            wallet_manager: Arc::clone(&self.wallet_manager),
            persister: self.persister.clone(),
            generation: Arc::clone(&self.generation),
            restores: Arc::clone(&self.shielded.private_payment_restores),
            wallet_id: self.wallet_id,
            network: self.sdk.network,
        }
    }

    async fn unconfirmed_private_contact_requests(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Result<Vec<BinaryData>, PlatformWalletError> {
        let dashpay_id = dashpay_contract()?.id();
        let store = coordinator.store().read().await;
        let redrives = store
            .pending_redrives_for_wallet(self.wallet_id)
            .map_err(PlatformWalletError::from)?;
        Ok(private_contact_request_redrive_entries(
            redrives.iter().map(|(_, redrive)| redrive),
            dashpay_id,
        ))
    }
}

#[cfg(test)]
mod redrive_tests {
    use dpp::serialization::PlatformSerializable;
    use dpp::shielded::SerializedAction;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::methods::PrivateDocumentCreateFromShieldedPoolTransitionMethodsV0;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
    use dpp::version::PlatformVersion;

    use super::*;
    use crate::wallet::shielded::test_kit::redrive as mk_redrive;

    fn doc_create(contract: Identifier, doc_type: &str, entries: Vec<BinaryData>) -> Vec<u8> {
        let action = SerializedAction {
            nullifier: [1; 32],
            rk: [2; 32],
            cmx: [3; 32],
            encrypted_note: vec![4; 216],
            cv_net: [5; 32],
            spend_auth_sig: [6; 64],
        };
        PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle(
            contract,
            doc_type.to_string(),
            entries,
            vec![action.clone(), action],
            0,
            [7; 32],
            vec![8; 64],
            [9; 64],
            PlatformVersion::latest(),
        )
        .expect("type 29 transition")
        .serialize_to_bytes()
        .expect("serializes")
    }

    #[test]
    fn should_load_the_bundled_dashpay_contract_under_its_published_id() {
        assert_eq!(
            dashpay_contract().expect("bundled DashPay").id(),
            SystemDataContract::Dashpay.id()
        );
    }

    #[test]
    fn should_read_dashpays_private_contact_requests_from_unconfirmed_spends() {
        let dashpay_id = dashpay_contract().expect("bundled DashPay").id();
        let entry = |b: u8| BinaryData::new(vec![b; 589]);
        let rd = |bytes: Vec<u8>| mk_redrive([1; 32], [7; 32], vec![[1; 32]], bytes);
        let redrives = [
            rd(doc_create(
                dashpay_id,
                PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                vec![entry(1), entry(2)],
            )),
            rd(doc_create(
                Identifier::new([4; 32]),
                PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                vec![entry(3)],
            )),
            rd(doc_create(dashpay_id, "privateNote", vec![entry(4)])),
            rd(vec![0xFF; 16]),
            rd(doc_create(
                dashpay_id,
                PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                vec![entry(5)],
            )),
        ];
        assert_eq!(
            private_contact_request_redrive_entries(&redrives, dashpay_id),
            vec![entry(1), entry(2), entry(5)]
        );
        assert!(
            private_contact_request_redrive_entries(&[] as &[PendingRedrive], dashpay_id)
                .is_empty()
        );
    }
}

#[cfg(test)]
mod payment_tests {
    use std::path::Path;
    use std::task::Poll;
    use std::time::Duration;

    use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
    use dash_sdk::Sdk;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use tokio::time::{sleep, timeout, Instant};

    use super::*;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::wallet::shielded::test_kit::{
        mock_testnet_sdk, note, open_file_store, NoopEventHandler, UnreachableProver, TEST_SEED,
    };
    use crate::wallet::shielded::viewing_key_bind_tests::CapturingPersistence;
    use crate::wallet::shielded::{OrchardKeySet, SubwalletId};
    use crate::{PaymentStarted, PlatformWalletManager};

    const REACHED: Duration = Duration::from_secs(5);
    const PAYMENTS: [PoolPayment; 2] = [
        PoolPayment::PrivateContactRequest,
        PoolPayment::TokenPurchase,
    ];

    #[derive(Clone, Copy, Debug)]
    enum PoolPayment {
        PrivateContactRequest,
        TokenPurchase,
    }

    fn coordinator_on(dir: &Path, network: Network) -> Arc<NetworkShieldedCoordinator> {
        Arc::new(NetworkShieldedCoordinator::new(
            Arc::new(Sdk::new_mock()),
            network,
            dir.join("tree.sqlite"),
            open_file_store(dir),
        ))
    }

    async fn add_wallet(mgr: &PlatformWalletManager<NoPlatformPersistence>) -> Arc<PlatformWallet> {
        mgr.create_wallet_from_seed_bytes(
            Network::Testnet,
            &TEST_SEED,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("wallet")
    }

    async fn manager_with_wallet() -> (
        Arc<PlatformWalletManager<NoPlatformPersistence>>,
        Arc<PlatformWallet>,
    ) {
        let mgr = Arc::new(PlatformWalletManager::new(
            Arc::new(Sdk::new_mock()),
            Arc::new(NoPlatformPersistence),
            Arc::new(NoopEventHandler),
        ));
        let w = add_wallet(&mgr).await;
        (mgr, w)
    }

    async fn manager_with_bound_wallet(
        dir: &Path,
    ) -> (
        Arc<PlatformWalletManager<CapturingPersistence>>,
        Arc<PlatformWallet>,
        Arc<NetworkShieldedCoordinator>,
    ) {
        let mgr = Arc::new(PlatformWalletManager::new(
            Arc::new(mock_testnet_sdk()),
            Arc::new(CapturingPersistence::default()),
            Arc::new(NoopEventHandler),
        ));
        mgr.configure_shielded(dir.join("tree.sqlite"))
            .await
            .expect("configured");
        let coord = mgr.shielded_coordinator().await.expect("coordinator");
        let w = mgr
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &TEST_SEED,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("wallet");
        w.bind_shielded(&TEST_SEED, &[0], &coord)
            .await
            .expect("bound");
        (mgr, w, coord)
    }

    async fn pay(
        w: &PlatformWallet,
        coord: &Arc<NetworkShieldedCoordinator>,
    ) -> Result<ResponseMetadata, PlatformWalletError> {
        let ks = OrchardKeySet::from_seed(&TEST_SEED, Network::Testnet, 0).expect("keyset");
        w.pay_private_contact_request(
            coord,
            ks,
            0,
            &Identifier::from([0xA1; 32]),
            &Identifier::from([0xB1; 32]),
            BinaryData::new(vec![1; 589]),
            PaymentStarted::default(),
            UnreachableProver,
        )
        .await
    }

    async fn pay_from_pool(
        payment: PoolPayment,
        w: &PlatformWallet,
        coord: &Arc<NetworkShieldedCoordinator>,
    ) -> Result<(), PlatformWalletError> {
        match payment {
            PoolPayment::PrivateContactRequest => pay(w, coord).await.map(|_| ()),
            PoolPayment::TokenPurchase => w
                .shielded_token_purchase_from_pool(
                    coord,
                    &TEST_SEED,
                    0,
                    &Identifier::from([0x44; 32]),
                    0,
                    10,
                    1_000,
                    UnreachableProver,
                )
                .await
                .map(|_| ()),
        }
    }

    fn assert_passed_admission(res: &Result<(), PlatformWalletError>, ctx: PoolPayment) {
        assert!(
            !matches!(
                res,
                Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                    | PlatformWalletError::ShieldedNotBound)
            ),
            "{ctx:?}: {res:?}"
        );
    }

    async fn wait_until(cond: impl Fn() -> bool, what: &str) {
        let deadline = Instant::now() + REACHED;
        while !cond() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            sleep(Duration::from_millis(5)).await;
        }
    }

    async fn removal_waits(w: &PlatformWallet) -> bool {
        timeout(Duration::from_millis(100), w.generation.teardown_guard())
            .await
            .is_err()
    }

    #[tokio::test]
    async fn should_refuse_pool_payments_from_a_wallet_no_longer_current() {
        for payment in PAYMENTS {
            let dir = tempfile::tempdir().expect("tempdir");
            let coord = coordinator_on(dir.path(), Network::Testnet);
            let (mgr, removed) = manager_with_wallet().await;
            let wid = removed.wallet_id();
            mgr.remove_wallet(&wid).await.expect("removed");
            assert!(matches!(
                pay_from_pool(payment, &removed, &coord).await,
                Err(PlatformWalletError::WalletRemovedBeforeSend(id)) if id == hex::encode(wid)
            ));
            let recreated = add_wallet(&mgr).await;
            assert_eq!(recreated.wallet_id(), wid);
            assert!(matches!(
                pay_from_pool(payment, &removed, &coord).await,
                Err(PlatformWalletError::WalletRemovedBeforeSend(_))
            ));
            assert!(matches!(
                pay_from_pool(payment, &recreated, &coord).await,
                Err(PlatformWalletError::ShieldedNotBound)
            ));
            assert!(!coord.has_admitted_operation());
        }
    }

    #[tokio::test]
    async fn should_hold_removal_and_refuse_clear_until_pool_payments_return() {
        for payment in PAYMENTS {
            let dir = tempfile::tempdir().expect("tempdir");
            let (mgr, w, coord) = manager_with_bound_wallet(dir.path()).await;
            let wid = w.wallet_id();

            let hold = match payment {
                PoolPayment::PrivateContactRequest => (Some(coord.store().write().await), None),
                PoolPayment::TokenPurchase => (None, Some(w.shielded_keys.write().await)),
            };
            let task = tokio::spawn({
                let (w, coord) = (Arc::clone(&w), Arc::clone(&coord));
                async move { pay_from_pool(payment, &w, &coord).await }
            });
            wait_until(|| coord.has_admitted_operation(), "admission").await;
            assert!(removal_waits(&w).await);
            assert!(matches!(
                timeout(REACHED, coord.clear())
                    .await
                    .expect("Clear returns"),
                Err(PlatformWalletError::ShieldedOperationInProgress)
            ));
            assert!(!task.is_finished());
            assert!(w.shielded_config_lock.try_lock().is_ok());

            let removal = tokio::spawn({
                let mgr = Arc::clone(&mgr);
                async move { mgr.remove_wallet(&wid).await.map(|_| ()) }
            });
            sleep(Duration::from_millis(100)).await;
            assert!(!removal.is_finished());
            assert!(w.core().is_current_generation().await);

            drop(hold);
            assert_passed_admission(
                &timeout(REACHED, task)
                    .await
                    .expect("returns")
                    .expect("task"),
                payment,
            );
            removal.await.expect("removal task").expect("removal ok");
            assert!(!w.core().is_current_generation().await);
            assert!(!coord.has_admitted_operation());
            coord.clear().await.expect("Clear succeeds after");
        }
    }

    #[tokio::test]
    async fn should_not_hold_removal_behind_restoration_store_wait_and_manage_deferred_queue() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (_mgr, w) = manager_with_wallet().await;
        let coord = coordinator_on(dir.path(), w.sdk.network);
        let queued = || lock_unpoisoned(&w.shielded.private_payment_restores).queued;

        // Restoration waiting on store does not block wallet removal.
        let store = coord.store().write().await;
        let restore = tokio::spawn({
            let (w, coord) = (Arc::clone(&w), Arc::clone(&coord));
            async move { w.restore_private_contact_payments(&coord).await }
        });
        sleep(Duration::from_millis(80)).await;
        assert!(!restore.is_finished());
        assert!(
            timeout(Duration::from_millis(200), w.generation.teardown_guard())
                .await
                .is_ok()
        );
        drop(store);
        restore.await.expect("task").expect("ok");

        // Deferred task abort frees the queue; coalescing keeps a restored wallet available.
        let dir2 = tempfile::tempdir().expect("tempdir2");
        let (_mgr2, w2) = manager_with_wallet().await;
        let coord2 = coordinator_on(dir2.path(), w2.sdk.network);
        let queued2 = || lock_unpoisoned(&w2.shielded.private_payment_restores).queued;
        let store = coord2.store().write().await;
        let task = w2
            .restore_private_payments_or_defer(&coord2)
            .await
            .expect("queued");
        assert!(w2
            .restore_private_payments_or_defer(&coord2)
            .await
            .is_none());
        task.abort();
        assert!(task.await.is_err_and(|e| e.is_cancelled()));
        assert!(w2
            .restore_private_payments_or_defer(&coord2)
            .await
            .is_some());
        assert_eq!(queued2(), 2);
        assert!(w2.private_payments_held().await);
        drop(store);
        for _ in 0..100 {
            if !w2.private_payments_held().await {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
        assert!(!w2.private_payments_held().await);
        let store = coord2.store().write().await;
        assert!(w2
            .restore_private_payments_or_defer(&coord2)
            .await
            .is_none());
        assert!(!w2.private_payments_held().await);
        assert_eq!(queued2(), 2);
        assert_eq!(queued(), 0);
        drop(store);
    }

    #[tokio::test]
    async fn should_not_raise_the_hold_over_a_restoration_that_succeeded_meanwhile() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (_mgr, w) = manager_with_wallet().await;
        let coord = coordinator_on(dir.path(), w.sdk.network);
        w.persister.private_payments_restored();

        let dispatching = w.persister.held_request_dispatch().await;
        let store = coord.store().write().await;
        let mut busy = Box::pin(w.restore_private_payments_or_defer(&coord));
        assert!(timeout(Duration::from_millis(100), &mut busy)
            .await
            .is_err());
        drop(store);

        w.restore_private_contact_payments(&coord)
            .await
            .expect("restored meanwhile");
        drop(dispatching);
        assert!(busy.await.is_none());
        assert!(!w.persister.private_payments_unrestored());
        assert!(!w.private_payments_held().await);
    }

    #[tokio::test]
    async fn should_refuse_a_clear_while_a_private_contact_request_payment_holds_a_reserved_note() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (_mgr, w, coord) = manager_with_bound_wallet(dir.path()).await;
        let id = SubwalletId::new(w.wallet_id(), 0);
        let n = note(0, 1_000_000_000_000, 0x5D);
        coord.store().write().await.save_note(id, &n).expect("note");

        let mut held = coord.store().write().await;
        let mut payment = Box::pin(pay(&w, &coord));
        assert!(futures::poll!(&mut payment).is_pending());
        for step in 0..=16 {
            if held.get_unspent_notes(id).expect("notes").is_empty() {
                break;
            }
            assert!(step < 16, "never reserved note");
            let mut next = Box::pin(coord.store().write());
            assert!(futures::poll!(&mut next).is_pending());
            drop(held);
            if let Poll::Ready(paid) = futures::poll!(&mut payment) {
                panic!("returned before reserving note: {paid:?}");
            }
            held = timeout(REACHED, next).await.expect("store");
        }

        assert!(coord.has_admitted_operation());
        assert!(matches!(
            timeout(REACHED, coord.clear())
                .await
                .expect("Clear returns"),
            Err(PlatformWalletError::ShieldedOperationInProgress)
        ));
        assert!(removal_waits(&w).await);
        assert!(held.get_unspent_notes(id).expect("notes").is_empty());

        drop(held);
        assert!(timeout(REACHED, payment).await.expect("returns").is_err());
        let nfs: Vec<_> = coord
            .store()
            .read()
            .await
            .get_unspent_notes(id)
            .expect("notes")
            .iter()
            .map(|x| x.nullifier)
            .collect();
        assert_eq!(nfs, vec![n.nullifier]);
        assert!(!coord.has_admitted_operation());
        coord.clear().await.expect("Clear succeeds after");
    }

    #[tokio::test]
    async fn should_refuse_pool_payments_after_clear_and_bypass_bind_behind_funding() {
        for payment in PAYMENTS {
            // Refused after Clear until bound again.
            let dir = tempfile::tempdir().expect("tempdir");
            let (mgr, w, coord) = manager_with_bound_wallet(dir.path()).await;
            let wid = w.wallet_id();
            coord.clear().await.expect("cleared");
            assert!(w.is_shielded_bound().await);
            assert!(matches!(
                pay_from_pool(payment, &w, &coord).await,
                Err(PlatformWalletError::ShieldedNotBound)
            ));
            assert!(!coord.has_admitted_operation());
            w.bind_shielded(&TEST_SEED, &[0], &coord)
                .await
                .expect("bound again");
            assert_passed_admission(&pay_from_pool(payment, &w, &coord).await, payment);

            // Does not wait for a bind queued behind a funding holding shield_guard.
            let funding = w.shield_guard.lock().await;
            let bind = tokio::spawn({
                let (w, coord) = (Arc::clone(&w), Arc::clone(&coord));
                async move { w.bind_shielded(&TEST_SEED, &[0], &coord).await }
            });
            wait_until(
                || w.shielded_config_lock.try_lock().is_err(),
                "bind config lock",
            )
            .await;
            let res = timeout(REACHED, pay_from_pool(payment, &w, &coord))
                .await
                .expect("does not wait for bind");
            assert_passed_admission(&res, payment);
            assert!(!bind.is_finished());
            assert!(w.shielded_config_lock.try_lock().is_err());

            let mut removal = Box::pin(mgr.remove_wallet(&wid));
            assert!(futures::poll!(&mut removal).is_pending());
            drop(funding);
            timeout(REACHED, bind)
                .await
                .expect("bind")
                .expect("task")
                .expect("ok");
            timeout(REACHED, removal)
                .await
                .expect("removal")
                .expect("ok");
            assert!(!coord.registered_wallets().await.contains(&wid));
            assert!(!coord.has_admitted_operation());
        }
    }
}
