use super::*;

impl PlatformWallet {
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
                    // Resolving the payment and deriving the spend key come
                    // first, before `started` is marked: a reply dropped
                    // meanwhile releases its reservation.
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
    /// Run also by [`PlatformWalletManager::configure_shielded`] for the
    /// wallets the manager holds, by the registration or load of a wallet once
    /// the store is configured, and once by a contact request refused as not
    /// restored: no keys are needed. Once it succeeds, the wallet's contact
    /// requests go ahead, which are held
    /// ([`PlatformWalletError::PrivateContactPaymentsNotRestored`]) for a wallet
    /// published with no shielded store configured while its persister keeps
    /// the private scan state, one loaded after binding a shielded account, one
    /// whose last restoration failed or waits for a busy store, and an identity
    /// whose position record, its own or one its persister kept after its
    /// wallet's removal, marks a private payment that may be unresolved. A
    /// payment whose request its sender does not track rewinds the sender's
    /// read of the store to where it was when it paid, so the entry is read
    /// again.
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

    /// The handles a restoration of this wallet's private contact request
    /// payments runs on ([`Self::restore_private_contact_payments`]).
    ///
    /// Installs on the persister one more restoration from `coordinator`, for
    /// the wallet's views to run, without waiting on the store, before a
    /// contact request is refused as not restored
    /// (`WalletPersister::retry_private_payment_restore`): a failed or
    /// deferred restoration then lifts at the next send.

    pub(super) fn private_payment_restore(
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

    /// The entries of the private contact requests whose payment from this
    /// wallet's notes `coordinator`'s store holds as unconfirmed.

    pub(super) async fn unconfirmed_private_contact_requests(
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
    /// lock. Neither `shielded_config_lock` nor `shield_guard` is taken, so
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
        // An earlier payment of the pair the journal keeps may still execute,
        // whether or not its redrive record reads: then nothing is paid. The
        // journal is read strictly: a record that does not read refuses.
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
        // The account reference is saved with the payment's record, so a
        // restart restores the pair's reservation without opening the entry.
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
    /// ([`IdentityWallet::seal_private_document_entry`], which says what is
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
    ///
    /// Errors follow the other note spends: once the transition may have
    /// reached a node and its result is not proved, the error says the
    /// spend is unconfirmed, and the entry may already be in the store: do
    /// not create it again.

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
        // A stale handle is refused before the seal, which would read its
        // wallet as not found, or a re-created one's identities; the check
        // under the gate below is the one that holds for the spend.
        if !self.core().is_current_generation().await {
            return Err(removed());
        }
        let sealed = self
            .identity()
            .seal_private_document_entry(crypto, new)
            .await?;
        // Taken once the seal has returned, and held until the spend returns:
        // the liveness check is made again under the gate, and a Clear is
        // refused while the notes are reserved and the transition is saved,
        // proved and broadcast.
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
