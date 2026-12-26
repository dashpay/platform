//! DashPay private contact requests through a key exchange (`privateContactRequestV2`, DashPay
//! v4, protocol version 16).
//!
//! Two identities that share a key exchange write each other contact requests as entries of
//! version 2 of the private document envelope, keyed by that exchange
//! ([`crate::platform::private_document_exchange`]). An entry's contents are encrypted and it
//! names neither identity; the contract, the type and the bucket of an append are public, and
//! the node serving a wallet's reads can link the wallet's exchanges to both identities, as
//! `docs/protocol/key-exchange.md` ("What the serving node learns") says.
//!
//! Two conventions every client follows, which the chain does not check:
//!
//! - **The bucket.** Every entry written under an exchange, by either party, goes to the
//!   exchange's own bucket ([`private_contact_request_v2_bucket`]): the initiator's row and the
//!   recipient's column of the key exchange contract's 256, which DashPay v4's 256 buckets take
//!   as they are. A writer seals there, and a reader follows both directions there
//!   ([`add_private_contact_request_v2_channels`]). A reader reads the same 31 bucket numbers it
//!   reads for exchanges, in DashPay's own store, not only the buckets of the exchanges it keeps
//!   ([`private_contact_request_v2_buckets_to_read`]), so the buckets it asks for do not tell
//!   which of them hold its exchanges. A reader that asks for a page of each on every read
//!   shows the serving node those bucket numbers on every read, where the exchange reads page
//!   only buckets whose counts moved.
//! - **Paying.** A request carries 16 script tree roots ([`PrivateContactRequestV2::address_roots`]);
//!   an address pays to `OP_2 <root>`. A payer pays the lowest root it has not seen paid yet,
//!   then, once all 16 are paid, one chosen uniformly at random for each payment
//!   ([`private_contact_request_v2_root_to_pay`]).
//!
//! The `OP_2 <root>` output is not active on mainnet or testnet yet (dashpay/dips#202), and until
//! it is, anyone can spend one. So no root is given out to pay, whatever it holds
//! ([`AddressRootNotPayable`]). A request's optional `shieldedAddress` is a separate destination, paid on Platform from
//! the shielded pool, and does not wait for it.
//!
//! The SDK carries `accountReference` and `autoAcceptProof` as the wallet gives them: how a
//! wallet derives them for a request without an extended public key is the wallet's.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use dapi_grpc::platform::v0::ResponseMetadata;
use dpp::dashcore::key::rand::{CryptoRng, RngCore};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::document_type::encode_private_document_payload;
use dpp::data_contract::DataContract;
use dpp::platform_value::{BinaryData, Identifier, Value};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use platform_encryption::PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN;
use zeroize::Zeroizing;

use dpp::version::feature_initial_protocol_versions::KEY_EXCHANGE_CONTRACT_INITIAL_PROTOCOL_VERSION;

use super::private_contact_request::PRIVATE_CONTACT_REQUEST_SHIELDED_ADDRESS_LEN;
use crate::platform::private_document_entries::{
    PrivateDocumentEntries, PrivateDocumentEntriesQuery,
};
use crate::platform::private_document_exchange::{
    seal_private_document_with_exchange, ExchangeChannelId, ExchangeDocumentReader,
    ExchangeDocumentRequest, ExchangeDocumentSealError, ExchangeSecret, ExchangeTagKey,
};
use crate::platform::private_document_scan::{
    read_private_document_payload, validate_private_document_properties,
};
use crate::platform::{Fetch, ProtocolRequirement};
use crate::{Error, Sdk};

/// The DashPay document type of private contact requests through a key exchange.
pub const PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME: &str = "privateContactRequestV2";
/// How many script tree roots a request carries (`addressRoots` is exactly this many).
pub const PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS: usize = 16;
/// The bytes of one script tree root.
pub const PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOT_LEN: usize = 32;

const ACCOUNT_REFERENCE: &str = "accountReference";
const ADDRESS_ROOTS: &str = "addressRoots";
const ACCOUNT_LABEL: &str = "accountLabel";
const AUTO_ACCEPT_PROOF: &str = "autoAcceptProof";
const SHIELDED_ADDRESS: &str = "shieldedAddress";

/// One script tree root, paid as `OP_2 <root>`.
pub type AddressRoot = [u8; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOT_LEN];

/// What a private contact request through a key exchange carries, in the clear inside its
/// entry.
#[derive(Clone, PartialEq, Eq)]
pub struct PrivateContactRequestV2 {
    /// The account reference of the sender's account the recipient pays to, as the wallet
    /// derives it.
    pub account_reference: u32,
    /// The script tree roots of the 16 Core post-quantum addresses the recipient pays the
    /// sender to, in order.
    pub address_roots: [AddressRoot; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS],
    /// A label for the account, at most 63 UTF-8 bytes.
    pub account_label: Option<String>,
    /// An auto-accept proof, 38 to 102 bytes.
    pub auto_accept_proof: Option<Vec<u8>>,
    /// The Orchard address the recipient pays this contact to privately.
    pub shielded_address: Option<[u8; PRIVATE_CONTACT_REQUEST_SHIELDED_ADDRESS_LEN]>,
}

// The roots and the shielded address are the sender's payment destinations: a log that kept
// them would link the payments, so only their presence is printed
impl fmt::Debug for PrivateContactRequestV2 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrivateContactRequestV2")
            .field("account_reference", &self.account_reference)
            .field("account_label", &self.account_label)
            .field("auto_accept_proof", &self.auto_accept_proof.is_some())
            .field("shielded_address", &self.shielded_address.is_some())
            .finish_non_exhaustive()
    }
}

impl PrivateContactRequestV2 {
    /// The request as the type's properties. Their bounds are the schema's, which sealing
    /// checks with dpp's document validation.
    pub fn to_properties(&self) -> BTreeMap<String, Value> {
        let mut properties = BTreeMap::from([
            (
                ACCOUNT_REFERENCE.to_string(),
                Value::U32(self.account_reference),
            ),
            (
                ADDRESS_ROOTS.to_string(),
                Value::Bytes(self.address_roots.concat()),
            ),
        ]);
        if let Some(label) = &self.account_label {
            properties.insert(ACCOUNT_LABEL.to_string(), Value::Text(label.clone()));
        }
        if let Some(proof) = &self.auto_accept_proof {
            properties.insert(AUTO_ACCEPT_PROOF.to_string(), Value::Bytes(proof.clone()));
        }
        if let Some(address) = &self.shielded_address {
            properties.insert(SHIELDED_ADDRESS.to_string(), Value::Bytes(address.to_vec()));
        }
        properties
    }

    /// What the request's entry opens to (`ExchangeEntryOutcome::Opened`): the type's properties of
    /// `contract` (DashPay v4), encoded, without the envelope's version, length or padding.
    pub fn to_payload(&self, contract: &DataContract) -> Result<Zeroizing<Vec<u8>>, Error> {
        let document_type = contract
            .document_type_for_name(PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME)
            .map_err(ProtocolError::from)?;
        Ok(Zeroizing::new(encode_private_document_payload(
            document_type,
            self.to_properties(),
        )?))
    }

    /// Checks the request against the type's schema in `contract`, as sealing does: for a writer
    /// that signs or pays for something else before it seals. The reason is given when refused.
    pub fn validate(
        &self,
        contract: &DataContract,
        platform_version: &PlatformVersion,
    ) -> Result<(), String> {
        validate_private_document_properties(
            contract,
            PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
            &self.to_properties(),
            platform_version,
        )
    }

    /// The request the type's `properties` hold: exactly 16 roots, a `shieldedAddress` of 43
    /// bytes when present, and no property the type does not declare. The schema's other bounds,
    /// the account label's length and the auto-accept proof's size among them, are not checked
    /// here: [`Self::from_payload`] checks them first. A caller reading properties directly
    /// checks them first, or gets a request holding the values it passed.
    pub fn from_properties(mut properties: BTreeMap<String, Value>) -> Result<Self, Error> {
        let invalid = |message: String| {
            Error::Generic(format!(
                "private contact request through a key exchange: {message}"
            ))
        };
        // An absent optional property may read back as null. A null under any other name is
        // left for the unknown property check below.
        properties.retain(|name, value| {
            !(value.is_null()
                && [ACCOUNT_LABEL, AUTO_ACCEPT_PROOF, SHIELDED_ADDRESS].contains(&name.as_str()))
        });
        let mut take_bytes = |name: &str| -> Result<Option<Vec<u8>>, Error> {
            properties
                .remove(name)
                .map(|value| {
                    value
                        .into_binary_bytes()
                        .map_err(|error| invalid(format!("{name}: {error}")))
                })
                .transpose()
        };
        let roots = take_bytes(ADDRESS_ROOTS)?
            .ok_or_else(|| invalid(format!("{ADDRESS_ROOTS} is missing")))?;
        let auto_accept_proof = take_bytes(AUTO_ACCEPT_PROOF)?;
        let shielded_address = take_bytes(SHIELDED_ADDRESS)?;
        let account_reference = properties
            .remove(ACCOUNT_REFERENCE)
            .ok_or_else(|| invalid(format!("{ACCOUNT_REFERENCE} is missing")))?
            .to_integer::<u32>()
            .map_err(|error| invalid(format!("{ACCOUNT_REFERENCE}: {error}")))?;
        let account_label = properties
            .remove(ACCOUNT_LABEL)
            .map(|value| {
                value
                    .into_text()
                    .map_err(|error| invalid(format!("{ACCOUNT_LABEL}: {error}")))
            })
            .transpose()?;
        if let Some(name) = properties.keys().next() {
            return Err(invalid(format!("unknown property {name}")));
        }

        let roots_len = roots.len();
        if roots_len
            != PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS
                * PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOT_LEN
        {
            return Err(invalid(format!(
                "{ADDRESS_ROOTS} is {roots_len} bytes, not {} roots of {} bytes",
                PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS,
                PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOT_LEN
            )));
        }
        let (chunks, _) = roots.as_chunks::<PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOT_LEN>();
        let address_roots: [AddressRoot; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS] =
            std::array::from_fn(|index| chunks[index]);
        let shielded_address = shielded_address
            .map(|bytes| {
                <[u8; PRIVATE_CONTACT_REQUEST_SHIELDED_ADDRESS_LEN]>::try_from(bytes.as_slice())
                    .map_err(|_| {
                        invalid(format!(
                            "{SHIELDED_ADDRESS} is {} bytes, not {PRIVATE_CONTACT_REQUEST_SHIELDED_ADDRESS_LEN}",
                            bytes.len()
                        ))
                    })
            })
            .transpose()?;
        Ok(Self {
            account_reference,
            address_roots,
            account_label,
            auto_accept_proof,
            shielded_address,
        })
    }

    /// The request an opened entry's `payload` holds (`ExchangeEntryOutcome::Opened`): decoded
    /// as the type's properties of `contract` (DashPay v4), checked against its schema, then
    /// read as [`Self::from_properties`] reads them.
    pub fn from_payload(
        contract: &DataContract,
        payload: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        let properties = read_private_document_payload(
            contract,
            PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
            payload,
            platform_version,
        )
        .map_err(|error| {
            Error::Generic(format!(
                "private contact request through a key exchange: {error}"
            ))
        })?;
        Self::from_properties(properties)
    }
}

/// How many buckets `contract`'s `privateContactRequestV2` store has.
fn request_buckets(contract: &DataContract) -> Result<u16, Error> {
    let document_type = contract
        .document_type_for_name(PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME)
        .map_err(|error| {
            Error::InvalidRequest(format!(
                "contract {} has no {PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME}: {error}",
                contract.id()
            ))
        })?;
    let config = document_type.private_document().ok_or_else(|| {
        Error::InvalidRequest(format!(
            "{PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME} of contract {} is not private",
            contract.id()
        ))
    })?;
    Ok(config.buckets())
}

/// The bucket of `contract`'s `privateContactRequestV2` store an exchange's requests go to, in
/// both directions: the exchange's own bucket, `exchange_bucket` (the bucket of the key exchange
/// contract its entry was appended to), modulo the type's buckets. DashPay v4 has 256, so it is
/// the exchange's bucket itself. Refused as [`Error::InvalidRequest`] when the contract has no
/// such private type.
pub fn private_contact_request_v2_bucket(
    contract: &DataContract,
    exchange_bucket: u8,
) -> Result<u16, Error> {
    Ok(u16::from(exchange_bucket) % request_buckets(contract)?)
}

/// The buckets of `contract`'s `privateContactRequestV2` store a wallet reads: `scan_buckets`
/// reduced to the type's buckets, once each. Pass the buckets the wallet reads for exchanges
/// (`key_exchange::key_exchange_buckets_to_scan`, the union over its identities), not only
/// those of the exchanges it keeps: every kept exchange's bucket is among them, and reading all
/// of them does not tell the serving node which hold the wallet's exchanges. Register channels
/// only for the exchanges the wallet keeps ([`add_private_contact_request_v2_channels`]).
pub fn private_contact_request_v2_buckets_to_read(
    contract: &DataContract,
    scan_buckets: impl IntoIterator<Item = u8>,
) -> Result<BTreeSet<u16>, Error> {
    let buckets = request_buckets(contract)?;
    Ok(scan_buckets
        .into_iter()
        .map(|scan_bucket| u16::from(scan_bucket) % buckets)
        .collect())
}

/// Seals `request` from `writer_id` (one of the exchange's two parties) into one entry of
/// `contract`'s `privateContactRequestV2` store, keyed by `exchange`, for the exchange's own
/// bucket ([`private_contact_request_v2_bucket`] of `exchange_bucket`), at the writer's
/// `counter` there: its next one after reading the bucket to the current height
/// (`ExchangeDocumentReader::next_counter` of its own channel). `salt` is the one the sender's
/// `platform_encryption::ContactRequestV2Keys::entry_salt` gives for the exchange, the bucket, the
/// counter and the SHA-256 of [`PrivateContactRequestV2::to_payload`]: with any other, the sender's
/// own wallet does not take the request for its own. The same request sealed again at the same
/// counter is the same entry. Seal only once a proof shows the exchange appended.
///
/// Refused as `seal_private_document_with_exchange` refuses: a contract without the private
/// type, or properties its schema refuses (a field out of its bounds).
#[allow(clippy::too_many_arguments)]
pub fn seal_private_contact_request_v2(
    contract: &DataContract,
    exchange: ExchangeSecret,
    exchange_bucket: u8,
    writer_id: Identifier,
    counter: u64,
    request: &PrivateContactRequestV2,
    salt: &[u8; PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN],
    platform_version: &PlatformVersion,
) -> Result<BinaryData, ExchangeDocumentSealError> {
    // A contract without the type is refused by the seal itself, as its own error
    let bucket = private_contact_request_v2_bucket(contract, exchange_bucket)
        .unwrap_or(u16::from(exchange_bucket));
    let properties = request.to_properties();
    seal_private_document_with_exchange(
        &ExchangeDocumentRequest {
            contract,
            document_type_name: PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
            bucket,
            writer_id,
            counter,
            properties: &properties,
        },
        exchange,
        salt,
        platform_version,
    )
}

/// A reader of `contract`'s `privateContactRequestV2` store, following no channel yet.
///
/// Add the channels of every exchange read through some height
/// ([`add_private_contact_request_v2_channels`]), then set that height
/// ([`ExchangeDocumentReader::set_exchanges_read_to`]): until then the reader judges no entry
/// appended above height 0 (`ExchangeEntryMatch::NotYet`), since its exchange may not be read
/// yet.
pub fn private_contact_request_v2_reader(contract: &DataContract) -> ExchangeDocumentReader {
    ExchangeDocumentReader::new(contract.id(), PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME)
}

/// The two channels of one exchange in a reader of `privateContactRequestV2`
/// ([`add_private_contact_request_v2_channels`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrivateContactRequestV2Channels {
    /// The owner's own requests: their highest counter gives the owner's next one there.
    pub own: ExchangeChannelId,
    /// The counterparty's requests to the owner.
    pub counterparty: ExchangeChannelId,
}

/// Has `reader` follow both directions of `exchange` in the exchange's own bucket of
/// `contract`'s `privateContactRequestV2` store: the requests `counterparty_id` writes to
/// `owner_id`, and the owner's own, whose highest counter gives its next one. Each starts past
/// the highest counter of it already opened there (`None` for none). Only tag keys are kept:
/// the exchange is handed over again to open an entry that matched. Refused as
/// [`Error::InvalidRequest`] when the contract has no such private type.
#[allow(clippy::too_many_arguments)]
pub fn add_private_contact_request_v2_channels(
    reader: &mut ExchangeDocumentReader,
    contract: &DataContract,
    exchange: ExchangeSecret,
    exchange_bucket: u8,
    owner_id: &Identifier,
    counterparty_id: &Identifier,
    highest_opened_own: Option<u64>,
    highest_opened_counterparty: Option<u64>,
) -> Result<PrivateContactRequestV2Channels, Error> {
    let bucket = u8::try_from(private_contact_request_v2_bucket(
        contract,
        exchange_bucket,
    )?)
    .map_err(|_| {
        Error::InvalidRequest(format!(
            "{PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME} has more than 256 buckets"
        ))
    })?;
    let contract_id = contract.id();
    let channel = |reader: &mut ExchangeDocumentReader, writer_id: &Identifier, highest| {
        let tag_key = ExchangeTagKey::derive(
            exchange,
            &contract_id,
            PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
            writer_id,
        );
        reader.add_channel(&tag_key, writer_id, bucket, highest)
    };
    Ok(PrivateContactRequestV2Channels {
        own: channel(reader, owner_id, highest_opened_own),
        counterparty: channel(reader, counterparty_id, highest_opened_counterparty),
    })
}

/// Whether Dash Core checks a signature where an `OP_2 <root>` output is spent. It does not yet on
/// mainnet or testnet: the rule comes with the deployment `pqai` (dashpay/dips#202).
///
/// One switch for two things, which must not go on separately. Setting it to `true`:
///
/// - gives payers a contact's address roots to pay ([`private_contact_request_v2_root_to_pay`]), and
/// - makes the wallet send its contact requests through a key exchange wherever both identities hold
///   the keys for one, and one of DashPay's older types otherwise. Until then it prefers the older
///   types, the only ones that give a key Dash Core can pay.
///
/// It holds for every network at once. Set it only in a release whose wallet can watch, pay and
/// spend these outputs, once the deployment is active: before that anyone can spend such an output.
pub const ROOT_OUTPUTS_ARE_ACTIVE: bool = false;

/// Why no root of a request can be paid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AddressRootNotPayable {
    /// To a node that does not know the output type yet, such an output needs no signature: whoever
    /// sees it can spend it. This holds for every root, also for one the contact has the keys of.
    #[error("Dash Core does not protect an output to a contact's address root yet: anyone could spend it")]
    OutputNotActive,
    /// The request gives no Core address: its roots are zeros, as in those sent before wallets
    /// derived them. Nobody has a key for one.
    #[error("the contact request gives no Core address to pay")]
    NoAddress,
}

/// The root to pay next of a contact's 16, by the convention every client shares: the lowest root
/// not paid yet, and once all 16 are paid, one chosen uniformly at random for each payment.
/// `paid[i]` is whether the payer's wallet has seen an output paying root `i` (`OP_2 <root>`), in
/// the mempool or on chain: the payer's wallet fills it from what it has seen paid to the contact's
/// addresses, its own payments and any other. `rng` must be a cryptographically secure random
/// number generator.
///
/// **Refused for every root today** ([`AddressRootNotPayable::OutputNotActive`]). Take the root to
/// pay from here and from nowhere else, so that the refusal holds until Dash Core activates the
/// output, and the one of a zero root ([`AddressRootNotPayable::NoAddress`]) after that.
pub fn private_contact_request_v2_root_to_pay<R: RngCore + CryptoRng>(
    roots: &[AddressRoot; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS],
    paid: &[bool; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS],
    rng: &mut R,
) -> Result<AddressRoot, AddressRootNotPayable> {
    root_to_pay(ROOT_OUTPUTS_ARE_ACTIVE, roots, paid, rng)
}

fn root_to_pay<R: RngCore + CryptoRng>(
    outputs_are_active: bool,
    roots: &[AddressRoot; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS],
    paid: &[bool; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS],
    rng: &mut R,
) -> Result<AddressRoot, AddressRootNotPayable> {
    if !outputs_are_active {
        return Err(AddressRootNotPayable::OutputNotActive);
    }
    // 16 divides 2^32, so the remainder of a uniform u32 is uniform
    let root = roots
        .iter()
        .zip(paid)
        .find_map(|(root, paid)| (!paid).then_some(*root))
        .unwrap_or_else(|| {
            roots[rng.next_u32() as usize % PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS]
        });
    if root == [0; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOT_LEN] {
        return Err(AddressRootNotPayable::NoAddress);
    }
    Ok(root)
}

/// The gRPC method a page of the store is read with.
const GET_PRIVATE_DOCUMENT_ENTRIES_METHOD: &str = "get_private_document_entries";

impl Sdk {
    /// A proved page of bucket `bucket` of the `privateContactRequestV2` store of the DashPay
    /// contract `contract_id`, from `start_position`: its entries in append order, each with
    /// the height and time of the block that appended it, and the bucket's count as of the
    /// page's proof (`total_count`). A reader reads on from the position after the page's last
    /// entry until it reaches that count.
    ///
    /// The page is verified against the contract the context provider holds; a provider that
    /// holds none with the type is given it first ([`Sdk::fetch_private_document_contract`]).
    /// Below protocol version 16, where the type does not exist yet, the call is refused with
    /// [`Error::ProtocolVersionNotActive`] before any store is read: the SDK may first ask the
    /// network which version it runs.
    ///
    /// The request names the bucket, so the node that serves it learns which buckets a reader
    /// reads: read the buckets [`private_contact_request_v2_buckets_to_read`] gives, the bucket
    /// numbers the reader's exchange reads select, so the buckets asked for do not tell which
    /// hold its exchanges. A reader that asks for each of them on every read shows them on every
    /// read, where the exchange reads page only buckets whose counts moved.
    pub async fn fetch_private_contact_request_v2_page(
        &self,
        contract_id: Identifier,
        bucket: u16,
        start_position: u64,
    ) -> Result<PrivateDocumentEntries, Error> {
        self.fetch_private_contact_request_v2_page_with_metadata(
            contract_id,
            bucket,
            start_position,
        )
        .await
        .map(|(page, _)| page)
    }

    /// [`Self::fetch_private_contact_request_v2_page`] with the metadata of the block the page is
    /// proved at. The page holds every entry appended up to that block that its positions reach,
    /// so a writer that read to its end knows what it has not written up to there.
    pub async fn fetch_private_contact_request_v2_page_with_metadata(
        &self,
        contract_id: Identifier,
        bucket: u16,
        start_position: u64,
    ) -> Result<(PrivateDocumentEntries, ResponseMetadata), Error> {
        self.establish_protocol_requirement(
            ProtocolRequirement {
                protocol_version: KEY_EXCHANGE_CONTRACT_INITIAL_PROTOCOL_VERSION,
                method: GET_PRIVATE_DOCUMENT_ENTRIES_METHOD,
                feature: Some("private contact requests through a key exchange"),
            },
            None,
        )
        .await?;
        self.fetch_private_document_contract(
            contract_id,
            PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
        )
        .await?;
        let query = PrivateDocumentEntriesQuery::new(
            contract_id,
            PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
            start_position,
        )
        .in_bucket(bucket);
        let (page, metadata) =
            PrivateDocumentEntries::fetch_with_metadata(self, query, None).await?;
        let page = page.ok_or_else(|| {
            Error::Generic(format!(
                "no page of bucket {bucket} of the private contact requests through a key \
                 exchange from position {start_position}"
            ))
        })?;
        Ok((page, metadata))
    }
}

#[cfg(all(test, feature = "dashpay-contract"))]
#[path = "private_contact_request_v2_tests.rs"]
mod tests;
