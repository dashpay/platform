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
//! - **What it carries.** No extended public key, and no auto-accept proof. Its account reference
//!   and the salt of its entry are `platform_encryption::ContactRequestV2Keys`', from keys the
//!   signer derives, and its Core address roots `provisional_contact_request_rules`'. The shielded
//!   address is the one way to pay the sender now, so a request without it is refused before
//!   anything is paid.
//! - **A rotation** is another request to the same contact, with the next version in its account
//!   reference, which gives the contact a fresh shielded address. The version numbers 16 requests;
//!   what follows the last is not decided.
//! - **What the wallet sent** is read back from the store, as everything written under an exchange
//!   is, and told from what the contact wrote in the same direction by the salt
//!   (`key_exchange_contacts`).
//!
//! A second send while the first is unresolved is refused: by the wallet's saved spends until the
//! payment settles, and then until the requests are read to the block it settled in
//! (`PlatformWallet::key_exchange_settled_floor`, which says what a restart leaves of that;
//! dashpay/platform#7030).

use dash_sdk::platform::dashpay::{
    private_contact_request_v2_reader, seal_private_contact_request_v2, AddressRoot,
    PrivateContactRequestV2, PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS,
    PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
};
use dash_sdk::platform::private_document_exchange::{
    ExchangeEntryMatch, ExchangeSecret, ExchangeTagKey,
};
use dpp::dashcore::hashes::sha256;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::prelude::Identifier;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentEntriesTarget;
use platform_encryption::{
    account_reference_version, ContactRequestV2Keys, KEY_EXCHANGE_SHARED_SECRET_LEN,
};

use super::contact_claim::ContactClaim;
use super::contact_shielded_address::ContactShieldedAddress;
use super::private_contact_requests::PaymentStarted;
use super::private_contact_requests_v2::{request_bucket, requests_read_with};
use super::provisional_contact_request_rules::provisional_address_roots;
use super::{dashpay_contract, IdentityWallet};
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::types::dashpay::contact_request::{
    key_exchange_address_reference, ContactRequest,
};
use crate::wallet::identity::{ExchangeWriter, PrivateContactRequestV2Contents, StoredKeyExchange};
use crate::WalletResult;

/// Which contact request through a key exchange a send is asked for. A wallet that was stopped
/// after a payment, or restored since, does not know whether an earlier send landed: the caller
/// says what it wants, and the wallet looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyExchangeRequestIntent {
    /// The first request to the contact. One already sent is the answer, and nothing is paid.
    First,
    /// Another request, after one already sent, which gives the contact a new shielded address.
    /// Paid for on every call, so refused while another call for the contact runs.
    Rotation,
}

/// What a send of a contact request through a key exchange came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyExchangeRequestOutcome {
    /// The request was paid for by this call and read back.
    Sent(ContactRequest),
    /// The wallet had sent this one before. Nothing was paid.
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

/// The account reference of the request to `recipient_id` after `previous`, the latest one sent:
/// the next version. `None` once there is none left.
fn next_request_account_reference(
    keys: &ContactRequestV2Keys,
    recipient_id: &Identifier,
    address_roots: &[AddressRoot; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS],
    previous: Option<&ContactRequest>,
) -> Option<u32> {
    let version = previous.map_or(0, |previous| {
        account_reference_version(previous.account_reference) + 1
    });
    keys.account_reference(
        recipient_id.as_bytes(),
        address_roots,
        DASHPAY_ACCOUNT_NUMBER,
        version,
    )
}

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
pub(crate) struct PreparedRequest {
    request: PrivateContactRequestV2,
    pub(crate) shielded_address: ContactShieldedAddress,
    keys: ContactRequestV2Keys,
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

fn channel_bucket(exchange: &StoredKeyExchange) -> WalletResult<u8> {
    u8::try_from(request_bucket(exchange.bucket)?).map_err(|_| {
        PlatformWalletError::InvalidIdentityData(format!(
            "{PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME} has more than 256 buckets"
        ))
    })
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Refuses a request from `sender_id` to `recipient_id` while one is paid for and unconfirmed
    /// ([`PlatformWalletError::PrivateContactRequestPending`]). `saved` are the
    /// `privateContactRequestV2` entries of the wallet's saved, unconfirmed spends, each with its
    /// bucket: the sender's own to that recipient is recognised by the tag keys the book keeps.
    /// One written together with its exchange is recognised by that exchange instead
    /// ([`Self::refuse_pending_key_exchange`]). An entry the book already holds landed.
    pub(crate) async fn refuse_pending_private_contact_request_v2(
        &self,
        sender_id: &Identifier,
        recipient_id: &Identifier,
        saved: &[(u16, Vec<u8>)],
    ) -> WalletResult<()> {
        if saved.is_empty() {
            return Ok(());
        }
        let mut reader = private_contact_request_v2_reader(&*dashpay_contract()?);
        reader.set_exchanges_read_to(u64::MAX);
        let info = self.core.ledger().read().await?;
        let book = info
            .identity_manager
            .managed_identity(sender_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender_id))?
            .key_exchanges();
        for exchange in book
            .exchanges()
            .values()
            .filter(|exchange| exchange.counterparty(sender_id) == *recipient_id)
        {
            let writer = request_writer(exchange, *sender_id)?;
            let bucket = channel_bucket(exchange)?;
            if let Some(tag_key) = book.tag_key(&writer) {
                reader.add_channel(
                    &ExchangeTagKey::from_bytes(*tag_key),
                    sender_id,
                    bucket,
                    book.highest_opened(&writer, bucket),
                );
            }
        }
        let pending = saved.iter().any(|(bucket, entry)| {
            !book.keeps_private_contact_request_v2_entry(&sha256::Hash::hash(entry).to_byte_array())
                && matches!(
                    reader.match_entry(*bucket, 0, entry),
                    ExchangeEntryMatch::Matched(_)
                )
        });
        if pending {
            return Err(PlatformWalletError::PrivateContactRequestPending(
                *recipient_id,
            ));
        }
        Ok(())
    }

    /// The latest request through a key exchange from `sender_id` to `recipient_id`, once the
    /// wallet has read every one: those of a payment settled at `settled_at_height`, the latest
    /// block one was, among them. Before that it is refused, retryably
    /// ([`PlatformWalletError::KeyExchangeScanBehind`]).
    pub(crate) async fn latest_sent_request(
        &self,
        sender_id: &Identifier,
        recipient_id: &Identifier,
        settled_at_height: u64,
    ) -> WalletResult<Option<ContactRequest>> {
        let info = self.core.ledger().read().await?;
        let managed = info
            .identity_manager
            .managed_identity(sender_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender_id))?;
        if requests_read_with(managed, recipient_id)?.is_none_or(|read| read < settled_at_height) {
            return Err(PlatformWalletError::KeyExchangeScanBehind { entries_left: 0 });
        }
        Ok(managed
            .dashpay()
            .outgoing_request(recipient_id)
            .filter(|request| request.came_through_key_exchange())
            .cloned())
    }

    /// Holds `recipient_id` for a request through a key exchange from `sender_id` about to be
    /// signed and paid for, against every other request to them. Refused while one of an older type
    /// is being sent or has no proved outcome, or the wallet cannot tell
    /// ([`PlatformWalletError::PrivateContactPaymentsNotRestored`]).
    pub(crate) async fn claim_key_exchange_request(
        &self,
        sender_id: &Identifier,
        recipient_id: &Identifier,
        payment_started: &PaymentStarted,
    ) -> WalletResult<ContactClaim> {
        if self
            .dashpay()
            .private_payments_still_unrestored(sender_id)
            .await?
        {
            return Err(PlatformWalletError::PrivateContactPaymentsNotRestored);
        }
        let mut info = self.core.ledger().write().await?;
        let managed = info
            .identity_manager
            .managed_identity_mut(sender_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender_id))?;
        let private_pending = managed.dashpay().private_reply_pending(recipient_id)
            || self
                .persister
                .private_pair_journaled(sender_id, recipient_id);
        let attempt = (!private_pending)
            .then(|| managed.claim_key_exchange_request(*recipient_id))
            .flatten()
            .ok_or(if private_pending {
                PlatformWalletError::PrivateContactRequestPending(*recipient_id)
            } else {
                PlatformWalletError::PublicContactRequestUnconfirmed(*recipient_id)
            })?;
        Ok(ContactClaim::through_key_exchange(
            &self.core,
            *sender_id,
            *recipient_id,
            attempt,
            payment_started,
        ))
    }

    /// Notes that the request the wallet holds `recipient_id` for is the entry of `entry_hash`:
    /// reading it settles the hold.
    pub(crate) async fn note_claimed_request_entry(
        &self,
        sender_id: &Identifier,
        recipient_id: &Identifier,
        entry_hash: [u8; 32],
    ) -> WalletResult<()> {
        self.core
            .ledger()
            .write()
            .await?
            .identity_manager
            .managed_identity_mut(sender_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender_id))?
            .note_key_exchange_request_entry(recipient_id, entry_hash);
        Ok(())
    }

    /// The request from `sender_id` to `recipient_id` after `previous`, the latest one sent, with
    /// the shielded address of `identity_account`, the sender's own shielded account as the seed
    /// proved it. Refused, with nothing signed or paid, when that account is not bound
    /// ([`PlatformWalletError::ShieldedNotBound`]): the contact would have no way to pay. Refused
    /// too once every account reference to the contact is used up.
    pub(crate) async fn prepare_private_contact_request_v2(
        &self,
        sender_id: &Identifier,
        recipient_id: &Identifier,
        previous: Option<&ContactRequest>,
        account_label: Option<String>,
        keys: ContactRequestV2Keys,
        identity_account: u32,
    ) -> WalletResult<PreparedRequest> {
        let address_roots = provisional_address_roots();
        let account_reference =
            next_request_account_reference(&keys, recipient_id, &address_roots, previous)
                .ok_or_else(|| {
                    PlatformWalletError::InvalidParameter(format!(
                        "every contact request through a key exchange that {sender_id} can send \
                         to {recipient_id} was sent: the versions of its account reference are \
                         used up"
                    ))
                })?;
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
            auto_accept_proof: None,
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
        let channel_bucket = channel_bucket(exchange)?;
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
        prepared: &PreparedRequest,
        place: &RequestPlace,
        shared_secret: &[u8; KEY_EXCHANGE_SHARED_SECRET_LEN],
    ) -> WalletResult<SealedRequest> {
        let contract = dashpay_contract()?;
        let payload = prepared.request.to_payload(&contract)?;
        let salt = prepared.keys.entry_salt(
            &place.exchange_id,
            place.bucket,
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
                bucket: request_bucket(place.bucket)?,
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
