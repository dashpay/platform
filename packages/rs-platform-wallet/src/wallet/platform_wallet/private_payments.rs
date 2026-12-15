use super::*;
use crate::WalletResult;

impl PlatformWallet {
    /// Send a DashPay private contact request (protocol version 15) from
    /// `sender_identity_id` to `recipient_identity_id`, paying for it from
    /// `account`'s shielded notes: nothing on chain names either identity.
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
    ) -> WalletResult<ContactRequest>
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
    /// pays and signing it with `signer`.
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
    ) -> WalletResult<EstablishedContact>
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
    pub async fn accept_contact_request_replying_in_kind<S, C, P, Seed, R, RFut>(
        &self,
        request: &ContactRequest,
        signer: &S,
        crypto: &C,
        payment: R,
    ) -> WalletResult<EstablishedContact>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        P: OrchardProver + Send + Sync,
        Seed: AsRef<[u8]> + Send,
        R: FnOnce() -> RFut + Send,
        RFut: std::future::Future<Output = WalletResult<PrivateReplyPayment<P, Seed>>> + Send,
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

    /// Restore, at startup, the pending DashPay private contact requests whose payment is
    /// unconfirmed since before a restart, from the signed transitions `coordinator`'s store keeps
    /// for this wallet's unconfirmed spends: until a private sync reads each back, no other request
    /// to its recipient is sent, privately or publicly. `crypto` opens the entries. Returns the
    /// (sender, recipient) pairs restored. A private send runs the same check right before it pays,
    /// so without this call a second private request is still held; this call holds public ones
    /// too. A payment saved with its request needs no call: binding restores it
    /// ([`Self::restore_private_contact_payments`]). This call stays for records saved before that,
    /// and for an identity added after the bind. See
    /// [`DashPayView::restore_pending_private_contact_requests`](crate::DashPayView::restore_pending_private_contact_requests)
    /// for what it does not cover.
    pub async fn restore_pending_private_contact_requests<C>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        crypto: &C,
    ) -> WalletResult<Vec<(Identifier, Identifier)>>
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

    /// Restore the reservations of this wallet's private contact request payments that may still
    /// execute, from the shielded store's private payment journal (sender, recipient, account
    /// reference and entry commitment of each, saved durably before it could reach the network),
    /// and release the holds a load set: no keys open anything. Run when the wallet binds to the
    /// coordinator, so restored reservations hold every public and private send from then on.
    /// Returns the (sender, recipient) pairs restored.
    pub async fn restore_private_contact_payments(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> WalletResult<Vec<(Identifier, Identifier)>> {
        self.private_payment_restore(coordinator)
            .restore_and_release(true)
            .await
            .map(Option::unwrap_or_default)
    }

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

    pub(super) async fn unconfirmed_private_contact_requests(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> WalletResult<Vec<BinaryData>> {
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

    /// Pay for a sealed private request from `account` and return the proved append metadata. An
    /// unresolved journal entry from before restart still reserves the pair and refuses another
    /// payment. Check registration, binding and restoration before paying. Mark `started` after
    /// proving, immediately before possible dispatch; cancellation before that releases the
    /// reservation.
    ///
    /// # Lock ordering
    ///
    /// DashPay calls `pay` after signing and sealing, holding no lifecycle, admission, manager or
    /// store locks. The callback takes the generation gate and then coordinator admission through
    /// settlement, before accessing the manager or store. Neither gate is reentrant: a queued
    /// removal can deadlock a second read. Do not wait for configuration or `shield_guard` here;
    /// a bind can be queued behind unbounded funding. Removal waits and Clear is refused while
    /// paying. A payment arriving during Clear waits with only the generation gate held.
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
    ) -> WalletResult<ResponseMetadata>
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

    /// Create `new`, an entry of a single-bucket private document type, from one of this wallet's
    /// identities, paying for it from `account`'s shielded notes
    /// (`PrivateDocumentCreateFromShieldedPool`, type 29): nothing on chain names the sender or
    /// the recipient. The entry is sealed by `crypto`,
    /// which keeps the sender's encryption key ([`IdentityWallet::seal_private_document_entry`],
    /// which says what is refused before anything is paid), then appended as a DashPay private
    /// contact request is paid for: notes reserved, the transition saved for a redrive before it is
    /// broadcast, and the spend settled by its proved result. `seed` supplies the transient spend
    /// authority (see [`shielded_transfer_to`](Self::shielded_transfer_to)).
    ///
    /// Admitted from the liveness check until the spend returns ([`Self::admit_shielded_payment`]),
    /// so a removal waits for it and a Clear is refused meanwhile. A wallet removed or re-created
    /// since this handle was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys are not bound on
    /// `coordinator`, or were bound before its last Clear, with
    /// [`PlatformWalletError::ShieldedNotBound`], with nothing recorded or paid. The entry is
    /// sealed first, with nothing held, so `crypto` (the host's key resolution) holds back neither
    /// a removal nor a Clear. The call takes the wallet generation's lifecycle gate and
    /// `coordinator`'s operation admission itself, so a caller must hold neither.
    pub async fn create_private_document_entry<C, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        new: &NewPrivateDocumentEntry,
        crypto: &C,
        prover: P,
    ) -> WalletResult<PrivateDocumentEntryCreated>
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

    /// Writes a key exchange from `initiator_id`, one of this wallet's
    /// identities, to `recipient`, paid for from `account`'s shielded notes
    /// (`PrivateDocumentCreateFromShieldedPool`): an entry of the key exchange
    /// contract's private `keyExchange` type, prepared and sealed by
    /// `dash_sdk::platform::key_exchange`, with the recovery block under
    /// the initiator's sender recovery secret, which `crypto` holds.
    ///
    /// **Not written yet.** The initiator signs the exchange with an
    /// `ML_DSA_65_ECDSA_P384` key, and the wallet does not sign with one, so
    /// every call is refused before anything is sealed, signed or sent:
    ///
    /// - a wallet removed or re-created since this handle was taken, with
    ///   [`PlatformWalletError::WalletRemovedBeforeSend`];
    /// - a wallet not bound to `coordinator`, with
    ///   [`PlatformWalletError::ShieldedNotBound`];
    /// - otherwise with [`PlatformWalletError::KeyExchangeSendUnsupported`],
    ///   whatever `account` holds: the balance is not read, so no balance the
    ///   wallet has not scanned yet is taken for a lack of funds.
    ///
    /// All are `NotSent`. Once it writes, it follows
    /// [`Self::create_private_document_entry`]: admitted from the liveness
    /// check until the spend returns, and a failure once the transition may
    /// have reached a node is `MaybeSent`, the spend unconfirmed, and the
    /// exchange may already be in its bucket: do not write it again, and let
    /// [`IdentityWallet::sync_key_exchanges`] find it.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_key_exchange<C, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        initiator_id: &Identifier,
        recipient: &Identity,
        crypto: &C,
        prover: P,
    ) -> WalletResult<crate::KeyExchangeSent>
    where
        C: crate::KeyExchangeCryptoProvider + Sync,
        P: OrchardProver,
    {
        let _ = (seed, account, initiator_id, recipient, crypto, prover);
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id(),
            )));
        }
        self.ensure_shielded_bound_on(coordinator)?;
        Err(PlatformWalletError::KeyExchangeSendUnsupported)
    }
}
