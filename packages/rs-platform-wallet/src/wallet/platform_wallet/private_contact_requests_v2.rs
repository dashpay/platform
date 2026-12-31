//! Sending and accepting DashPay contact requests through a key exchange, paid from the wallet's
//! shielded notes (`IdentityWallet`'s `private_contact_request_v2_send` says what they carry and
//! what a second send meets).

use std::sync::PoisonError;

use super::private_payments::{key_exchange_target, KeyExchangePair};
use super::*;
use crate::wallet::identity::crypto::auto_accept::{ContactCodeKey, KeyExchangeCodeKey};
use crate::wallet::identity::network::{LatestContactRequests, RotationReadiness};
use crate::{ContactRequestRoute, WalletResult};

/// Where a send reads what the network holds: the network, through the SDK, or a test's canned
/// answers.
pub(crate) struct ContactRequestSources<'a> {
    pub(crate) exchanges: &'a dyn KeyExchangeSource,
    pub(crate) identities: &'a dyn KeyExchangeWriteSource,
    pub(crate) requests: &'a dyn PrivateContactRequestV2Source,
}

/// A request to send, as [`PlatformWallet::start_contact_request`] or
/// [`PlatformWallet::start_contact_reply`] admitted it.
pub(crate) struct ContactRequestToSend<'a> {
    sender_id: &'a Identifier,
    recipient_id: &'a Identifier,
    account_label: Option<String>,
    asked_for: RequestAskedFor,
    /// The key of the scanned contact code it is sent from.
    code_key: Option<KeyExchangeCodeKey>,
    /// Shared with the call that asked, which counts as running until it returns, whatever it still
    /// does once the request is sent.
    running: Arc<RunningContactRequest>,
}

impl ContactRequestToSend<'_> {
    /// This request, sent from a scanned contact code. It carries a proof where the code holds a
    /// key for a request through a key exchange, and none where it holds one for the older types:
    /// that key proves nothing here.
    pub(crate) fn with_code_key(mut self, key: ContactCodeKey) -> Self {
        self.code_key = match key {
            ContactCodeKey::KeyExchange(key) => Some(key),
            ContactCodeKey::Older { .. } => None,
        };
        self
    }
}

pub(super) type RunningContactRequests =
    Arc<std::sync::Mutex<BTreeMap<(Identifier, Identifier), usize>>>;

/// Counts a call among those running for its pair until it is dropped, however the call ends.
struct RunningContactRequest {
    calls: RunningContactRequests,
    pair: (Identifier, Identifier),
}

impl RunningContactRequest {
    /// Counts a call for `pair`. `None` when it has to be the only one and another runs.
    fn start(
        calls: &RunningContactRequests,
        pair: (Identifier, Identifier),
        only_one: bool,
    ) -> Option<Self> {
        let mut running = calls.lock().unwrap_or_else(PoisonError::into_inner);
        let count = running.entry(pair).or_default();
        if only_one && *count > 0 {
            return None;
        }
        *count += 1;
        Some(Self {
            calls: Arc::clone(calls),
            pair,
        })
    }
}

impl Drop for RunningContactRequest {
    fn drop(&mut self) {
        let mut running = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = running.get_mut(&self.pair) {
            *count -= 1;
            if *count == 0 {
                running.remove(&self.pair);
            }
        }
    }
}

/// The accept `accepted` came to, with the evidence of a reply adopted from Platform where it
/// sent none and `read`, the proved reads of public requests this call made before it, returned
/// the very reply the contact now has. A reply the wallet only tracked keeps its evidence
/// without a step, and a reply this call paid for keeps its payment's wait.
pub(crate) fn adopted_if_read(
    accepted: Written<EstablishedContact>,
    read: &SentRequestsRead,
) -> Written<EstablishedContact> {
    let adopted =
        accepted.evidence.steps().is_empty() && read.found(&accepted.value.outgoing_request);
    match adopted {
        true => Written {
            value: accepted.value,
            evidence: adopted_public_request_evidence(),
        },
        false => accepted,
    }
}

/// A send that came to `sent`, a request the wallet had sent before. The evidence has no step: this
/// call paid for nothing and holds no result of a wait. It does not say that nothing was ever sent.
fn already_sent(sent: ContactRequest) -> Written<KeyExchangeRequestOutcome> {
    Written {
        value: KeyExchangeRequestOutcome::AlreadySent(sent),
        evidence: WriteEvidence::none(),
    }
}

impl PlatformWallet {
    /// Admits a request from `sender_id` to `recipient_id`, before anything is awaited, and counts
    /// it as running until what this gives is dropped. Then notes the request the wallet tracks as
    /// sent to the contact now, when the user asks ([`RequestAskedFor`]).
    ///
    /// Sends of one wallet take turns. A first request that waited finds what the call before it
    /// sent, and pays for nothing. A rotation is refused while another call for the pair runs
    /// ([`PlatformWalletError::PrivateContactRequestPending`]): the user asked before the outcome of
    /// that call was known, so what it sends is what they asked for.
    pub(crate) async fn start_contact_request<'a>(
        &self,
        coordinator: &NetworkShieldedCoordinator,
        sender_id: &'a Identifier,
        recipient_id: &'a Identifier,
        account_label: Option<String>,
        intent: KeyExchangeRequestIntent,
    ) -> WalletResult<ContactRequestToSend<'a>> {
        let only_one = intent == KeyExchangeRequestIntent::Rotation;
        let running = self.count_contact_request(sender_id, recipient_id, only_one)?;
        let asked_for = self
            .identity()
            .request_asked_for(coordinator.store(), sender_id, recipient_id, intent)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        Ok(ContactRequestToSend {
            sender_id,
            recipient_id,
            account_label,
            asked_for,
            code_key: None,
            running,
        })
    }

    /// Admits the reply that accepts `request`, as [`Self::start_contact_request`] admits a first
    /// request.
    pub(crate) fn start_contact_reply<'a>(
        &self,
        request: &'a ContactRequest,
    ) -> WalletResult<ContactRequestToSend<'a>> {
        let (sender_id, recipient_id) = (&request.recipient_id, &request.sender_id);
        Ok(ContactRequestToSend {
            sender_id,
            recipient_id,
            account_label: None,
            asked_for: RequestAskedFor::Reply,
            code_key: None,
            running: self.count_contact_request(sender_id, recipient_id, false)?,
        })
    }

    fn count_contact_request(
        &self,
        sender_id: &Identifier,
        recipient_id: &Identifier,
        only_one: bool,
    ) -> WalletResult<Arc<RunningContactRequest>> {
        RunningContactRequest::start(
            &self.shielded().running_contact_requests,
            (*sender_id, *recipient_id),
            only_one,
        )
        .map(Arc::new)
        .ok_or(PlatformWalletError::PrivateContactRequestPending(
            *recipient_id,
        ))
    }

    /// Sends a DashPay contact request from `sender_id`, one of this wallet's identities, to
    /// `recipient_id`, through a key exchange, paid for from `account`'s shielded notes
    /// (protocol version 16). Nothing on chain names either identity. The exchange between the
    /// two is used where the wallet keeps one that still takes documents, and is otherwise
    /// written in the same payment.
    ///
    /// `intent` says which request is wanted. The wallet reads what the sender sent before it
    /// decides, so a first request that landed before the app was stopped, or before the wallet
    /// was restored from its seed, is found and not paid for again. So is a rotation that landed and
    /// that no call has given to its caller, because the app was ended, no node answered or another
    /// device sent it: the next one asked for is answered with it
    /// ([`KeyExchangeRequestOutcome::AlreadySent`]), whatever the host read before the call and however
    /// often the app was started since, and the
    /// one after that is a new one. A first request is also answered with one of an older type that
    /// was sent while the call waited.
    ///
    /// A rotation is refused with [`PlatformWalletError::ContactRequestNotFound`] where there is
    /// none to follow, with [`PlatformWalletError::KeyExchangeRequestsUsedUp`] once every account
    /// reference to the contact is used up, and at once with
    /// [`PlatformWalletError::PrivateContactRequestPending`] while another send or accept for the
    /// same contact runs.
    ///
    /// `crypto` holds the sender's recovery secret and signing key; `seed` supplies the spend
    /// authority and proves which shielded account is the sender's, which is bound if it is not.
    ///
    /// Everything refused before the payment is `NotSent`, with the errors of
    /// [`Self::send_key_exchange`] for the two identities' keys, the account's funds and an
    /// exchange still unconfirmed, and [`PlatformWalletError::PrivateContactRequestPending`]
    /// while an earlier request to the same contact is. A payment whose result is not known ends
    /// as that method's does. One that settled and whose request is not read back yet is
    /// `PrivateContactRequestPending` too, as sent: a later
    /// [`IdentityWallet::sync_private_contact_requests_v2`] reads it.
    ///
    /// The caller must not hold the wallet generation's lifecycle gate, as for
    /// [`Self::send_key_exchange`].
    ///
    /// # The evidence
    ///
    /// The request is one state transition, a private document create that appends the request
    /// and, where the request starts one, its key exchange
    /// ([`WriteStep::DashPayKeyExchangeContactRequest`]).
    /// [`KeyExchangeRequestOutcome::Sent`] comes with what the wait for that payment
    /// established. [`KeyExchangeRequestOutcome::AlreadySent`] has no step
    /// ([`WriteEvidence::none`]): the wallet had sent the request, and nothing was paid. That
    /// says that this call holds no result of a wait, not that nothing was ever sent.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_private_contact_request_v2<C, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        sender_id: &Identifier,
        recipient_id: &Identifier,
        intent: KeyExchangeRequestIntent,
        account_label: Option<String>,
        crypto: &C,
        prover: P,
    ) -> WalletResult<Written<KeyExchangeRequestOutcome>>
    where
        C: KeyExchangeWriterCryptoProvider + ContactCryptoProvider + Sync,
        P: OrchardProver + Send + Sync,
    {
        let request = self
            .start_contact_request(coordinator, sender_id, recipient_id, account_label, intent)
            .await?;
        Box::pin(self.pay_for_contact_request(coordinator, seed, account, request, crypto, prover))
            .await
    }

    /// Sends a first contact request from `sender_id` to `recipient_id`, the identity a scanned
    /// contact `code` names, as [`Self::send_private_contact_request_v2`] sends one, where
    /// [`IdentityWallet::contact_request_route`] says that it goes through a key exchange.
    ///
    /// `recipient_id` is who the user agreed to send to. The code holds a username, which is looked
    /// up here again: where it belongs to another identity by now, the request is refused with
    /// [`PlatformWalletError::ContactCodeRecipientMismatch`].
    ///
    /// The request carries a proof that it came from the code, where the code holds a key for requests
    /// through a key exchange. From a code for the older types it is sent without one. The request that
    /// is returned tells ([`ContactRequest::has_contact_code_proof`]). One already sent is the answer
    /// here too, with or without a proof as it was sent.
    ///
    /// Refused as `NotSent`, besides what that method refuses: a code that cannot be read or whose
    /// username resolves to no identity or to another one than `recipient_id`, before anything is
    /// paid or recorded, and a request that goes with one of the older types, which
    /// [`DashPayView::send_contact_request_from_qr`](crate::wallet::identity::DashPayView::send_contact_request_from_qr)
    /// sends.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_private_contact_request_v2_from_code<C, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        sender_id: &Identifier,
        recipient_id: &Identifier,
        code: &str,
        crypto: &C,
        prover: P,
    ) -> WalletResult<Written<KeyExchangeRequestOutcome>>
    where
        C: KeyExchangeWriterCryptoProvider + ContactCryptoProvider + Sync,
        P: OrchardProver + Send + Sync,
    {
        let through_exchange = ContactRequestRoute::KeyExchange;
        let (_, key) = self
            .identity()
            .dashpay()
            .read_scanned_code(sender_id, code, through_exchange, Some(recipient_id))
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let first = KeyExchangeRequestIntent::First;
        let request = self
            .start_contact_request(coordinator, sender_id, recipient_id, None, first)
            .await?
            .with_code_key(key);
        Box::pin(self.pay_for_contact_request(coordinator, seed, account, request, crypto, prover))
            .await
    }

    /// Accepts `request`, a contact request to one of this wallet's identities, of any type, with
    /// a request through a key exchange to its sender, sent and paid for as
    /// [`Self::send_private_contact_request_v2`] sends a first one. A request the wallet already
    /// sent to that identity, of any type, is adopted as the reply, and nothing is paid. The wallet
    /// looks for one again after it waited for its turn to send. Refused then with
    /// [`PlatformWalletError::ContactRequestNotFound`] when the request was dismissed meanwhile.
    ///
    /// The evidence is the reply's, as [`Self::send_private_contact_request_v2`] gives it: what the
    /// wait for its payment established, or no step where a request the wallet had sent was
    /// adopted as the reply. Where that request is a public one that this call's own proved
    /// reads of the sender's requests returned, its step says so
    /// ([`WriteStep::DashPayContactRequest`] with
    /// [`AbsentWait::EarlierResultAdopted`](crate::AbsentWait::EarlierResultAdopted)).
    pub async fn accept_contact_request_v2<C, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        request: &ContactRequest,
        crypto: &C,
        prover: P,
    ) -> WalletResult<Written<EstablishedContact>>
    where
        C: KeyExchangeWriterCryptoProvider + ContactCryptoProvider + Sync,
        P: OrchardProver + Send + Sync,
    {
        let reply = self.start_contact_reply(request)?;
        let read = self
            .identity()
            .dashpay()
            .reconcile_older_requests(&request.recipient_id, &request.sender_id, crypto)
            .await?;
        let accepted = Box::pin(self.accept_sending(request, reply, crypto, |reply| {
            Box::pin(self.pay_for_contact_request(
                coordinator,
                seed,
                account,
                reply,
                crypto,
                prover,
            ))
        }))
        .await?;
        Ok(adopted_if_read(accepted, &read))
    }

    /// Accepts `request` with `reply`, which `send` sends. The call runs until this returns: what an
    /// accept does after its reply was sent, such as building the account to pay the contact at,
    /// waits for the network and the signer too.
    pub(crate) async fn accept_sending<'a, C, Send, Sending>(
        &self,
        request: &ContactRequest,
        reply: ContactRequestToSend<'a>,
        crypto: &C,
        send: Send,
    ) -> WalletResult<Written<EstablishedContact>>
    where
        C: ContactCryptoProvider + Sync,
        Send: FnOnce(ContactRequestToSend<'a>) -> Sending,
        Sending: Future<Output = WalletResult<Written<KeyExchangeRequestOutcome>>>,
    {
        let _running = Arc::clone(&reply.running);
        self.identity()
            .dashpay()
            .accept_contact_request_replying_with(request, crypto, || async {
                Ok(send(reply).await?.map(|replied| match replied {
                    KeyExchangeRequestOutcome::Sent(_) => ReplyOutcome::Sent(None),
                    KeyExchangeRequestOutcome::AlreadySent(_) => ReplyOutcome::AlreadyReplied,
                }))
            })
            .await
            .map(|accepted| accepted.map(|accepted| accepted.contact))
    }

    /// How the latest contact requests between `identity_id`, an identity of this wallet, and
    /// `contact_id` went, and whether the identity can send another one through a key exchange
    /// ([`LatestContactRequests`] says what a host may conclude). Asks neither the network nor the
    /// signer: it is what the wallet tracks, as far as it has read, and a send reads on before it
    /// decides. [`PlatformWalletError::IdentityNotFound`] for an identity the wallet does not manage.
    ///
    /// A host that wants the state asks here, and never needs a send for it. As a send does, this
    /// first tries again to restore the wallet's private payments where that failed, and drops the
    /// holds of older private requests that are over. It may wait for the shielded store, which a
    /// scan can hold for a while.
    pub async fn latest_contact_requests(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        identity_id: &Identifier,
        contact_id: &Identifier,
    ) -> WalletResult<LatestContactRequests> {
        let dashpay = self.identity().dashpay();
        dashpay
            .private_payments_still_unrestored(identity_id)
            .await?;
        dashpay.release_discharged_private_requests().await?;
        let pair = (*identity_id, *contact_id);
        let running = self
            .shielded()
            .running_contact_requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(&pair);
        // In the order a send reads them: what is not saved any more has settled by then
        let saved: Vec<[u8; 32]> = {
            let store = coordinator.store().read().await;
            saved_key_exchange_requests(
                &*store,
                self.wallet_id(),
                SystemDataContract::Dashpay.id(),
            )?
        }
        .into_iter()
        .filter(|(sender, recipient, _)| (*sender, *recipient) == pair)
        .map(|(_, _, entry_hash)| entry_hash)
        .collect();
        let settled_at_height = self.key_exchange_settled_floor(coordinator).await?;
        let identity = self.identity();
        let mut latest = identity
            .latest_contact_requests(identity_id, contact_id, running, &saved, settled_at_height)
            .await?;
        if latest.rotation == RotationReadiness::ReferencesUsedUp {
            // The last one answers the next one asked for where nobody was told of it
            let (store, rotation) = (coordinator.store(), KeyExchangeRequestIntent::Rotation);
            let asked_for = identity
                .request_asked_for(store, identity_id, contact_id, rotation)
                .await?;
            if matches!(asked_for, RequestAskedFor::Rotation { sent_before: None }) {
                latest.rotation = RotationReadiness::Possible;
            }
        }
        Ok(latest)
    }

    async fn pay_for_contact_request<C, P>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        account: u32,
        request: ContactRequestToSend<'_>,
        crypto: &C,
        prover: P,
    ) -> WalletResult<Written<KeyExchangeRequestOutcome>>
    where
        C: KeyExchangeWriterCryptoProvider + ContactCryptoProvider + Sync,
        P: OrchardProver + Send + Sync,
    {
        let identity_account = self
            .bound_identity_account(coordinator, seed, request.sender_id)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let purpose = PrivateDocumentPurpose::ContactRequestThroughKeyExchange {
            sender: *request.sender_id,
            recipient: *request.recipient_id,
        };
        let sdk = self.sdk();
        let sources = ContactRequestSources {
            exchanges: sdk,
            identities: sdk,
            requests: sdk,
        };
        self.send_contact_request_through(
            coordinator,
            account,
            identity_account,
            request,
            crypto,
            sources,
            |targets, payment_started| async move {
                let _admission = self.admit_shielded_payment(coordinator).await?;
                let keyset = self
                    .derive_spend_keyset(seed, account)
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?;
                private_document_create_from_pool_waited(
                    &self.core().sdk,
                    coordinator.store(),
                    Some(self.persister()),
                    self.wallet_id(),
                    &keyset,
                    account,
                    PrivateDocumentAppend::ToTargets(targets),
                    purpose,
                    &payment_started,
                    coordinator.shielded_dispatch(),
                    &prover,
                )
                .await
            },
        )
        .await
    }

    /// The shielded account of `identity_id`'s slot, proved with `seed` to be the identity's and
    /// bound, so that the address a contact is given is one the wallet watches.
    async fn bound_identity_account(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        seed: &[u8],
        identity_id: &Identifier,
    ) -> WalletResult<u32> {
        if let Some(account) = self.prepared_shielded_identity_account(identity_id).await {
            if self.is_shielded_account_watched(account).await {
                return Ok(account);
            }
        }
        self.prepare_shielded_identity_address(seed, identity_id, coordinator)
            .await?;
        self.prepared_shielded_identity_account(identity_id)
            .await
            .ok_or(PlatformWalletError::ShieldedNotBound)
    }

    /// [`Self::decide_and_send_contact_request`], and the note that its caller has the answer. Without
    /// that note the next rotation would be answered with the same request again.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn send_contact_request_through<C, Pay, Paid>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        account: u32,
        identity_account: u32,
        new: ContactRequestToSend<'_>,
        crypto: &C,
        sources: ContactRequestSources<'_>,
        pay: Pay,
    ) -> WalletResult<Written<KeyExchangeRequestOutcome>>
    where
        C: KeyExchangeWriterCryptoProvider + ContactCryptoProvider + Sync,
        Pay: FnOnce(Vec<PrivateDocumentEntriesTarget>, PaymentStarted) -> Paid,
        Paid: Future<Output = Result<WaitResult, PlatformWalletError>>,
    {
        let _running = Arc::clone(&new.running);
        // An accept goes on after its reply, and gives its caller a contact, not a rotation
        let accepts = matches!(new.asked_for, RequestAskedFor::Reply);
        let outcome = Box::pin(self.decide_and_send_contact_request(
            coordinator,
            account,
            identity_account,
            new,
            crypto,
            sources,
            pay,
        ))
        .await?;
        if !accepts {
            self.identity()
                .note_contact_request_answered(coordinator.store(), outcome.value.request())
                .await;
        }
        Ok(outcome)
    }

    /// The send, with where it reads from and how it pays given. `pay` appends the entries of the
    /// targets it is handed, all or none, marks the payment started before anything it does may
    /// reach the network, and gives what the wait for that payment established ([`WaitResult`]),
    /// whose metadata holds the height of the block its result was proved at. It is called
    /// once, after everything that refuses a send has passed, with nothing held but the wallet's
    /// key exchange turn and the claim on the recipient.
    #[allow(clippy::too_many_arguments)]
    async fn decide_and_send_contact_request<C, Pay, Paid>(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        account: u32,
        identity_account: u32,
        new: ContactRequestToSend<'_>,
        crypto: &C,
        sources: ContactRequestSources<'_>,
        pay: Pay,
    ) -> WalletResult<Written<KeyExchangeRequestOutcome>>
    where
        C: KeyExchangeWriterCryptoProvider + ContactCryptoProvider + Sync,
        Pay: FnOnce(Vec<PrivateDocumentEntriesTarget>, PaymentStarted) -> Paid,
        Paid: Future<Output = Result<WaitResult, PlatformWalletError>>,
    {
        let ContactRequestToSend {
            sender_id,
            recipient_id,
            account_label,
            asked_for,
            code_key,
            running: _running,
        } = new;
        let ContactRequestSources {
            exchanges,
            identities,
            requests,
        } = sources;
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
                sender_id,
                recipient_id,
                crypto,
                exchanges,
                identities,
                false,
            )
            .await?;
        let identity = self.identity();
        // What was paid for before is in one of the three, whichever moment it settles at: read
        // in this order, a saved spend, else the block it settled at, else the store
        let saved = self.unconfirmed_contact_requests_v2(coordinator).await?;
        let settled_at_height = self.key_exchange_settled_floor(coordinator).await?;
        let own_keys = crypto
            .contact_request_v2_keys(identity_index)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let evidence = RequestEvidence {
            asked_for: &asked_for,
            saved: &saved,
            settled_at_height,
        };
        let mut first_read = None;
        let previous = loop {
            let read = identity
                .read_private_contact_requests_v2(requests, exchanges, crypto, first_read.as_ref())
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
            let report = &read.report;
            if report.wrapping_key_unavailable {
                return Err(PlatformWalletError::WalletLocked);
            }
            if report.unpersisted_identities.contains(sender_id) {
                return Err(PlatformWalletError::Persistence(
                    "a contact request read from the network was not stored".to_string(),
                )
                .before_dispatch());
            }
            match identity
                .judge_key_exchange_request(sender_id, recipient_id, &evidence)
                .await
            {
                Ok(KeyExchangeRequestVerdict::Pays { previous }) => break previous,
                Ok(KeyExchangeRequestVerdict::AlreadySent(sent)) => return Ok(already_sent(sent)),
                // A node may serve a bucket from the block before the latest, and an entry may have
                // been appended after the exchanges were counted
                Err(PlatformWalletError::KeyExchangeScanBehind { .. }) if first_read.is_none() => {
                    first_read = Some(read);
                }
                Err(error) => return Err(error.before_dispatch()),
            }
        };
        // After that: a request pending holds notes that are not in the balance, and an adopted one
        // needs none
        self.refuse_unfunded_key_exchange(coordinator, account)
            .await?;
        let prepared = identity
            .prepare_private_contact_request_v2(
                sender_id,
                recipient_id,
                previous.as_ref(),
                account_label,
                code_key.as_ref(),
                &own_keys,
                crypto,
                identity_account,
            )
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let (exchange_target, request) = match &established {
            Some(exchange) => {
                let shared_secret = identity
                    .key_exchange_secret_from(exchanges, sender_id, exchange, crypto)
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?;
                let place = identity
                    .next_request_place(sender_id, exchange)
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?;
                let request = identity
                    .seal_request_at(sender_id, &prepared, &place, &shared_secret)
                    .map_err(PlatformWalletError::before_dispatch)?;
                (None, request)
            }
            None => {
                let KeyExchangeToSend {
                    entry,
                    sent,
                    sealed_under_it,
                } = identity
                    .seal_key_exchange_to_send(
                        identities,
                        crypto,
                        identity_index,
                        &writer,
                        writer_proved_at,
                        recipient_id,
                        &now_ms,
                        |exchange| {
                            let place = RequestPlace {
                                exchange_id: exchange.exchange_id,
                                bucket: exchange.bucket,
                                counter: 0,
                            };
                            identity
                                .seal_request_at(
                                    sender_id,
                                    &prepared,
                                    &place,
                                    exchange.shared_secret,
                                )
                                .map_err(PlatformWalletError::before_dispatch)
                        },
                    )
                    .await?;
                (
                    Some(key_exchange_target(sent.bucket, entry)),
                    sealed_under_it,
                )
            }
        };
        identity
            .check_contact_shielded_address(&prepared.shielded_address)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let entry_hash = request.entry_hash;
        // Nothing is waited for between this and the payment
        let payment_started = PaymentStarted::default();
        let mut claim = match identity
            .claim_key_exchange_request(
                sender_id,
                recipient_id,
                &evidence,
                entry_hash,
                &payment_started,
            )
            .await
            .map_err(PlatformWalletError::before_dispatch)?
        {
            KeyExchangeRequestClaim::Claimed(claim) => claim,
            KeyExchangeRequestClaim::AlreadySent(sent) => return Ok(already_sent(sent)),
        };

        let targets = exchange_target
            .into_iter()
            .chain([request.target])
            .collect();
        let paid = match pay(targets, payment_started.clone()).await {
            Ok(paid) => paid,
            // Marked before anything that may reach the network: a payment that never was, such as
            // one whose record the shielded store did not save, sent nothing, whatever its error
            // says by itself
            Err(error) if !payment_started.is_marked() => {
                claim.release().await;
                return Err(error.before_dispatch());
            }
            Err(error) if error.payment_delivery() == PaymentDelivery::NotSent => {
                claim.release().await;
                return Err(error);
            }
            Err(error) => {
                claim.keep();
                return Err(error);
            }
        };
        // With nothing awaited since the payment returned: a send dropped while it reads the
        // request back still leaves the block the next one must have read to, and the hold
        let settled_at_height = paid.metadata.height;
        self.note_key_exchange_settled(settled_at_height);
        claim.settled_at(settled_at_height);
        claim.keep();
        let request = self
            .read_contact_request_back(
                sender_id,
                recipient_id,
                &entry_hash,
                crypto,
                exchanges,
                requests,
            )
            .await?;
        Ok(Written {
            value: KeyExchangeRequestOutcome::Sent(request),
            evidence: WriteEvidence::waited(WriteStep::DashPayKeyExchangeContactRequest, paid),
        })
    }

    /// Reads the request just paid for back from the store, a few times while the nodes asked do
    /// not show it, and returns it as the wallet tracks it. The payment's proof shows the notes
    /// spent, not the entry appended, so a request is recorded only once it is read.
    async fn read_contact_request_back<C>(
        &self,
        sender_id: &Identifier,
        recipient_id: &Identifier,
        entry_hash: &[u8; 32],
        crypto: &C,
        exchanges: &dyn KeyExchangeSource,
        requests: &dyn PrivateContactRequestV2Source,
    ) -> WalletResult<ContactRequest>
    where
        C: KeyExchangeWriterCryptoProvider + ContactCryptoProvider + Sync,
    {
        for attempt in 0..POST_SEND_READ_BACK_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(POST_SEND_READ_BACK_RETRY_DELAY).await;
            }
            if let Err(error) = self
                .identity()
                .sync_private_contact_requests_v2_from(requests, exchanges, crypto)
                .await
            {
                tracing::warn!(
                    attempt,
                    "a contact request was paid for; reading it back failed"
                );
                // The error can name where in a bucket an exchange is
                tracing::debug!(attempt, %error, "why reading it back failed");
            }
            let sent = self
                .identity()
                .sent_request_of_entry(sender_id, recipient_id, entry_hash)
                .await
                .map_err(PlatformWalletError::after_dispatch)?;
            if let Some(sent) = sent {
                return Ok(sent);
            }
        }
        Err(PlatformWalletError::PrivateContactRequestPending(*recipient_id).after_dispatch())
    }
}
