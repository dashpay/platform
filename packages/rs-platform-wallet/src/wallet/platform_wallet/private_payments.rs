use super::*;
use crate::WalletResult;

impl PlatformWallet {
    /// Send a DashPay private contact request (protocol version 15) from
    /// `sender_identity_id` to `recipient_identity_id`, paying for it from
    /// `account`'s shielded notes: nothing on chain names either identity.
    /// When a public request to the recipient was awaiting its outcome and
    /// Platform now proves it, that request is returned instead, with nothing
    /// signed or paid (`DashPayView::send_private_contact_request`).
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
            None,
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
            None,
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
    /// identities, to the identity `recipient_id`, paid for from `account`'s
    /// shielded notes (`PrivateDocumentCreateFromShieldedPool`, version 1,
    /// which names the bucket): an entry of the key exchange contract's
    /// private `keyExchange` type, prepared and sealed by
    /// `dash_sdk::platform::key_exchange`. Nothing on chain names the writer
    /// or the recipient. `crypto` holds the writer's sender recovery secret
    /// and signing key, which never leave it; `seed` supplies the transient
    /// spend authority (see [`shielded_transfer_to`](Self::shielded_transfer_to)).
    ///
    /// In order, each step refusing before the next:
    ///
    /// 1. The wallet is the one this handle was taken for
    ///    ([`PlatformWalletError::WalletRemovedBeforeSend`]) and is bound to
    ///    `coordinator` ([`PlatformWalletError::ShieldedNotBound`]); it has
    ///    viewing keys for `account`
    ///    ([`PlatformWalletError::AccountNotFound`]); and the wallet holds the
    ///    writer with an identity index.
    /// 2. No exchange between the two is paid for and unconfirmed
    ///    ([`PlatformWalletError::KeyExchangePending`]), read from the
    ///    wallet's saved spends, whichever of the two wrote it. Saved spends
    ///    the store cannot read refuse the send
    ///    ([`PlatformWalletError::ShieldedRecoveryCorrupted`]). Then, before
    ///    any key is read from the network, the account has spendable notes
    ///    (see "An account that shows no notes" below).
    /// 3. The writer is read, proved, and folded into the wallet's copy of
    ///    it. The wallet then reads its key exchange buckets, holds that
    ///    reading to bucket counts it proves itself
    ///    ([`PlatformWalletError::KeyExchangeScanBehind`]), and keeps no
    ///    exchange with the recipient that still takes new documents
    ///    ([`PlatformWalletError::KeyExchangeAlreadyEstablished`],
    ///    [`IdentityWallet::find_key_exchange`]'s rule).
    /// 4. The recipient's key is read, proved, both keys are chosen by the
    ///    SDK's rules, and the entry is signed and sealed
    ///    (`IdentityWallet::seal_key_exchange_to_send`, which lists its
    ///    refusals and what the wallet requires of the two proofs).
    /// 5. The entry is appended as [`Self::create_private_document_entry`]
    ///    appends one: notes reserved, the transition saved for a redrive
    ///    before it is broadcast, and the spend settled by its proved result.
    /// 6. The buckets are read again: the outcome says whether the wallet
    ///    read the exchange back, proved
    ///    ([`KeyExchangeSendOutcome`]). Write nothing under an exchange that
    ///    is not proved yet.
    ///
    /// Every refusal of steps 1 to 4 is `NotSent`: nothing was paid, and the
    /// wallet kept nothing of the exchange. One key exchange send runs at a
    /// time on a wallet, so two calls for one pair cannot both pass steps 2
    /// and 3.
    ///
    /// # An account that shows no notes
    ///
    /// A balance that is not known is never taken for zero. An account with
    /// spendable notes goes ahead, whatever its ledger rests on. One that
    /// shows none is told it has no currently spendable notes, and to wait
    /// for pending spends to settle or to shield funds
    /// ([`PlatformWalletError::KeyExchangeNoShieldedFunds`]), only when a note
    /// scan completed in this process and found none. Until then the send is
    /// refused with the retryable
    /// [`PlatformWalletError::KeyExchangeShieldedBalanceNotKnown`]: a wallet
    /// restored from its seed has not read its notes yet, and a wallet opened
    /// again may have received some while it was closed. Run the shielded
    /// sync and call again. "Known" means as of the last completed scan, as
    /// every shielded balance of the wallet is, not as of the chain's tip.
    ///
    /// The check comes after step 2's pending check because the balance
    /// leaves out notes a pending spend reserved: a wallet whose only note
    /// pays for its own unconfirmed exchange with the recipient is told the
    /// exchange is pending, not to fund the account. Notes another pending
    /// payment reserved (a transfer, or an exchange with someone else) are
    /// left out too, which is why the error says to wait for pending spends
    /// as well.
    ///
    /// # A second exchange, and when the outcome is unknown
    ///
    /// A second exchange for a pair costs a second fee and leaves a
    /// redundant, valid exchange: both parties keep both and pick the same
    /// one. Steps 2 and 3 keep that rare; they are not needed for an exchange
    /// to be right (the `key_exchange_send` module says what each covers).
    ///
    /// A failure of step 5 once the transition may have reached a node is
    /// `MaybeSent` ([`PlatformWalletError::ShieldedSpendUnconfirmed`],
    /// [`PlatformWalletError::ShieldedBroadcastUnconfirmed`]): the spend is
    /// unconfirmed and the exchange may already be in its bucket. Do not
    /// write it again. A second call is refused by step 2 while the saved
    /// spend is unresolved, which the wallet's shielded sync settles, and by
    /// step 3 once the entry is in its bucket.
    ///
    /// Three cases are not covered, and cost one more fee each. A wallet
    /// restarted right after a send's payment settled, before its shielded
    /// scan has read that block, has neither a saved spend nor a floor. A
    /// retry of [`PlatformWalletError::KeyExchangeScanBehind`] whose every
    /// read is served by a node one block behind sees no entry, and nothing
    /// remembers that an earlier read counted one. And a payment still
    /// waiting in a mempool when the wallet is restored from its seed
    /// elsewhere, or after its shielded store was cleared, shows nowhere. The
    /// first two need a durable record of the wallet's own key exchange
    /// payments (dashpay/platform#7030).
    ///
    /// # `KeyExchangeScanBehind` is to be retried
    ///
    /// Step 3 holds the wallet's reading of the buckets to counts proved at
    /// or after the latest block its shielded scan marked notes spent at, or
    /// one of its own key exchange payments settled in. That block moves with
    /// every shielded scan that reads actions. So this send can return
    /// [`PlatformWalletError::KeyExchangeScanBehind`] whenever the node that
    /// serves its counts is behind the wallet's own shielded scan, also when
    /// the wallet wrote no exchange lately. The counts are read once more
    /// first (the SDK picks a node for each read). The error is retryable and
    /// nothing was paid: a host must be ready to call again.
    ///
    /// # Lock ordering
    ///
    /// As [`Self::create_private_document_entry`]: the entry is sealed with
    /// nothing held but this wallet's key exchange turn, so `crypto` holds
    /// back neither a removal nor a Clear. The lifecycle gate and
    /// `coordinator`'s operation admission are taken for step 5 only, and
    /// released before the buckets are read again. A caller must hold
    /// neither.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_key_exchange<C, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        initiator_id: &Identifier,
        recipient_id: &Identifier,
        crypto: &C,
        prover: P,
    ) -> WalletResult<KeyExchangeSendOutcome>
    where
        C: KeyExchangeWriterCryptoProvider + ContactCryptoProvider + Sync,
        P: OrchardProver,
    {
        let sdk = self.sdk();
        self.send_key_exchange_through(
            coordinator,
            account,
            initiator_id,
            recipient_id,
            crypto,
            sdk,
            sdk,
            |bucket, entry| async move {
                // Taken once the seal has returned, and held until the spend
                // returns: the liveness check is made again under the gate.
                let _admission = self.admit_shielded_payment(coordinator).await?;
                let keyset = self.derive_spend_keyset(seed, account).await?;
                private_document_create_from_pool_with_metadata(
                    &self.core().sdk,
                    coordinator.store(),
                    Some(self.persister()),
                    self.wallet_id(),
                    &keyset,
                    account,
                    key_exchange_contract::ID,
                    KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
                    Some(u16::from(bucket)),
                    vec![BinaryData::new(entry)],
                    PrivateDocumentPurpose::Entry,
                    &PaymentStarted::default(),
                    &prover,
                )
                .await
                .map(|settled| settled.height)
            },
        )
        .await
    }

    /// [`Self::send_key_exchange`] with where it reads from and how it pays
    /// given: `exchanges` serves the key exchange buckets and the keys kept
    /// exchanges name, `identities` the writer, the recipient's key and the
    /// proved bucket counts, and `pay` appends the sealed `entry` to `bucket`
    /// of the `keyExchange` type and gives the height of the block its result
    /// was proved at (steps 1 to 4, then `pay`, then step 6). The send passes
    /// the SDK for both sources and the shielded private document create for
    /// `pay`; a test passes canned ones.
    ///
    /// `pay` is called once, with nothing held but this wallet's key exchange
    /// turn, only after every refusal of steps 1 to 4 has passed. Its error is
    /// returned as it is, with the class the payment gave it, and the buckets
    /// are not read again: an unconfirmed payment is found by a later sync.
    /// The height it gives is kept, for this wallet and its clones, as the
    /// block every later send's reading of the buckets must have reached.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn send_key_exchange_through<C, Pay, Paid>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        account: u32,
        initiator_id: &Identifier,
        recipient_id: &Identifier,
        crypto: &C,
        exchanges: &dyn KeyExchangeSource,
        identities: &dyn KeyExchangeWriteSource,
        pay: Pay,
    ) -> WalletResult<KeyExchangeSendOutcome>
    where
        C: KeyExchangeWriterCryptoProvider + ContactCryptoProvider + Sync,
        Pay: FnOnce(u8, Vec<u8>) -> Paid,
        Paid: Future<Output = Result<u64, PlatformWalletError>>,
    {
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id(),
            )));
        }
        self.ensure_shielded_bound_on(coordinator)?;
        let balance = self
            .shielded_balances(coordinator)
            .await?
            .get(&account)
            .copied()
            .ok_or_else(|| {
                PlatformWalletError::AccountNotFound(format!(
                    "shielded account {account} has no viewing keys in this wallet"
                ))
            })?;
        // Held from the first check of the pair until the outcome is read: a
        // second send for the pair waits here, then meets the first's saved
        // spend or its exchange.
        let _turn = self.shielded().key_exchange_send_turn.lock().await;
        let identity_index = self
            .identity()
            .key_exchange_initiator_index(initiator_id, recipient_id)
            .await?;
        let saved = self.unconfirmed_key_exchange_entries(coordinator).await?;
        self.identity()
            .refuse_pending_key_exchange(crypto, identity_index, initiator_id, recipient_id, &saved)
            .await?;
        // After the pending check: the notes an unconfirmed exchange for the
        // pair reserved are not in the balance, and that send is answered as
        // pending, not as an account to fund.
        if balance == 0 {
            self.refuse_unfunded_key_exchange(coordinator, account)
                .await?;
        }
        // Read before the wallet looks for an exchange the two already have:
        // one written to the writer is judged by the writer's keys as held.
        let (writer, writer_proved_at) = self
            .identity()
            .read_key_exchange_writer(identities, initiator_id, &now_ms)
            .await?;
        let settled_at_height = self.key_exchange_settled_floor(coordinator).await?;
        self.identity()
            .refuse_established_key_exchange(
                exchanges,
                identities,
                crypto,
                identity_index,
                initiator_id,
                recipient_id,
                &now_ms,
                settled_at_height,
                writer_proved_at.height,
            )
            .await?;
        let KeyExchangeToSend { entry, sent } = self
            .identity()
            .seal_key_exchange_to_send(
                identities,
                crypto,
                identity_index,
                &writer,
                writer_proved_at,
                recipient_id,
                &now_ms,
            )
            .await?;
        let settled_at_height = pay(sent.bucket, entry).await?;
        // With nothing awaited since the payment returned: a send dropped
        // while it reads the buckets back has still left the floor.
        self.shielded()
            .key_exchange_settled_at_height
            .fetch_max(settled_at_height, Ordering::AcqRel);
        Ok(self
            .identity()
            .key_exchange_send_outcome(exchanges, crypto, initiator_id, sent)
            .await)
    }

    /// Refuses a key exchange send whose paying `account` showed no
    /// spendable notes, by what the wallet knows of that zero
    /// (`NetworkShieldedCoordinator::local_balance_snapshot`, the amount
    /// with the evidence behind it):
    ///
    /// - [`PlatformWalletError::KeyExchangeNoShieldedFunds`], "no currently
    ///   spendable notes: wait for pending spends to settle or shield
    ///   funds", only when a note scan completed in this process
    ///   (`ShieldedBalanceSource::ScannedThisSession`) and still shows none.
    /// - [`PlatformWalletError::KeyExchangeShieldedBalanceNotKnown`],
    ///   retryable, otherwise: a ledger with no history (a wallet restored
    ///   from its seed whose notes are not read yet), one restored from an
    ///   earlier session (notes may have arrived while the wallet was
    ///   closed), a restore the coordinator has not completed, or an account
    ///   it does not list. A shielded sync settles each.
    /// - [`PlatformWalletError::ShieldedNotBound`] for a wallet the
    ///   coordinator no longer has bound.
    ///
    /// Returns `Ok` when the snapshot shows spendable notes after all (a scan
    /// that ended since the first read found them). "Known" means as of the
    /// last completed scan, as every shielded balance of the wallet is, not
    /// as of the chain's tip: notes of a later block are found by the next
    /// scan. Reads local state only.
    async fn refuse_unfunded_key_exchange(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        account: u32,
    ) -> WalletResult<()> {
        let snapshot = match coordinator
            .local_balance_snapshot(self.wallet_id())
            .await
            .map_err(PlatformWalletError::before_dispatch)?
        {
            ShieldedLocalBalanceState::Unbound => {
                return Err(PlatformWalletError::ShieldedNotBound)
            }
            ShieldedLocalBalanceState::RestoreIncomplete => {
                return Err(PlatformWalletError::KeyExchangeShieldedBalanceNotKnown { account })
            }
            ShieldedLocalBalanceState::Ready(snapshot) => snapshot,
        };
        match snapshot.accounts.get(&account) {
            Some(balance) if balance.spendable_credits > 0 => Ok(()),
            Some(balance) if balance.source == ShieldedBalanceSource::ScannedThisSession => {
                Err(PlatformWalletError::KeyExchangeNoShieldedFunds { account })
            }
            _ => Err(PlatformWalletError::KeyExchangeShieldedBalanceNotKnown { account }),
        }
    }

    /// The block a send's reading of the key exchange buckets must have
    /// reached: the latest block a payment that may have appended an exchange
    /// of this wallet's was proved settled at. Counts proved at or after it
    /// hold that entry.
    ///
    /// It is the later of two heights. One is kept in memory by this wallet's
    /// own sends, from the result of each payment, until the process ends.
    /// The other is the store's (`ShieldedStore::spend_scan_height`), kept
    /// across restarts: the height of the latest scan that marked notes
    /// spent, which is what drops the saved record of a payment whose result
    /// a send did not see. The send only reads it: the shielded scan owns
    /// that height, and the token sweep reads it too.
    ///
    /// So a payment settled by the shielded sync leaves a floor that outlives
    /// the process, and one settled under a send leaves one until the process
    /// ends. What neither covers: a restart right after a send's payment
    /// settled, before the shielded scan has read that block.
    ///
    /// The store's height rises with every scan that reads a block with
    /// shielded actions, not only with key exchange payments. So a send can
    /// be refused, retryably, whenever the node that serves its counts is
    /// behind the wallet's own shielded scan.
    async fn key_exchange_settled_floor(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> WalletResult<u64> {
        let kept = coordinator
            .store()
            .read()
            .await
            .spend_scan_height()
            .map_err(|e| PlatformWalletError::from(e).before_dispatch())?;
        Ok(kept.max(
            self.shielded()
                .key_exchange_settled_at_height
                .load(Ordering::Acquire),
        ))
    }

    /// The `keyExchange` entries of the spends from this wallet's notes that
    /// `coordinator`'s store holds as unconfirmed, each with the bucket its
    /// transition names: the exchanges this wallet paid for whose outcome is
    /// not known yet.
    ///
    /// Fails closed, as a refusal made before anything was dispatched
    /// ([`PlatformWalletError::ShieldedRecoveryCorrupted`]), when the store
    /// cannot say what the wallet's saved spends carry: a damaged saved
    /// payment it kept without loading (the store's own recovery read,
    /// `ShieldedStore::private_contact_redrives_for_wallet`, reports those of
    /// private document creates), or a saved transition that does not decode.
    /// Either may be an exchange for the pair that can still be appended.
    async fn unconfirmed_key_exchange_entries(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> WalletResult<Vec<(u8, Vec<u8>)>> {
        let store = coordinator.store().read().await;
        store
            .private_contact_redrives_for_wallet(self.wallet_id())
            .map_err(|e| PlatformWalletError::from(e).before_dispatch())?;
        let redrives = store
            .pending_redrives_for_wallet(self.wallet_id())
            .map_err(|e| PlatformWalletError::from(e).before_dispatch())?;
        key_exchange_redrive_entries(
            redrives
                .iter()
                .map(|(id, redrive)| (id.account_index, redrive)),
        )
    }
}
