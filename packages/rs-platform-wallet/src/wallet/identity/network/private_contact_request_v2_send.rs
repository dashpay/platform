//! Writing a DashPay private contact request through a key exchange
//! (`privateContactRequestV2`, protocol version 16): what the wallet checks and builds before
//! `PlatformWallet::send_private_contact_request_v2` pays for it.
//!
//! - **One payment.** Where the two identities keep an exchange that still takes documents, the
//!   request is written under it. Where they keep none, a new exchange and the request go into
//!   one transition: both land in one block or neither does, for one bundle's fee
//!   (`docs/protocol/key-exchange.md`, "What the chain stores"). If a key the exchange names is
//!   disabled right before that block, both readers refuse the exchange and the request with
//!   it, and the fee is spent.
//! - **What it carries.** No extended public key. The 16 Core address roots are all zero
//!   ([`PRIVATE_CONTACT_REQUEST_V2_NO_ADDRESS_ROOTS`]): the output type they are for is not
//!   active. So the shielded address is the one way to pay the sender, and a request without it
//!   is refused before anything is paid.
//! - **A rotation** is another request to the same contact. Each takes the next account
//!   reference, which gives the contact a fresh shielded address.
//! - **What the wallet sent** is read back from the store, as everything written under an
//!   exchange is. The counterparty holds the exchange's secret too and can write in the
//!   sender's direction, so an entry there counts as sent only when it carries the shielded
//!   address the wallet derives for that contact and reference, which nobody else can compute.
//!   The counterparty can repeat an address once it was given it: of the entries with one
//!   reference the first appended counts, and the latest request is the one with the highest
//!   reference, not the one appended last.
//!
//! A second send while the first is unresolved is refused: by the wallet's saved spends until the
//! payment settles, and then until the buckets are read to the block it settled in
//! (`PlatformWallet::key_exchange_settled_floor`, which says what a restart leaves of that;
//! dashpay/platform#7030).

use dash_sdk::platform::dashpay::{
    private_contact_request_v2_bucket, private_contact_request_v2_reader,
    seal_private_contact_request_v2, PrivateContactRequestV2,
    PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME, PRIVATE_CONTACT_REQUEST_V2_NO_ADDRESS_ROOTS,
};
use dash_sdk::platform::private_document_exchange::{
    ExchangeEntryMatch, ExchangeSecret, ExchangeTagKey,
};
use dpp::dashcore::hashes::sha256;
use dpp::dashcore::key::rand::rngs::StdRng;
use dpp::dashcore::key::rand::{RngCore, SeedableRng};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::prelude::Identifier;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentEntriesTarget;
use platform_encryption::{KEY_EXCHANGE_SHARED_SECRET_LEN, PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN};

use super::contact_shielded_address::ContactShieldedAddress;
use super::{
    dashpay_contract, AutoAcceptProofSource, IdentityWallet, PrivateContactRequestV2SyncReport,
};
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::crypto::auto_accept::sign_auto_accept_proof;
use crate::wallet::identity::types::dashpay::contact_request::{
    key_exchange_address_reference, ContactRequest,
};
use crate::wallet::identity::{ExchangeWriter, StoredKeyExchange};
use crate::WalletResult;

/// A request built for its recipient, before it is sealed.
pub(crate) struct PreparedPrivateContactRequestV2 {
    pub(crate) request: PrivateContactRequestV2,
    pub(crate) shielded_address: ContactShieldedAddress,
}

/// The exchange a request is written under, and where the writer's requests stand in it.
pub(crate) struct ExchangeToWriteUnder<'a> {
    pub(crate) bucket: u8,
    pub(crate) shared_secret: &'a [u8; KEY_EXCHANGE_SHARED_SECRET_LEN],
    /// The writer's next counter there: 0 under a new exchange.
    pub(crate) counter: u64,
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

fn request_bucket(exchange: &StoredKeyExchange) -> WalletResult<u8> {
    let bucket = private_contact_request_v2_bucket(&*dashpay_contract()?, exchange.bucket)
        .map_err(PlatformWalletError::Sdk)?;
    u8::try_from(bucket).map_err(|_| {
        PlatformWalletError::InvalidIdentityData(format!(
            "{PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME} has more than 256 buckets"
        ))
    })
}

/// The account reference of the next request after `tracked`, the latest one sent to the contact:
/// one more than a request through a key exchange, and 0 for the first of those, or 1 where a
/// request of an older type took 0. It is the sender's own count, read by nobody else.
fn next_account_reference(tracked: Option<&ContactRequest>) -> u32 {
    match tracked {
        Some(tracked) if tracked.came_through_key_exchange() => {
            tracked.account_reference.wrapping_add(1)
        }
        Some(tracked) if tracked.account_reference == 0 => 1,
        _ => 0,
    }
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
            let bucket = request_bucket(exchange)?;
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

    /// Refuses a request from `sender_id` to `recipient_id` while one the wallet paid for before may
    /// be in the store and not in what it tracks ([`PlatformWalletError::KeyExchangeScanBehind`],
    /// retryable). `report` is of the reading just done, and `settled_at_height` the latest block
    /// such a payment was settled at: the exchanges, and the buckets of those the two have, must be
    /// read to it. Refused as well when the host did not store a request it read, which the wallet
    /// then does not track.
    pub(crate) async fn refuse_unread_private_contact_request_v2(
        &self,
        sender_id: &Identifier,
        recipient_id: &Identifier,
        report: &PrivateContactRequestV2SyncReport,
        settled_at_height: u64,
    ) -> WalletResult<()> {
        if report.unpersisted_identities.contains(sender_id) {
            return Err(PlatformWalletError::Persistence(
                "a contact request read from the network was not stored".to_string(),
            )
            .before_dispatch());
        }
        let info = self
            .core
            .ledger()
            .read()
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let book = info
            .identity_manager
            .managed_identity(sender_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender_id))?
            .key_exchanges();
        let mut read = !report.identities_replaced.contains(sender_id)
            && book.exchanges_read_to() >= Some(settled_at_height);
        let mut entries_left = 0;
        for exchange in book
            .exchanges()
            .values()
            .filter(|exchange| exchange.counterparty(sender_id) == *recipient_id)
        {
            let bucket = u16::from(request_bucket(exchange)?);
            read &= report.buckets_read_to.get(&bucket) >= Some(&settled_at_height);
            entries_left += report.entries_not_served.get(&bucket).unwrap_or(&0);
        }
        if !read {
            return Err(PlatformWalletError::KeyExchangeScanBehind { entries_left });
        }
        Ok(())
    }

    /// The next request from `sender_id` to `recipient_id`, with the shielded address of
    /// `identity_account`, the sender's own shielded account as the seed proved it. Refused, with
    /// nothing signed or paid, when that account is not bound
    /// ([`PlatformWalletError::ShieldedNotBound`]): the contact would have no way to pay.
    pub(crate) async fn prepare_private_contact_request_v2(
        &self,
        sender_id: &Identifier,
        recipient_id: &Identifier,
        account_label: Option<String>,
        auto_accept_proof: &AutoAcceptProofSource,
        identity_account: u32,
    ) -> WalletResult<PreparedPrivateContactRequestV2> {
        let account_reference = {
            let info = self.core.ledger().read().await?;
            next_account_reference(
                info.identity_manager
                    .managed_identity(sender_id)
                    .ok_or(PlatformWalletError::IdentityNotFound(*sender_id))?
                    .dashpay()
                    .outgoing_request(recipient_id),
            )
        };
        let auto_accept_proof = match auto_accept_proof {
            AutoAcceptProofSource::None => None,
            AutoAcceptProofSource::Provided(proof) => Some(proof.clone()),
            AutoAcceptProofSource::SignWithKey { secret_key, expiry } => {
                Some(sign_auto_accept_proof(
                    secret_key,
                    sender_id,
                    recipient_id,
                    account_reference,
                    *expiry,
                ))
            }
        };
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
            address_roots: PRIVATE_CONTACT_REQUEST_V2_NO_ADDRESS_ROOTS,
            account_label,
            auto_accept_proof,
            shielded_address: Some(shielded_address.address),
        };
        // Sealing checks it too, but only once a new exchange has been signed for the request
        request
            .validate(&*dashpay_contract()?, self.core.sdk.version())
            .map_err(PlatformWalletError::InvalidParameter)?;
        Ok(PreparedPrivateContactRequestV2 {
            request,
            shielded_address,
        })
    }

    /// The counter `sender_id`'s next request under `exchange` takes: past every one of its own
    /// the book has opened there.
    pub(crate) async fn next_private_contact_request_v2_counter(
        &self,
        sender_id: &Identifier,
        exchange: &StoredKeyExchange,
    ) -> WalletResult<u64> {
        let writer = request_writer(exchange, *sender_id)?;
        let bucket = request_bucket(exchange)?;
        let info = self.core.ledger().read().await?;
        Ok(info
            .identity_manager
            .managed_identity(sender_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender_id))?
            .key_exchanges()
            .highest_opened(&writer, bucket)
            .map_or(0, |highest| highest.saturating_add(1)))
    }

    /// Seals `request` from `sender_id` under `exchange`, with a fresh salt, for the store it is
    /// appended to.
    pub(crate) fn seal_private_contact_request_v2_to_send(
        &self,
        sender_id: &Identifier,
        request: &PrivateContactRequestV2,
        exchange: ExchangeToWriteUnder<'_>,
    ) -> WalletResult<PrivateDocumentEntriesTarget> {
        let contract = dashpay_contract()?;
        let mut salt = [0u8; PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN];
        StdRng::try_from_os_rng()
            .map_err(PlatformWalletError::identity_failure(
                "the OS RNG failed while sealing a private contact request",
            ))?
            .fill_bytes(&mut salt);
        let entry = seal_private_contact_request_v2(
            &contract,
            ExchangeSecret::new(exchange.shared_secret),
            exchange.bucket,
            *sender_id,
            exchange.counter,
            request,
            &salt,
            self.core.sdk.version(),
        )
        .map_err(|error| {
            PlatformWalletError::InvalidIdentityData(format!(
                "the private contact request was not sealed: {error}"
            ))
        })?;
        Ok(PrivateDocumentEntriesTarget {
            data_contract_id: contract.id(),
            document_type_name: PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME.to_string(),
            bucket: private_contact_request_v2_bucket(&contract, exchange.bucket)
                .map_err(PlatformWalletError::Sdk)?,
            entries: vec![entry],
        })
    }

    /// Whether `address` is the one this wallet gives `contact_id` in `owner_id`'s request of
    /// `account_reference` through a key exchange. Only a holder of the account's viewing key can
    /// derive it, so the first entry to carry it is the wallet's own. `false` too while the account is not bound.
    pub(crate) async fn is_own_contact_address(
        &self,
        owner_id: &Identifier,
        contact_id: &Identifier,
        account_reference: u32,
        account: u32,
        address: &[u8; 43],
    ) -> bool {
        self.operations
            .contact_shielded_addresses
            .account_keys(account)
            .await
            .is_some_and(|keys| {
                keys.contact_address(
                    owner_id.as_bytes(),
                    contact_id.as_bytes(),
                    key_exchange_address_reference(account_reference),
                )
                .to_raw_address_bytes()
                    == *address
            })
    }

    /// The tracked request from `sender_id` to `recipient_id`, when it came through a key
    /// exchange. One of an older type is adopted before a reply gets here
    /// (`DashPayView::reconcile_older_requests`).
    pub(crate) async fn sent_private_contact_request_v2(
        &self,
        sender_id: &Identifier,
        recipient_id: &Identifier,
    ) -> WalletResult<Option<ContactRequest>> {
        let info = self.core.ledger().read().await?;
        Ok(info
            .identity_manager
            .managed_identity(sender_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender_id))?
            .dashpay()
            .outgoing_request(recipient_id)
            .filter(|request| request.came_through_key_exchange())
            .cloned())
    }
}
