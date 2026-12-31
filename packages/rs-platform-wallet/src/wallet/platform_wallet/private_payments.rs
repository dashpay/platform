use super::*;
use crate::WalletResult;

/// The two identities of an entry to be paid for, checked, and the wallet's turn to send
/// ([`PlatformWallet::key_exchange_pair`]).
pub(super) struct KeyExchangePair<'a> {
    pub(super) turn: tokio::sync::MutexGuard<'a, ()>,
    /// The writer's identity index.
    pub(super) identity_index: u32,
    /// The writer as the wallet holds it after the read, and the block it was proved at.
    pub(super) writer: Identity,
    pub(super) writer_proved_at: KeyExchangeProvedAt,
    /// The exchange the two already have that still takes new documents.
    pub(super) established: Option<StoredKeyExchange>,
}

/// An exchange `entry`, to append to `bucket` of the `keyExchange` type.
pub(super) fn key_exchange_target(bucket: u8, entry: Vec<u8>) -> PrivateDocumentEntriesTarget {
    PrivateDocumentEntriesTarget {
        data_contract_id: key_exchange_contract::ID,
        document_type_name: KEY_EXCHANGE_DOCUMENT_TYPE_NAME.to_string(),
        bucket: u16::from(bucket),
        entries: vec![BinaryData::new(entry)],
    }
}

impl PlatformWallet {
    /// Asks for a DashPay private contact request from `sender_identity_id` to
    /// `recipient_identity_id`, a first one or another one as `intent` says, for
    /// [`Self::send_private_contact_request`] to send. A host calls it as soon as its user asked,
    /// before it waits for the wallet's seed ([`AskedContactRequest`]).
    pub async fn ask_for_private_contact_request(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        intent: ContactRequestIntent,
    ) -> WalletResult<AskedContactRequest> {
        Ok(AskedContactRequest {
            sender: *sender_identity_id,
            recipient: *recipient_identity_id,
            asked_for: self
                .identity()
                .dashpay()
                .older_request_asked_for(sender_identity_id, recipient_identity_id, intent)
                .await?,
        })
    }

    /// Send the DashPay private contact request (protocol version 15) that was `asked` for
    /// ([`Self::ask_for_private_contact_request`]), paying for it from `account`'s shielded notes:
    /// nothing on chain names either identity. A first request to a contact who already has one from
    /// the sender is answered with it, and nothing is paid. The evidence is
    /// [`DashPayView::send_private_contact_request`](crate::wallet::identity::network::DashPayView::send_private_contact_request)'s.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_private_contact_request<S, C, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        asked: AskedContactRequest,
        shielded_address_choice: ShieldedAddressChoice,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
        prover: P,
    ) -> WalletResult<Written<ContactRequestOutcome>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        P: OrchardProver + Send + Sync,
    {
        let AskedContactRequest {
            sender,
            recipient,
            asked_for,
        } = asked;
        let keyset = self.derive_spend_keyset(seed, account).await?;
        self.identity()
            .dashpay()
            .send_private_request(
                &sender,
                &recipient,
                asked_for,
                shielded_address_choice,
                account_label,
                auto_accept_proof,
                signer,
                crypto,
                |entry, started| {
                    self.pay_private_contact_request(
                        coordinator,
                        keyset,
                        account,
                        &sender,
                        &recipient,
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
        shielded_address_choice: ShieldedAddressChoice,
        signer: &S,
        crypto: &C,
        prover: P,
    ) -> WalletResult<Written<AcceptedContactRequest>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
        P: OrchardProver + Send + Sync,
    {
        let keyset = self.derive_spend_keyset(seed, account).await?;
        self.identity()
            .dashpay()
            .accept_private_contact_request(
                request,
                shielded_address_choice,
                signer,
                crypto,
                |entry, started| {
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
                },
            )
            .await
    }

    /// Accept a DashPay contact request replying the way it came: privately,
    /// paid from a shielded account, when it came privately and no reply
    /// exists yet, else with a `contactRequest` document signed by `signer`.
    pub async fn accept_contact_request_replying_in_kind<S, C, P, Seed, R, RFut>(
        &self,
        request: &ContactRequest,
        shielded_address_choice: ShieldedAddressChoice,
        signer: &S,
        crypto: &C,
        payment: R,
    ) -> WalletResult<Written<AcceptedContactRequest>>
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
                shielded_address_choice,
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
            let ledger = Arc::clone(self.ledger());
            let restores = Arc::clone(&self.shielded().restores);
            let (wallet_id, network) = (self.wallet_id(), self.sdk().network);
            Arc::new(move |persister: WalletPersister| {
                let restore = coordinator
                    .upgrade()
                    .map(|coordinator| PrivatePaymentRestore {
                        coordinator,
                        ledger: Arc::clone(&ledger),
                        persister,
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
        self.persister().attach_shielded_store(coordinator.store());
        PrivatePaymentRestore {
            coordinator: Arc::clone(coordinator),
            ledger: Arc::clone(self.ledger()),
            persister: self.persister().clone(),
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
    /// DashPay calls `pay` after signing and sealing, holding no lifecycle, manager or store
    /// locks. The callback takes the generation gate through settlement, before accessing the
    /// manager or store. The gate is not reentrant: a queued removal can deadlock a second read. Do
    /// not wait for configuration or `shield_guard` here; a bind can be queued behind unbounded
    /// funding. Removal waits while paying.
    ///
    /// Returns what the wait for the payment established ([`WaitResult`]): its metadata is the
    /// proof's, whose height the send reads the request back to, and the whole of it is the
    /// send's evidence.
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
    ) -> WalletResult<WaitResult>
    where
        P: OrchardProver,
    {
        // The generation's lifecycle gate, held across the liveness check, the
        // restore and the spend, before the shielded store and the wallet
        // manager lock: a removal cannot complete in between, so a removed
        // wallet's spend never records activity, recreating its shielded
        // state, or reaches the network. The DashPay send that calls this holds none of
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
        private_document_create_from_pool_waited(
            &self.core().sdk,
            coordinator.store(),
            Some(self.persister()),
            self.wallet_id(),
            &keyset,
            account,
            PrivateDocumentAppend::ToType {
                data_contract_id: dashpay_id,
                document_type_name: PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME.to_string(),
                entries: vec![entry],
            },
            purpose,
            &started,
            coordinator.shielded_dispatch(),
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
    /// so a removal waits for it. A wallet removed or re-created
    /// since this handle was taken is refused with
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], and one whose keys are not bound on
    /// `coordinator` with [`PlatformWalletError::ShieldedNotBound`], with nothing recorded or paid.
    /// The entry is sealed first, with nothing held, so `crypto` (the host's key resolution) does
    /// not hold back a removal. The call takes the wallet generation's lifecycle gate itself, so a
    /// caller must not hold it.
    ///
    /// The entry comes with what the wait for its one state transition established
    /// ([`WriteStep::PrivateDocumentCreate`]). A create that succeeds always paid and waited.
    pub async fn create_private_document_entry<C, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        new: &NewPrivateDocumentEntry,
        crypto: &C,
        prover: P,
    ) -> WalletResult<Written<PrivateDocumentEntryCreated>>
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
        let wait = private_document_create_from_pool_waited(
            &self.core().sdk,
            coordinator.store(),
            Some(self.persister()),
            self.wallet_id(),
            &keyset,
            account,
            PrivateDocumentAppend::ToType {
                data_contract_id: new.data_contract_id,
                document_type_name: new.document_type_name.clone(),
                entries: vec![sealed.entry],
            },
            PrivateDocumentPurpose::Entry,
            &PaymentStarted::default(),
            coordinator.shielded_dispatch(),
            &prover,
        )
        .await?;
        Ok(Written {
            value: PrivateDocumentEntryCreated {
                commitment: sealed.commitment,
                sender_key_id: sealed.sender_key_id,
            },
            evidence: WriteEvidence::waited(WriteStep::PrivateDocumentCreate, wait),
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
    ///    SDK's rules, and the entry is signed and sealed. The wallet proves
    ///    the signing key again and checks both keys at hand-over
    ///    (`IdentityWallet::seal_key_exchange_to_send`).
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
    /// shows none is told so only when a note scan completed in this process
    /// and found none: that its notes are held by a payment that is not
    /// settled yet ([`PlatformWalletError::ShieldedBalanceHeld`]), or that it
    /// has none and to shield funds
    /// ([`PlatformWalletError::KeyExchangeNoShieldedFunds`]). Until then the send is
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
    /// left out too, and the refusal names them as held.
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
    /// elsewhere, or with its shielded store lost, shows nowhere. The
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
    /// nothing held but this wallet's key exchange turn, so `crypto` does
    /// not hold back a removal. The lifecycle gate is taken for step 5
    /// only, and released before the buckets are read again. A caller must
    /// not hold it.
    ///
    /// The outcome comes with what the wait for the payment established
    /// ([`WriteStep::KeyExchange`]). A send that succeeds always paid and waited; the read of the
    /// buckets after it, which the outcome tells of, adds nothing to the evidence.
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
    ) -> WalletResult<Written<KeyExchangeSendOutcome>>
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
                private_document_create_from_pool_waited(
                    &self.core().sdk,
                    coordinator.store(),
                    Some(self.persister()),
                    self.wallet_id(),
                    &keyset,
                    account,
                    PrivateDocumentAppend::ToTargets(vec![key_exchange_target(bucket, entry)]),
                    PrivateDocumentPurpose::Entry,
                    &PaymentStarted::default(),
                    coordinator.shielded_dispatch(),
                    &prover,
                )
                .await
            },
        )
        .await
    }

    /// [`Self::send_key_exchange`] with where it reads from and how it pays
    /// given: `exchanges` serves the key exchange buckets and the keys kept
    /// exchanges name, `identities` the writer, the recipient's key and the
    /// proved bucket counts, and `pay` appends the sealed `entry` to `bucket`
    /// of the `keyExchange` type and gives what the wait for that payment
    /// established ([`WaitResult`]), whose metadata holds the height of the
    /// block its result was proved at (steps 1 to 4, then `pay`, then step 6). The send passes
    /// the SDK for both sources and the shielded private document create for
    /// `pay`; a test passes canned ones.
    ///
    /// `pay` is called once, with nothing held but this wallet's key exchange
    /// turn, only after every refusal of steps 1 to 4 has passed. Its error is
    /// returned as it is, with the class the payment gave it, and the buckets
    /// are not read again: an unconfirmed payment is found by a later sync.
    /// That height is kept, for this wallet and its clones, as the block every
    /// later send's reading of the buckets must have reached. The wait itself
    /// is returned with the outcome, under [`WriteStep::KeyExchange`].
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
    ) -> WalletResult<Written<KeyExchangeSendOutcome>>
    where
        C: KeyExchangeWriterCryptoProvider + ContactCryptoProvider + Sync,
        Pay: FnOnce(u8, Vec<u8>) -> Paid,
        Paid: Future<Output = Result<WaitResult, PlatformWalletError>>,
    {
        let KeyExchangePair {
            turn: _turn,
            identity_index,
            writer,
            writer_proved_at,
            established,
        } = self
            .key_exchange_pair(
                coordinator,
                account,
                initiator_id,
                recipient_id,
                crypto,
                exchanges,
                identities,
                true,
            )
            .await?;
        if established.is_some() {
            return Err(PlatformWalletError::KeyExchangeAlreadyEstablished {
                counterparty: *recipient_id,
            });
        }
        let KeyExchangeToSend { entry, sent, .. } = self
            .identity()
            .seal_key_exchange_to_send(
                identities,
                crypto,
                identity_index,
                &writer,
                writer_proved_at,
                recipient_id,
                &now_ms,
                |_| Ok(()),
            )
            .await?;
        let paid = pay(sent.bucket, entry).await?;
        // With nothing awaited since the payment returned: a send dropped
        // while it reads the buckets back has still left the floor.
        self.note_key_exchange_settled(paid.metadata.height);
        let outcome = self
            .identity()
            .key_exchange_send_outcome(exchanges, crypto, initiator_id, sent)
            .await;
        Ok(Written {
            value: outcome,
            evidence: WriteEvidence::waited(WriteStep::KeyExchange, paid),
        })
    }

    /// Keeps the block a payment that may have appended an exchange, or a
    /// request under one, was proved settled at, for later sends' readings
    /// ([`Self::key_exchange_settled_floor`]).
    pub(super) fn note_key_exchange_settled(&self, settled_at_height: u64) {
        self.shielded()
            .key_exchange_settled_at_height
            .fetch_max(settled_at_height, Ordering::AcqRel);
    }

    /// Steps 1 to 3 of [`Self::send_key_exchange`], which every payment for an
    /// entry between the two identities begins with: the refusals that need no
    /// key of the recipient, the writer as the network proves it now, and the
    /// exchange the two already have, when the wallet keeps one that still
    /// takes new documents. `refuse_unfunded` refuses an account with no
    /// spendable notes before anything is read from the network; a caller that
    /// may end without a payment passes false and checks later
    /// ([`Self::refuse_unfunded_key_exchange`]). The turn it holds is the wallet's
    /// one send at a time: keep it until the outcome of the payment is read.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn key_exchange_pair<C>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        account: u32,
        initiator_id: &Identifier,
        recipient_id: &Identifier,
        crypto: &C,
        exchanges: &dyn KeyExchangeSource,
        identities: &dyn KeyExchangeWriteSource,
        refuse_unfunded: bool,
    ) -> WalletResult<KeyExchangePair<'_>>
    where
        C: KeyExchangeWriterCryptoProvider + ContactCryptoProvider + Sync,
    {
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id(),
            )));
        }
        self.ensure_shielded_bound_on(coordinator)?;
        let balance = self
            .shielded_balances(coordinator)
            .await
            .map_err(PlatformWalletError::before_dispatch)?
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
        let turn = self.shielded().key_exchange_send_turn.lock().await;
        let identity_index = self
            .identity()
            .key_exchange_initiator_index(initiator_id, recipient_id)
            .await?;
        let saved = self.unconfirmed_key_exchange_entries(coordinator).await?;
        self.identity()
            .refuse_pending_key_exchange(crypto, identity_index, initiator_id, recipient_id, &saved)
            .await?;
        if refuse_unfunded && balance == 0 {
            // After the pending check: the notes an unconfirmed exchange for
            // the pair reserved are not in the balance, and that send is
            // answered as pending, not as an account to fund.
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
        let established = self
            .identity()
            .established_key_exchange(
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
        Ok(KeyExchangePair {
            turn,
            identity_index,
            writer,
            writer_proved_at,
            established,
        })
    }

    /// Refuses a key exchange send whose paying `account` showed no
    /// spendable notes, by what the wallet knows of that zero
    /// (`NetworkShieldedCoordinator::local_balance_snapshot`, the amount
    /// with the evidence behind it):
    ///
    /// - [`PlatformWalletError::KeyExchangeNoShieldedFunds`], "no notes:
    ///   shield funds", only when a note scan completed in this process
    ///   (`ShieldedBalanceSource::ScannedThisSession`) and still shows none.
    /// - [`PlatformWalletError::ShieldedBalanceHeld`], in the same case, when
    ///   pending spends hold unspent notes of the account: wait for a
    ///   shielded sync to settle them.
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
    pub(super) async fn refuse_unfunded_key_exchange(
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
                Err(match balance.reserved_credits {
                    0 => PlatformWalletError::KeyExchangeNoShieldedFunds { account },
                    held => PlatformWalletError::ShieldedBalanceHeld {
                        available: 0,
                        held,
                        required: None,
                    },
                })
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
    pub(super) async fn key_exchange_settled_floor(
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
        let redrives = self.unconfirmed_redrives(coordinator).await?;
        key_exchange_redrive_entries(
            redrives
                .iter()
                .map(|(account_index, redrive)| (*account_index, redrive)),
        )
    }

    /// The entries of DashPay's `privateContactRequestV2` type that the
    /// wallet's unconfirmed spends carry, each with its bucket. Fails closed as
    /// [`Self::unconfirmed_key_exchange_entries`] does.
    pub(super) async fn unconfirmed_contact_requests_v2(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> WalletResult<Vec<(u16, Vec<u8>)>> {
        saved_contact_requests_v2(&*coordinator.store().read().await, self.wallet_id())
            .map_err(PlatformWalletError::before_dispatch)
    }

    async fn unconfirmed_redrives(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> WalletResult<Vec<(u32, PendingRedrive)>> {
        let store = coordinator.store().read().await;
        store
            .private_contact_redrives_for_wallet(self.wallet_id())
            .map_err(|e| PlatformWalletError::from(e).before_dispatch())?;
        Ok(store
            .pending_redrives_for_wallet(self.wallet_id())
            .map_err(|e| PlatformWalletError::from(e).before_dispatch())?
            .into_iter()
            .map(|(id, redrive)| (id.account_index, redrive))
            .collect())
    }
}
