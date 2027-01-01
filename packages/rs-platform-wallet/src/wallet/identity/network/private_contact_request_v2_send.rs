//! Writing a DashPay contact request through a key exchange (`privateContactRequestV2`, protocol
//! version 16): what the wallet checks and builds before
//! `PlatformWallet::send_private_contact_request_v2` pays for it.
//!
//! - **One payment.** Where the two identities keep an exchange that still takes documents, the
//!   request is written under it. Where they keep none, a new exchange and the request go into
//!   one transition: both land in one block or neither does, for one bundle's fee
//!   (`docs/protocol/key-exchange.md`, "What the chain stores"). If a key the exchange names is
//!   disabled right before that block, both readers refuse the exchange and the request with
//!   it, and the fee is spent.
//! - **What it carries.** No extended public key. An auto-accept proof only when it is sent from a
//!   scanned contact code that holds a key for one (`contact_code`). Its account reference
//!   and the salt of its entry are `platform_encryption::ContactRequestV2Keys`', from keys the
//!   signer derives. Its Core address roots are those of its version, which the signer derives too
//!   (`dpp::identity::dashpay_address_roots`): no wallet pays them yet. The shielded
//!   address is the one way to pay the sender now, so a request without it is refused before
//!   anything is paid.
//! - **A rotation** is another request to the same contact, with the next version in its account
//!   reference, which gives the contact a fresh shielded address. The version numbers 16 requests;
//!   what follows the last is not decided. While an earlier one has landed and no call has given it
//!   to its caller, the next one asked for is the same wish, not a new one: the request that landed
//!   is its answer, and nothing is paid ([`RequestAskedFor`]), however often the app was started again
//!   before the user asked: the shielded store keeps that nobody was told of it
//!   (`shielded::untold_rotations`). A wallet restored from its phrase, or whose shielded store was
//!   deleted, does not have that.
//! - **What the wallet sent** is read back from the store, as everything written under an exchange
//!   is, and told from what the contact wrote in the same direction by the salt
//!   (`key_exchange_contacts`).
//!
//! A second send while the first is unresolved is refused: by the wallet's saved spends until the
//! payment settles, and then until the requests are read to the block it settled in
//! (`PlatformWallet::key_exchange_settled_floor`, which the shielded store keeps over a restart).
//! Whether a call pays is decided once, after everything it waited for, in
//! the lock that holds the contact for it ([`IdentityWallet::claim_key_exchange_request`]).

use dash_sdk::platform::dashpay::{
    private_contact_request_v2_reader, seal_private_contact_request_v2, PrivateContactRequestV2,
    PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
};
use dash_sdk::platform::private_document_exchange::{
    ExchangeEntryMatch, ExchangeSecret, ExchangeTagKey,
};
use dpp::dashcore::hashes::sha256;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::prelude::Identifier;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentEntriesTarget;
use platform_encryption::{ContactRequestV2Keys, KEY_EXCHANGE_SHARED_SECRET_LEN};

use super::contact_claim::ContactClaim;
use super::contact_request_standing::{
    are_requests_read, next_request_version, refuse_unsettled_request,
};
use super::contact_shielded_address::ContactShieldedAddress;
use super::key_exchange_contacts::pair_of;
use super::private_contact_requests::PaymentStarted;
use super::private_contact_requests_v2::request_bucket;
use super::{dashpay_contract, IdentityWallet, KeyExchangeCryptoProvider};
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::crypto::auto_accept::KeyExchangeCodeKey;
use crate::wallet::identity::state::managed_identity::same_request;
use crate::wallet::identity::types::dashpay::contact_request::{
    key_exchange_address_reference, ContactRequest,
};
use crate::wallet::identity::{
    ExchangeWriter, ManagedIdentity, PrivateContactRequestV2Contents, StoredKeyExchange,
};
use crate::wallet::persister::SharedShieldedStore;
use crate::WalletResult;

/// Which contact request through a key exchange a send is asked for. A wallet that was stopped
/// after a payment, or restored since, does not know whether an earlier send landed: the caller
/// says what it wants, and the wallet looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyExchangeRequestIntent {
    /// The first request to the contact. One already sent is the answer, and nothing is paid.
    First,
    /// Another request, after the latest one the user was told of, which gives the contact new
    /// addresses. One that was sent and that no call has given to its caller is the answer, and
    /// nothing is paid: the user may not know of it, so the two are one wish. It does not matter
    /// whether the wallet reads it during the call or read it before. The call after that pays.
    /// Refused while another call for the contact runs.
    Rotation,
}

/// The request a call asks for, against the one the wallet tracked as sent to the contact when the
/// call was made.
///
/// A call waits, for the wallet's turn to send and for what it reads, and a request to the contact
/// can be sent or read back meanwhile. One the user did not know of when they asked is what they
/// asked for, whichever type it has. One they did know of answers no rotation, and no first request
/// that is to take the place of one of an older type.
#[derive(Debug)]
pub(crate) enum RequestAskedFor {
    /// The first one. It may take the place of one of an older type, sent before.
    First { sent_before: Option<ContactRequest> },
    /// The reply that accepts the contact's request: any request to them is it.
    Reply,
    /// Another one, after the one sent before. `None` where nobody was told of that one: it is the
    /// one asked for then.
    Rotation { sent_before: Option<ContactRequest> },
}

impl RequestAskedFor {
    /// Whether `sent`, the request the wallet tracks now, is the one asked for. A rotation waits
    /// while a later request may still land (`later_may_land`): that one would be.
    fn is_answered_by(&self, sent: &ContactRequest, later_may_land: bool) -> bool {
        let is_new = |before: &Option<ContactRequest>| {
            before
                .as_ref()
                .is_none_or(|before| !same_request(before, sent))
        };
        match self {
            Self::First { sent_before } => sent.came_through_key_exchange() || is_new(sent_before),
            Self::Reply => true,
            Self::Rotation { sent_before } => !later_may_land && is_new(sent_before),
        }
    }
}

/// What a call that has its turn is judged by, with what the wallet holds at that moment.
pub(crate) struct RequestEvidence<'a> {
    pub(crate) asked_for: &'a RequestAskedFor,
    /// The `privateContactRequestV2` entries of the wallet's saved, unconfirmed spends, each with
    /// its bucket.
    pub(crate) saved: &'a [(u16, Vec<u8>)],
    /// The latest block a payment was settled at.
    pub(crate) settled_at_height: u64,
}

/// What a call comes to ([`IdentityWallet::judge_key_exchange_request`]).
pub(crate) enum KeyExchangeRequestVerdict {
    /// This request is the one asked for: nothing is paid.
    AlreadySent(ContactRequest),
    /// Nothing the wallet holds answers the call or stands in its way: it pays for the request after
    /// `previous`, the latest one sent through a key exchange.
    Pays { previous: Option<ContactRequest> },
}

/// What a call that was about to pay comes to ([`IdentityWallet::claim_key_exchange_request`]).
pub(crate) enum KeyExchangeRequestClaim {
    /// Another request turned out to be the one asked for: nothing is paid.
    AlreadySent(ContactRequest),
    /// The contact is held: the call pays now.
    Claimed(ContactClaim),
}

/// What a send of a contact request through a key exchange came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyExchangeRequestOutcome {
    /// The request was paid for by this call and read back.
    Sent(ContactRequest),
    /// The wallet had sent this one, which may be of one of DashPay's older types. Nothing was
    /// paid.
    AlreadySent(ContactRequest),
}

impl KeyExchangeRequestOutcome {
    /// The request the contact has.
    pub fn request(&self) -> &ContactRequest {
        match self {
            Self::Sent(request) | Self::AlreadySent(request) => request,
        }
    }
}

/// The one DashPay account of an identity the wallet uses: the account number its requests give.
const DASHPAY_ACCOUNT_NUMBER: u32 = 0;

/// Where an entry of a request sits: what names it, whoever writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RequestPlace {
    /// The id of the exchange it is written under.
    pub(crate) exchange_id: [u8; 32],
    /// The bucket of the exchange, which its requests go to.
    pub(crate) bucket: u8,
    /// The writer's counter there: 0 for the first under an exchange.
    pub(crate) counter: u64,
}

/// A request built for its recipient, before it is sealed.
pub(crate) struct PreparedRequest<'a> {
    request: PrivateContactRequestV2,
    pub(crate) shielded_address: ContactShieldedAddress,
    keys: &'a ContactRequestV2Keys,
}

/// A request sealed for the store it is appended to.
pub(crate) struct SealedRequest {
    pub(crate) target: PrivateDocumentEntriesTarget,
    /// The SHA-256 of its entry, by which the wallet knows it once it is read back.
    pub(crate) entry_hash: [u8; 32],
}

fn request_writer(
    exchange: &StoredKeyExchange,
    writer_id: Identifier,
) -> WalletResult<ExchangeWriter> {
    Ok(ExchangeWriter {
        initiator_id: exchange.initiator_id,
        exchange_id: exchange.exchange_id,
        contract_id: dashpay_contract()?.id(),
        document_type_name: PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME.to_string(),
        writer_id,
    })
}

/// The bucket of DashPay's store that the requests under an exchange of `exchange_bucket` lie in, as
/// their tags, keys and salts take it.
fn channel_bucket(exchange_bucket: u8) -> WalletResult<u8> {
    u8::try_from(request_bucket(exchange_bucket)?).map_err(|_| {
        PlatformWalletError::InvalidIdentityData(format!(
            "{PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME} has more than 256 buckets"
        ))
    })
}

/// Whether one of `saved`, the `privateContactRequestV2` entries of the wallet's saved, unconfirmed
/// spends, each with its bucket, is a request from `managed` to `recipient_id` that may still land.
/// The sender's own to that recipient is recognised by the tag keys the book keeps. One written
/// together with its exchange is recognised by that exchange instead
/// ([`IdentityWallet::refuse_pending_key_exchange`]). An entry the book already holds landed.
pub(super) fn saved_request_may_land(
    managed: &ManagedIdentity,
    recipient_id: &Identifier,
    saved: &[(u16, Vec<u8>)],
) -> WalletResult<bool> {
    if saved.is_empty() {
        return Ok(false);
    }
    let sender_id = managed.id();
    let book = managed.key_exchanges();
    let mut reader = private_contact_request_v2_reader(&*dashpay_contract()?);
    reader.set_exchanges_read_to(u64::MAX);
    for exchange in book
        .exchanges()
        .values()
        .filter(|exchange| exchange.counterparty(&sender_id) == *recipient_id)
    {
        let writer = request_writer(exchange, sender_id)?;
        let bucket = channel_bucket(exchange.bucket)?;
        if let Some(tag_key) = book.tag_key(&writer) {
            reader.add_channel(
                &ExchangeTagKey::from_bytes(*tag_key),
                &sender_id,
                bucket,
                book.highest_opened(&writer, bucket),
            );
        }
    }
    Ok(saved.iter().any(|(bucket, entry)| {
        !book.keeps_private_contact_request_v2_entry(&sha256::Hash::hash(entry).to_byte_array())
            && matches!(
                reader.match_entry(*bucket, 0, entry),
                ExchangeEntryMatch::Matched(_)
            )
    }))
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// What a call made now asks for with `intent`, for a request from `sender_id` to
    /// `recipient_id`. `store` says whether anyone was told of the request sent before. It is asked
    /// after the wallet's state, never before: a row is written before its rotation is tracked, so
    /// none that is tracked is missed (`shielded::untold_rotations`).
    pub(crate) async fn request_asked_for(
        &self,
        store: &SharedShieldedStore,
        sender_id: &Identifier,
        recipient_id: &Identifier,
        intent: KeyExchangeRequestIntent,
    ) -> WalletResult<RequestAskedFor> {
        let sent_before = {
            let info = self.core.ledger().read().await?;
            info.identity_manager
                .managed_identity(sender_id)
                .and_then(|managed| managed.dashpay().outgoing_request(recipient_id))
                .cloned()
        };
        if intent == KeyExchangeRequestIntent::First {
            return Ok(RequestAskedFor::First { sent_before });
        }
        let untold = match &sent_before {
            Some(sent) if sent.came_through_key_exchange() => store
                .read()
                .await
                .is_rotation_untold(self.core.wallet_id, &pair_of(sent), sent.account_reference)?,
            _ => false,
        };
        Ok(RequestAskedFor::Rotation {
            sent_before: sent_before.filter(|_| !untold),
        })
    }

    /// Whether a call for a request from `sender_id` to `recipient_id` pays, as far as the wallet can
    /// tell now ([`Self::judge`]). Asked before the signer is, so that an answer costs no signature
    /// and no funds. It holds nothing: [`Self::claim_key_exchange_request`] judges again.
    pub(crate) async fn judge_key_exchange_request(
        &self,
        sender_id: &Identifier,
        recipient_id: &Identifier,
        evidence: &RequestEvidence<'_>,
    ) -> WalletResult<KeyExchangeRequestVerdict> {
        // Tries a restore that is owed again, and drops the holds that are over. What is left is judged
        self.dashpay()
            .private_payments_still_unrestored(sender_id)
            .await?;
        self.release_finished_key_exchange_requests().await?;
        let info = self.core.ledger().read().await?;
        let managed = info
            .identity_manager
            .managed_identity(sender_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender_id))?;
        self.judge(managed, recipient_id, evidence)
    }

    /// Decides whether a call pays for the request of the entry of `entry_hash`, and if so holds
    /// `recipient_id` for it, against every other request to them.
    ///
    /// This is the last step before the payment. A call waits for its turn, for the signer, for the
    /// shielded store and for the network, and what was true of the pair before any of them may not
    /// be any more. So it is judged here ([`Self::judge`]), after all of them, in the one lock that
    /// takes the hold. While the payment is proved and sent, the hold keeps it true.
    ///
    /// The sealed request needs no second look: a call that pays follows the request it was made
    /// after ([`RequestAskedFor`]), which is the one it was sealed after.
    pub(crate) async fn claim_key_exchange_request(
        &self,
        sender_id: &Identifier,
        recipient_id: &Identifier,
        evidence: &RequestEvidence<'_>,
        entry_hash: [u8; 32],
        payment_started: &PaymentStarted,
    ) -> WalletResult<KeyExchangeRequestClaim> {
        let mut info = self.core.ledger().write().await?;
        let managed = info
            .identity_manager
            .managed_identity_mut(sender_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender_id))?;
        if let KeyExchangeRequestVerdict::AlreadySent(sent) =
            self.judge(managed, recipient_id, evidence)?
        {
            return Ok(KeyExchangeRequestClaim::AlreadySent(sent));
        }
        let attempt = managed
            .claim_key_exchange_request(*recipient_id, entry_hash)
            .ok_or(PlatformWalletError::PrivateContactRequestPending(
                *recipient_id,
            ))?;
        Ok(KeyExchangeRequestClaim::Claimed(
            ContactClaim::through_key_exchange(
                &self.core,
                *sender_id,
                *recipient_id,
                attempt,
                payment_started,
            ),
        ))
    }

    /// Judges a call for a request from `managed` to `recipient_id` by what the wallet holds now. The
    /// first and the third step are the two rules a host's question is answered by
    /// ([`Self::latest_contact_requests`]):
    ///
    /// 1. Every request the sender sent is read and tracked ([`are_requests_read`]): those of a
    ///    payment settled at `settled_at_height` among them, and none the book keeps is later than the
    ///    one tracked. Before that the call is refused, retryably
    ///    ([`PlatformWalletError::KeyExchangeScanBehind`]).
    /// 2. The request the wallet tracks as sent, of any type, may be the one asked for
    ///    ([`RequestAskedFor`]).
    /// 3. Nothing to the contact is unsettled, of any type ([`refuse_unsettled_request`]): one of
    ///    `saved` may still land, a request of an older type may be being sent or have no proved
    ///    outcome, or the wallet cannot tell.
    /// 4. A rotation follows a request through a key exchange, and a reply a request of the
    ///    contact's, which the user may have dismissed since
    ///    ([`PlatformWalletError::ContactRequestNotFound`]).
    fn judge(
        &self,
        managed: &ManagedIdentity,
        recipient_id: &Identifier,
        evidence: &RequestEvidence<'_>,
    ) -> WalletResult<KeyExchangeRequestVerdict> {
        let RequestEvidence {
            asked_for,
            saved,
            settled_at_height,
        } = evidence;
        if !are_requests_read(managed, recipient_id, *settled_at_height)? {
            return Err(PlatformWalletError::KeyExchangeScanBehind { entries_left: 0 });
        }
        let dashpay = managed.dashpay();
        let may_land = saved_request_may_land(managed, recipient_id, saved)?;
        let sent = dashpay.outgoing_request(recipient_id);
        if let Some(sent) = sent.filter(|sent| asked_for.is_answered_by(sent, may_land)) {
            return Ok(KeyExchangeRequestVerdict::AlreadySent(sent.clone()));
        }
        refuse_unsettled_request(managed, &self.persister, recipient_id, may_land)?;
        let previous = sent.filter(|sent| sent.came_through_key_exchange());
        let follows_nothing = match asked_for {
            RequestAskedFor::First { .. } => false,
            RequestAskedFor::Reply => dashpay.incoming_request(recipient_id).is_none(),
            RequestAskedFor::Rotation { .. } => previous.is_none(),
        };
        if follows_nothing {
            return Err(PlatformWalletError::ContactRequestNotFound(*recipient_id));
        }
        Ok(KeyExchangeRequestVerdict::Pays {
            previous: previous.cloned(),
        })
    }

    /// Notes that a call gives `sent` to its caller, so that the next rotation is a new request. The
    /// caller returns `sent` with nothing awaited after this. A call dropped before, or a store that
    /// does not take it, leaves the row: the next rotation is answered with `sent` once more, and
    /// nothing is paid for it.
    pub(crate) async fn note_contact_request_answered(
        &self,
        store: &SharedShieldedStore,
        sent: &ContactRequest,
    ) {
        if !sent.came_through_key_exchange() {
            return;
        }
        let _lifecycle = self.core.generation_payment_guard().await;
        if !self.core.is_current_generation().await {
            return;
        }
        let told = store.read().await.note_rotation_told(
            self.core.wallet_id,
            &pair_of(sent),
            sent.account_reference,
        );
        if let Err(error) = told {
            tracing::warn!(%error, "a contact request told of is still noted as not told");
        }
    }

    /// The request from `sender_id` to `recipient_id` after `previous`, the latest one sent, with
    /// the shielded address of `identity_account`, the sender's own shielded account as the seed
    /// proved it. Refused, with nothing signed or paid, when that account is not bound
    /// ([`PlatformWalletError::ShieldedNotBound`]): the contact would have no way to pay. Refused
    /// too once every account reference to the contact is used up
    /// ([`PlatformWalletError::KeyExchangeRequestsUsedUp`]), before `crypto` is asked for anything.
    ///
    /// The Core addresses it gives are those of its version (`address_roots`), from the signer. They
    /// come before the account reference, whose mask hashes them. The wallet does not watch them,
    /// and no wallet pays them yet (`dash_sdk::platform::dashpay::AddressRootNotPayable`).
    ///
    /// `code_key`, that of a scanned contact code, gives it the proof that it came from the code.
    ///
    /// Nothing here is random: the same request made again is the same one.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn prepare_private_contact_request_v2<'a, C>(
        &self,
        sender_id: &Identifier,
        recipient_id: &Identifier,
        previous: Option<&ContactRequest>,
        account_label: Option<String>,
        code_key: Option<&KeyExchangeCodeKey>,
        keys: &'a ContactRequestV2Keys,
        crypto: &C,
        identity_account: u32,
    ) -> WalletResult<PreparedRequest<'a>>
    where
        C: KeyExchangeCryptoProvider + Sync,
    {
        let used_up = || PlatformWalletError::KeyExchangeRequestsUsedUp {
            sender: *sender_id,
            recipient: *recipient_id,
        };
        let version = next_request_version(previous).ok_or_else(used_up)?;
        let address_roots = crypto
            .contact_request_v2_address_roots(
                DASHPAY_ACCOUNT_NUMBER,
                sender_id,
                recipient_id,
                version,
            )
            .await?;
        let account_reference = keys
            .account_reference(
                recipient_id.as_bytes(),
                &address_roots,
                DASHPAY_ACCOUNT_NUMBER,
                version,
            )
            .ok_or_else(used_up)?;
        let shielded_address = self
            .contact_shielded_address_of_account(
                sender_id,
                recipient_id,
                key_exchange_address_reference(account_reference),
                identity_account,
            )
            .await?
            .ok_or(PlatformWalletError::ShieldedNotBound)?;
        let request = PrivateContactRequestV2 {
            account_reference,
            address_roots,
            account_label,
            auto_accept_proof: code_key
                .map(|key| key.proof(sender_id, recipient_id, account_reference)),
            shielded_address: Some(shielded_address.address),
        };
        // Sealing checks it too, but only once a new exchange has been signed for the request
        request
            .validate(&*dashpay_contract()?, self.core.sdk.version())
            .map_err(PlatformWalletError::InvalidParameter)?;
        Ok(PreparedRequest {
            request,
            shielded_address,
            keys,
        })
    }

    /// Where `sender_id`'s next request under `exchange` goes: past every one in its direction the
    /// book has opened there.
    pub(crate) async fn next_request_place(
        &self,
        sender_id: &Identifier,
        exchange: &StoredKeyExchange,
    ) -> WalletResult<RequestPlace> {
        let writer = request_writer(exchange, *sender_id)?;
        let channel_bucket = channel_bucket(exchange.bucket)?;
        let info = self.core.ledger().read().await?;
        let counter = info
            .identity_manager
            .managed_identity(sender_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender_id))?
            .key_exchanges()
            .highest_opened(&writer, channel_bucket)
            .map_or(0, |highest| highest.saturating_add(1));
        Ok(RequestPlace {
            exchange_id: exchange.exchange_id,
            bucket: exchange.bucket,
            counter,
        })
    }

    /// Seals `prepared` from `sender_id` at `place`, under the exchange of `shared_secret`.
    pub(crate) fn seal_request_at(
        &self,
        sender_id: &Identifier,
        prepared: &PreparedRequest<'_>,
        place: &RequestPlace,
        shared_secret: &[u8; KEY_EXCHANGE_SHARED_SECRET_LEN],
    ) -> WalletResult<SealedRequest> {
        let contract = dashpay_contract()?;
        let payload = prepared.request.to_payload(&contract)?;
        let stored_in = channel_bucket(place.bucket)?;
        let salt = prepared.keys.entry_salt(
            &place.exchange_id,
            stored_in,
            place.counter,
            &sha256::Hash::hash(&payload).to_byte_array(),
        );
        let entry = seal_private_contact_request_v2(
            &contract,
            ExchangeSecret::new(shared_secret),
            place.bucket,
            *sender_id,
            place.counter,
            &prepared.request,
            &salt,
            self.core.sdk.version(),
        )
        .map_err(|error| {
            PlatformWalletError::InvalidIdentityData(format!(
                "the private contact request was not sealed: {error}"
            ))
        })?;
        Ok(SealedRequest {
            entry_hash: sha256::Hash::hash(entry.as_slice()).to_byte_array(),
            target: PrivateDocumentEntriesTarget {
                data_contract_id: contract.id(),
                document_type_name: PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME.to_string(),
                bucket: u16::from(stored_in),
                entries: vec![entry],
            },
        })
    }

    /// The request of the entry of `entry_hash`, which the wallet paid for, once it is read back
    /// and tracked as the one from `sender_id` to `recipient_id`.
    pub(crate) async fn sent_request_of_entry(
        &self,
        sender_id: &Identifier,
        recipient_id: &Identifier,
        entry_hash: &[u8; 32],
    ) -> WalletResult<Option<ContactRequest>> {
        let info = self.core.ledger().read().await?;
        let managed = info
            .identity_manager
            .managed_identity(sender_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender_id))?;
        let landed = managed
            .key_exchanges()
            .private_contact_requests_v2()
            .values()
            .find(|stored| stored.entry_hash == *entry_hash)
            .and_then(|stored| match &stored.contents {
                PrivateContactRequestV2Contents::Request(request) => Some(request),
                PrivateContactRequestV2Contents::Rejected(_) => None,
            });
        Ok(landed.and_then(|landed| {
            managed
                .dashpay()
                .outgoing_request(recipient_id)
                .filter(|tracked| {
                    tracked.came_through_key_exchange()
                        && tracked.account_reference == landed.account_reference
                })
                .cloned()
        }))
    }
}
