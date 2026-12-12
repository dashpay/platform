use super::{PlatformWallet, PlatformWalletInfo, PrivateReplyPayment, WalletId};
use crate::error::PlatformWalletError;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::network::{
    dashpay_contract, restore_journaled_private_payments, JournaledPrivatePayment,
};
use crate::wallet::persister::{PrivatePaymentRestoreRetry, WalletPersister};
use crate::wallet::shielded::operations::{
    discharge_read_back_private_payments, private_document_create_from_pool_with_metadata,
    PrivateDocumentPurpose,
};
use crate::wallet::shielded::store::{
    PendingRedrive, PrivateContactPayment, PrivatePaymentEntry, PrivatePaymentRecord,
};
use crate::wallet::shielded::{
    FileBackedShieldedStore, NetworkShieldedCoordinator, OrchardKeySet, ShieldedStore,
};
use crate::{
    AutoAcceptProofSource, ContactCryptoProvider, ContactRequest, EstablishedContact,
    NewPrivateDocumentEntry, PaymentStarted, PrivateDocumentEntryCreated,
};
use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::dashpay::PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contracts::SystemDataContract;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::shielded::builder::OrchardProver;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::accessors::PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use key_wallet_manager::WalletManager;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tokio::sync::RwLock;

impl PlatformWallet {
    /// Restore this wallet's private contact request payments from
    /// `coordinator`'s store at once, or, while the store is busy, on a task
    /// once it frees. It never waits for the store, which a running scan may
    /// hold for minutes while a host binds on its UI thread.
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
                    wallet_id = %hex::encode(self.wallet_id()),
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
                    wallet_id = %hex::encode(self.wallet_id()),
                    %error,
                    "private contact request payments not restored at bind; the wallet's \
                     contact requests stay held until a restoration succeeds"
                );
                None
            }
        }
    }

    /// Send a DashPay private contact request (protocol version 15) from
    /// `sender_identity_id` to `recipient_identity_id`, paying for it from
    /// `account`'s shielded notes: nothing on chain names either identity. The
    /// request carries `account_label`, `auto_accept_proof` and the shielded
    /// address the wallet derives for the contact, is signed by `signer` as the
    /// sender's transitions are, and is sealed by `crypto`, which keeps the
    /// encryption key. `seed` supplies the transient spend authority (see
    /// [`shielded_transfer_to`](Self::shielded_transfer_to)). See
    /// [`DashPayView::send_private_contact_request`](crate::DashPayView::send_private_contact_request).
    #[allow(clippy::too_many_arguments)]
    pub async fn send_private_contact_request<S, C, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
        prover: P,
    ) -> Result<ContactRequest, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        P: OrchardProver + Send + Sync,
    {
        let keyset = self.derive_spend_keyset(seed, account).await?;
        self.identity()
            .dashpay()
            .send_private_contact_request(
                sender_identity_id,
                recipient_identity_id,
                account_label,
                auto_accept_proof,
                signer,
                crypto,
                |entry, started| {
                    self.pay_private_contact_request(
                        coordinator,
                        keyset,
                        account,
                        sender_identity_id,
                        recipient_identity_id,
                        entry,
                        started,
                        prover,
                    )
                },
            )
            .await
    }

    /// Accept a DashPay contact request that came privately, replying
    /// privately and paying for the reply from `account`'s shielded notes, as
    /// [`send_private_contact_request`](Self::send_private_contact_request)
    /// pays and signing it with `signer`. The reply carries the shielded
    /// address the wallet derives for the contact. See
    /// [`DashPayView::accept_private_contact_request`](crate::DashPayView::accept_private_contact_request).
    #[allow(clippy::too_many_arguments)]
    pub async fn accept_private_contact_request<S, C, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        request: &ContactRequest,
        signer: &S,
        crypto: &C,
        prover: P,
    ) -> Result<EstablishedContact, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        P: OrchardProver + Send + Sync,
    {
        let keyset = self.derive_spend_keyset(seed, account).await?;
        self.identity()
            .dashpay()
            .accept_private_contact_request(request, signer, crypto, |entry, started| {
                self.pay_private_contact_request(
                    coordinator,
                    keyset,
                    account,
                    &request.recipient_id,
                    &request.sender_id,
                    entry,
                    started,
                    prover,
                )
            })
            .await
    }

    /// Accept a DashPay contact request replying the way it came: privately,
    /// paid from a shielded account, when it came privately and no reply
    /// exists yet, else with a `contactRequest` document signed by `signer`.
    /// `payment` gives what a private reply is paid with (the shielded
    /// coordinator, the seed for the spend authority, the account and the
    /// prover) and is called only for a private reply, so a public reply or
    /// an adopted one needs neither shielded support nor the seed. See
    /// [`DashPayView::accept_contact_request_replying_in_kind`](crate::DashPayView::accept_contact_request_replying_in_kind).
    pub async fn accept_contact_request_replying_in_kind<S, C, P, Seed, R, RFut>(
        &self,
        request: &ContactRequest,
        signer: &S,
        crypto: &C,
        payment: R,
    ) -> Result<EstablishedContact, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        P: OrchardProver + Send + Sync,
        Seed: AsRef<[u8]> + Send,
        R: FnOnce() -> RFut + Send,
        RFut: std::future::Future<Output = Result<PrivateReplyPayment<P, Seed>, PlatformWalletError>>
            + Send,
    {
        self.identity()
            .dashpay()
            .accept_contact_request_replying_in_kind(
                request,
                signer,
                crypto,
                |entry, started| async move {
                    let PrivateReplyPayment {
                        coordinator,
                        seed,
                        account,
                        prover,
                    } = payment().await?;
                    let keyset = self.derive_spend_keyset(seed.as_ref(), account).await?;
                    drop(seed);
                    self.pay_private_contact_request(
                        &coordinator,
                        keyset,
                        account,
                        &request.recipient_id,
                        &request.sender_id,
                        entry,
                        started,
                        prover,
                    )
                    .await
                },
            )
            .await
    }

    /// Restore, at startup, the pending DashPay private contact requests
    /// whose payment is unconfirmed since before a restart, from the signed
    /// transitions `coordinator`'s store keeps for this wallet's unconfirmed
    /// spends: until a private sync reads each back, no other request to its
    /// recipient is sent, privately or publicly. `crypto` opens the entries.
    /// Returns the (sender, recipient) pairs restored. A private send runs
    /// the same check right before it pays, so without this call a second
    /// private request is still held; this call holds public ones too. A
    /// payment saved with its request needs no call: binding restores it
    /// ([`Self::restore_private_contact_payments`]). This call stays for
    /// records saved before that, and for an identity added after the bind.
    /// See
    /// [`DashPayView::restore_pending_private_contact_requests`](crate::DashPayView::restore_pending_private_contact_requests)
    /// for what it does not cover.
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
        self.identity()
            .dashpay()
            .restore_pending_private_contact_requests(&entries, crypto)
            .await
    }

    /// Restore the reservations of this wallet's private contact request
    /// payments that may still execute, from the shielded store's private
    /// payment journal (sender, recipient, account reference and entry
    /// commitment of each, saved durably before it could reach the network),
    /// and release the holds a load set: no keys open anything. Run when the
    /// wallet binds to the coordinator, so restored reservations hold every
    /// public and private send from then on. Returns the (sender, recipient)
    /// pairs restored.
    ///
    /// Fails closed, every hold staying and the wallet's raised if it was
    /// not: for a coordinator of another network, a wallet removed or
    /// re-created since this handle was taken, a journal record that does
    /// not read back, a saved spend whose transition does not decode and
    /// that no journal record accounts for, a private contact request
    /// payment saved before the journal kept it with no request to restore
    /// its pair from, and an identity loaded marking a private payment that
    /// may be unresolved when the journal is new
    /// ([`PlatformWalletError::ShieldedRecoveryCorrupted`]). A payment saved
    /// before the journal kept it, with its request, is added to the
    /// journal.
    ///
    /// [`PlatformWalletManager::configure_shielded`]: crate::PlatformWalletManager::configure_shielded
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
            let wallet_manager = Arc::clone(self.wallet_manager());
            let generation = Arc::clone(self.generation());
            let restores = Arc::clone(&self.shielded().restores);
            let (wallet_id, network) = (self.wallet_id(), self.sdk().network);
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
        self.persister().set_private_payment_restore_retry(retry);
        PrivatePaymentRestore {
            coordinator: Arc::clone(coordinator),
            wallet_manager: Arc::clone(self.wallet_manager()),
            persister: self.persister().clone(),
            generation: Arc::clone(self.generation()),
            restores: Arc::clone(&self.shielded().restores),
            wallet_id: self.wallet_id(),
            network: self.sdk().network,
        }
    }

    async fn unconfirmed_private_contact_requests(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Result<Vec<BinaryData>, PlatformWalletError> {
        let dashpay_id = dashpay_contract()?.id();
        let store = coordinator.store().read().await;
        let redrives = store
            .pending_redrives_for_wallet(self.wallet_id())
            .map_err(PlatformWalletError::from)?;
        Ok(private_contact_request_redrive_entries(
            redrives.iter().map(|(_, redrive)| redrive),
            dashpay_id,
        ))
    }

    /// Append the sealed private contact request `entry`, from
    /// `sender_identity_id` to `recipient_identity_id`, to DashPay's store,
    /// paying from `account`'s notes, and return the metadata of the proof
    /// that it was appended.
    ///
    /// A request between the same pair whose payment is unconfirmed since
    /// before a restart may still execute: then nothing is paid, and the
    /// recipient stays reserved for that request
    /// ([`PlatformWalletError::PrivateContactRequestPending`]).
    ///
    /// Admitted from the liveness check until the spend returns
    /// ([`Self::admit_shielded_payment`]), so a removal waits for it and a
    /// Clear is refused meanwhile: the journal record, the reserved notes and
    /// the saved transition are not purged under a payment that goes on to
    /// broadcast. A wallet removed or re-created since this handle was taken
    /// is refused with [`PlatformWalletError::WalletRemovedBeforeSend`], and
    /// one whose keys are not bound on `coordinator`, or were bound before
    /// its last Clear, with [`PlatformWalletError::ShieldedNotBound`], with
    /// nothing restored, recorded or paid.
    ///
    /// # Lock ordering
    ///
    /// This runs as the `pay` callback of the DashPay send
    /// (`DashPayView::send_private_contact_request` and the two accepts),
    /// after the host's signature and seal have returned. It takes, in a
    /// bind's order, the lifecycle gate, then the coordinator's operation
    /// admission, and only then the shielded store and the wallet manager
    /// lock. Neither `ShieldedSession::config` nor `ShieldedSession::funding` is taken, so
    /// it waits for no bind, and for no asset-lock funding a bind may be
    /// queued behind.
    ///
    /// That order holds only because the send calls `pay` holding none of
    /// them: its own sections under the gate (the settling of an unconfirmed
    /// public request) and under the wallet manager lock (the reservation,
    /// the commitment note, the marker store) have all ended by then, and it
    /// never takes the admission. A send changed to hold the gate across
    /// `pay` would take it here a second time, which a removal queued in
    /// between deadlocks (the gate is write-preferring and not reentrant);
    /// one changed to hold the wallet manager lock or the store across `pay`
    /// would reverse a bind's order.
    ///
    /// A Clear never waits for the admission (it is refused at once while
    /// any operation holds it), so nothing queues behind it and this payment
    /// cannot be held up by a Clear waiting for another operation. A payment
    /// that arrives while a Clear runs waits here for that Clear, holding
    /// the gate only, which a Clear does not take.
    ///
    /// `started` is marked right before the transition may reach the
    /// network, after the restore check and the proof: until then a send
    /// dropped releases its reservation. Both admission refusals come before
    /// it is marked.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn pay_private_contact_request<P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        keyset: OrchardKeySet,
        account: u32,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        entry: BinaryData,
        started: PaymentStarted,
        prover: P,
    ) -> Result<ResponseMetadata, PlatformWalletError>
    where
        P: OrchardProver,
    {
        // The generation's lifecycle gate and the coordinator's operation
        // admission, held across the liveness check, the restore and the
        // spend, before the shielded store and the wallet manager lock: a
        // removal cannot complete in between, so a removed wallet's spend
        // never records activity, recreating its shielded state, or reaches
        // the network, and a Clear cannot purge the journal this reads and
        // the spend writes. The DashPay send that calls this holds none of
        // the locks taken here (see "Lock ordering" above).
        let _admission = self.admit_shielded_payment(coordinator).await?;
        let journaled: Vec<(u32, [u8; 32])> = {
            let mut store = coordinator.store().write().await;
            discharge_read_back_private_payments(&mut *store, self.persister(), self.wallet_id());
            store
                .private_payment_journal(self.wallet_id())
                .map_err(PlatformWalletError::from)?
                .into_iter()
                .filter(|record| {
                    Identifier::from(record.payment.sender) == *sender_identity_id
                        && Identifier::from(record.payment.recipient) == *recipient_identity_id
                })
                .map(|record| (record.payment.account_reference, record.commitment))
                .collect()
        };
        if self
            .identity()
            .dashpay()
            .hold_for_journaled_private_payment(
                sender_identity_id,
                recipient_identity_id,
                &journaled,
            )
            .await?
        {
            return Err(PlatformWalletError::PrivateContactRequestPending(
                *recipient_identity_id,
            ));
        }
        let dashpay_id = dashpay_contract()?.id();
        let purpose = PrivateDocumentPurpose::ContactRequest {
            sender: *sender_identity_id,
            recipient: *recipient_identity_id,
            account_reference: started.account_reference(),
        };
        private_document_create_from_pool_with_metadata(
            &self.core().sdk,
            coordinator.store(),
            Some(self.persister()),
            self.wallet_id(),
            &keyset,
            account,
            dashpay_id,
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
            vec![entry],
            purpose,
            &started,
            &prover,
        )
        .await
    }

    /// Create `new`, an entry of any private document type, from one of this
    /// wallet's identities, paying for it from `account`'s shielded notes
    /// (`PrivateDocumentCreateFromShieldedPool`, type 29): nothing on chain
    /// names the sender or the recipient. The entry is sealed by `crypto`,
    /// which keeps the sender's encryption key
    /// ([`crate::wallet::IdentityWallet::seal_private_document_entry`], which says what is
    /// refused before anything is paid), then appended as a DashPay private
    /// contact request is paid for: notes reserved, the transition saved for
    /// a redrive before it is broadcast, and the spend settled by its proved
    /// result. `seed` supplies the transient spend authority (see
    /// [`shielded_transfer_to`](Self::shielded_transfer_to)).
    ///
    /// Admitted from the liveness check until the spend returns
    /// ([`Self::admit_shielded_payment`]), so a removal waits for it and a
    /// Clear is refused meanwhile. A wallet removed or re-created since this
    /// handle was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys
    /// are not bound on `coordinator`, or were bound before its last Clear,
    /// with [`PlatformWalletError::ShieldedNotBound`], with nothing recorded
    /// or paid. The entry is sealed first, with nothing held, so `crypto`
    /// (the host's key resolution) holds back neither a removal nor a Clear.
    /// The call takes the wallet generation's lifecycle gate and
    /// `coordinator`'s operation admission itself, so a caller must hold
    /// neither.
    pub async fn create_private_document_entry<C, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        new: &NewPrivateDocumentEntry,
        crypto: &C,
        prover: P,
    ) -> Result<PrivateDocumentEntryCreated, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
        P: OrchardProver,
    {
        let removed =
            || PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id()));
        if !self.core().is_current_generation().await {
            return Err(removed());
        }
        let sealed = self
            .identity()
            .seal_private_document_entry(crypto, new)
            .await?;
        let _admission = self.admit_shielded_payment(coordinator).await?;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        private_document_create_from_pool_with_metadata(
            &self.core().sdk,
            coordinator.store(),
            Some(self.persister()),
            self.wallet_id(),
            &keyset,
            account,
            new.data_contract_id,
            &new.document_type_name,
            vec![sealed.entry],
            PrivateDocumentPurpose::Entry,
            &PaymentStarted::default(),
            &prover,
        )
        .await?;
        Ok(PrivateDocumentEntryCreated {
            commitment: sealed.commitment,
            sender_key_id: sealed.sender_key_id,
        })
    }
}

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
                .and_then(|commitment| <[u8; 32]>::try_from(commitment).ok())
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

/// The handles a restoration of a wallet's private contact request payments
/// from the shielded store's journal runs on, owned, so one the store is
/// busy for runs on a task ([`PlatformWallet::restore_private_contact_payments`]).
struct PrivatePaymentRestore {
    coordinator: Arc<NetworkShieldedCoordinator>,
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    persister: WalletPersister,
    generation: Arc<WalletGeneration>,
    restores: Arc<std::sync::Mutex<PrivatePaymentRestores>>,
    wallet_id: WalletId,
    network: dashcore::Network,
}

/// A deferred restoration, freeing its queue
/// ([`PrivatePaymentRestore::finish_deferred`]) however its task ends: run,
/// panicked, or dropped with its runtime or by an abort, polled or not.
/// Otherwise a task that ended early would leave the queue taken, so no later
/// bind would queue another and the wallet would stay held until a configure
/// or a restart.
struct DeferredFinish(PrivatePaymentRestore);

impl Drop for DeferredFinish {
    fn drop(&mut self) {
        self.0.finish_deferred();
    }
}

/// A wallet generation's restorations of its private contact request
/// payments ([`PlatformWallet::restore_private_payments_or_defer`]). Weak, so
/// a store dropped since is never taken for a new one at the same address.
#[derive(Default)]
pub(super) struct PrivatePaymentRestores {
    restored_from: std::sync::Weak<RwLock<FileBackedShieldedStore>>,
    restorations: u64,
    queued_for: std::sync::Weak<RwLock<FileBackedShieldedStore>>,
    #[cfg(test)]
    pub(super) queued: usize,
}

impl PrivatePaymentRestore {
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

    fn restores_lock(&self) -> std::sync::MutexGuard<'_, PrivatePaymentRestores> {
        self.restores
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
            restores.queued_for = std::sync::Weak::new();
        }
    }

    /// The restoration [`PlatformWallet::restore_private_contact_payments`]
    /// documents, fenced against the wallet's replacement.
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
            let mut store = if wait {
                self.coordinator.store().write().await
            } else {
                match self.coordinator.store().try_write() {
                    Ok(store) => store,
                    Err(_) => return Ok(None),
                }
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
            let store = if wait {
                Some(self.coordinator.store().write().await)
            } else {
                self.coordinator.store().try_write().ok()
            };
            if let Some(mut store) = store {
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
            let opened = if wait {
                Some(self.coordinator.store().write().await)
            } else {
                self.coordinator.store().try_write().ok()
            }
            .map(|mut store| store.open_private_payment_journal(self.wallet_id));
            if let Some(Err(error)) = opened {
                tracing::warn!(
                    wallet_id = %hex::encode(self.wallet_id),
                    %error,
                    "the private payment journal was not opened; the next restoration opens it"
                );
            }
        }
        Ok(Some(restored))
    }
}

fn read_private_payment_journal<S: ShieldedStore>(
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
    let journaled: BTreeSet<[u8; 32]> = records.iter().map(|record| record.commitment).collect();
    let accounted: BTreeSet<[u8; 32]> = records.iter().map(|record| record.activity_id).collect();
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
            .map(|record| {
                (
                    Identifier::from(record.payment.sender),
                    Identifier::from(record.payment.recipient),
                    record.payment.account_reference,
                    record.commitment,
                    record.store_position,
                )
            })
            .collect(),
        journal_authoritative,
    ))
}

pub(super) fn private_contact_request_redrive_entries<'a>(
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
