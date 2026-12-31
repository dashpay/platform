//! Object types that can be retrieved from proofs.
//!
//! Some DAPI requests return response types that are not defined in the Dash Platform Protocol,
//! like [GetIdentityBalanceRequest](dapi_grpc::platform::v0::GetIdentityBalanceRequest) which returns [`u64`].
//! In this case, the [FromProof](crate::FromProof) trait is implemented for dedicated object type
//! defined in this module.
//!
//! Binary serialization under `mocks` is for locally generated fixtures. Those
//! formats explicitly retain ordinary decoding for foreign Core types; network
//! responses go through the proof verification and request conversion paths.

/// Blocks of the Platform chain and the state transitions in them
pub mod blocks;
/// Contract fee shares: one identity's holding with what says what it is owed, and the holders
/// of a contract, paged.
pub mod contract_fee_shares;
/// Contract groups: a group's information, its members and the groups a contract is in
pub mod contract_groups;
/// Contract moderation query results
pub mod contract_moderation;
/// Data contracts by range (the paginated contract enumeration)
pub mod data_contracts_by_range;
/// The current versions of data contracts
pub mod data_contracts_latest_versions;
/// The state of a yes/no vote poll and a masternode's answer on one
pub mod emergency_switches;
/// Evonode status
pub mod evonode_status;
/// Groups
pub mod groups;
/// Remaining budgets of identity keys
pub mod identity_keys_remaining_budgets;
/// Identity token balance
pub mod identity_token_balance;
/// A page of the entries of a private document type's store
pub mod private_document_entries;
/// Token contract info
pub mod token_contract_info;
/// Token info
pub mod token_info;
/// Token status
pub mod token_status;
pub mod yes_no_vote_polls;

use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use dpp::block::block_info::BlockInfo;
use dpp::core_types::validator_set::ValidatorSet;
use dpp::data_contract::document_type::{DecodedValueBudget, DocumentType};
use dpp::fee::Credits;
use dpp::platform_value::Value;
use dpp::prelude::{AddressNonce, IdentityNonce, TimestampMillis};
use dpp::tokens::token_pricing_schedule::TokenPricingSchedule;
use dpp::version::PlatformVersion;
pub use dpp::version::ProtocolVersionVoteCount;
use dpp::voting::contender_structs::{Contender, ContenderWithSerializedDocument};
use dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
use dpp::voting::vote_info_storage::contested_document_vote_poll_winner_info::ContestedDocumentVotePollWinnerInfo;
use dpp::voting::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll;
use dpp::voting::vote_polls::VotePoll;
use dpp::voting::votes::resource_vote::ResourceVote;
use dpp::{
    block::{
        epoch::EpochIndex, extended_epoch_info::ExtendedEpochInfo,
        finalized_epoch_info::FinalizedEpochInfo,
    },
    dashcore::ProTxHash,
    document::Document,
    identity::KeyID,
    prelude::{DataContract, Identifier, IdentityPublicKey, Revision},
    util::deserializer::ProtocolVersion,
};
pub use drive::drive::identity::key::selection::{
    ContractBoundKeyKind, IdentityKeyKind, IdentityKeySelection, IdentityLookup, IdentityWithKeys,
    SelectedIdentityKeys,
};

/// One page of all keys of an identity, as `getIdentityKeys` answers a request for all keys
/// from protocol version 16.
#[derive(Clone, Debug, PartialEq)]
pub struct IdentityKeysPage {
    /// The id of the identity.
    pub identity_id: Identifier,
    /// The revision of the identity the page was read at. An identity update raises it; a
    /// change of a key's limits and the keys a masternode identity is given do not. So two
    /// pages of one revision are not known to be of the same keys: only two pages of one
    /// block are, which the height in each page's metadata tells.
    pub revision: Revision,
    /// The keys of the page.
    pub public_keys: BTreeMap<KeyID, IdentityPublicKey>,
    /// The last key of a page that is full, to ask for the next page after. `None` for a
    /// shorter page, which proves that no key follows.
    pub next_start_after: Option<KeyID>,
}

impl IdentityKeysPage {
    /// The page a verified answer to a request for all keys holds. Not for an answer to a
    /// request that named its keys: that one holds no key to continue after, which in a page
    /// says that no key follows.
    pub(crate) fn from_all_keys_answer(identity: IdentityWithKeys) -> Self {
        Self {
            identity_id: identity.id,
            revision: identity.revision,
            public_keys: identity.public_keys,
            next_start_after: identity.next_start_after,
        }
    }
}
use drive::grovedb::query_result_type::Path;
use drive::grovedb::Element;
// IndexMap is exposed to the public API
pub use indexmap::IndexMap;
use std::collections::{BTreeMap, BTreeSet};

#[cfg(feature = "mocks")]
use {
    bincode::{Decode, Encode},
    dpp::{version as platform_version, ProtocolError},
    platform_serialization::{PlatformVersionEncode, PlatformVersionedDecode},
    platform_serialization_derive::{PlatformDeserializeTrusted, PlatformSerialize},
};

/// A data structure that holds a set of objects of a generic type `O`, indexed by a key of type `K`.
///
/// This type is typically returned by functions that operate on multiple objects, such as fetching multiple objects
/// from a server using [`FetchMany`](dash_sdk::platform::FetchMany) or parsing a proof that contains multiple objects
/// using [`FromProof`](crate::FromProof).
///
/// Each key `K` in the `RetrievedObjects` corresponds to zero or one object of generic type `O`:
/// * if an object is found for a given key, the value is `Some(object)`,
/// * if no object is found for a given key, the value is `None`; this can be interpreted as a proof of absence.
///
/// This data structure preserves order of objects insertion. However, actual order of objects depends on the order of
/// objects returned by Dash Drive, which is not always guaranteed to be correct.
/// You can sort the objects by key if you need a specific order; see [`IndexMap::sort_keys`] and similar methods.
///
/// `RetrievedObjects` is a wrapper around the [`IndexMap`] type.
///
/// # Generic Type Parameters
///
/// * `K`: The type of the keys in the map.
/// * `O`: The type of the objects in the map.
pub type RetrievedObjects<K, O> = IndexMap<K, Option<O>>;

/// A data structure that holds a set of values of a generic type `I`, indexed by a key of type `K`.
///
/// This type is typically returned by functions that operate on multiple objects, such as fetching multiple objects
/// from a server using [`FetchMany`](dash_sdk::platform::FetchMany) or parsing a proof that contains multiple objects
/// using [`FromProof`](crate::FromProof).
///
/// Each key in this data structure corresponds to an existing value of generic type `I`. It differs from
/// [`RetrievedObjects`] in that it does not contain `Option<I>`, but only `I`, so it cannot be interpreted as a
/// proof of absence.
///
/// This data structure preserves the order of object insertion. However, the actual order of objects depends on the
/// order of objects returned by Dash Drive, which is not always guaranteed to be correct.
/// You can sort the objects by key if you need a specific order; see [`IndexMap::sort_keys`] and similar methods.
///
/// # Generic Type Parameters
///
/// * `K`: The type of the keys in the map.
/// * `I`: The type of the integer values in the map.
pub type RetrievedValues<K, I> = IndexMap<K, I>;

/// History of a data contract.
///
/// Each version of the contract keyed by the time it was stored, in
/// milliseconds since the Unix epoch, oldest first.
pub type DataContractHistory = RetrievedValues<u64, DataContract>;
pub use drive::query::document_history_drive_query::{
    DocumentHistoryEntry, DocumentHistoryLifecycle, DocumentHistoryLifecycleTimes,
    DocumentHistoryState,
};

/// Ordered document revisions with lifecycle metadata when the storage layout supports it.
#[derive(Debug, Clone, PartialEq)]
pub struct DocumentHistory {
    /// Entries retain their complete cursor, including edits sharing a timestamp.
    pub entries: Vec<DocumentHistoryEntry>,
    /// Absent for the legacy layout through protocol 14, whose history request (V0) proves
    /// revisions only, and authenticated by protocol-15 proofs.
    pub lifecycle: Option<DocumentHistoryLifecycle>,
}
/// Verified history with the request and complete wire response needed for independent
/// verification ([`Self::verify`]).
#[derive(Debug, Clone, PartialEq)]
pub struct DocumentHistoryProofInfo {
    /// Decoded and verified history page.
    pub history: DocumentHistory,
    /// The request the response answers, as sent: an SDK may send a version 1 query as
    /// version 0 to a network below protocol 15, and a response verifies only against the
    /// request of its own version.
    pub request: dapi_grpc::platform::v0::GetDocumentHistoryRequest,
    /// Original metadata and the quorum-signed proof: a version 1 response from protocol 15,
    /// whose GroveDB payload carries one proof of the page and lifecycle, or a version 0
    /// response through protocol 14, which proves the page only.
    pub response: dapi_grpc::platform::v0::GetDocumentHistoryResponse,
}

/// Multiple data contracts.
///
/// Mapping between data contract IDs and data contracts.
/// If data contract is not found, it is represented as `None`.
pub type DataContracts = RetrievedObjects<Identifier, DataContract>;

/// Information about a Platform address including its nonce and balance.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct AddressInfo {
    /// Address that owns the balance.
    pub address: PlatformAddress,
    /// Nonce associated with the address.
    pub nonce: AddressNonce,
    /// Balance stored for the address.
    pub balance: Credits,
}

/// Mapping between platform addresses and their balance/nonce information.
/// Missing entries are represented as `None`.
pub type AddressInfos = RetrievedObjects<PlatformAddress, AddressInfo>;

/// The public key each of some platform addresses has stored (`getAddressesPublicKeys`, from
/// protocol version 16), so a spend from it can carry a short witness. Only a P2PQKH address
/// stores one: an address of another type, or a P2PQKH address that has not stored its key,
/// maps to `None`.
pub type AddressPublicKeys = RetrievedObjects<PlatformAddress, AddressPublicKey>;

/// Multiple contenders for a vote resolution.
///
/// Mapping between the ids a contest names its contenders by and their info: identity ids,
/// or, in a vote among documents (`ContestedIndexResolution::MasternodeVoteOnDocuments`),
/// document ids, where a contender's owner is its document's `owner_id` and one identity
/// may own several contenders.
/// If a contender is not found, it is represented as `None`.
#[derive(Default, Debug, Clone)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct Contenders {
    /// The winner if the contest is finished
    pub winner: Option<(ContestedDocumentVotePollWinnerInfo, BlockInfo)>,
    /// Contenders indexed by the ids the contest names them by: identity ids, or document
    /// ids in a vote among documents.
    pub contenders: BTreeMap<Identifier, ContenderWithSerializedDocument>,
    /// Tally of abstain votes.
    pub abstain_vote_tally: Option<u32>,
    /// Tally of lock votes.
    pub lock_vote_tally: Option<u32>,
}

impl Contenders {
    /// Return a map of deserialized [Contender] objects indexed by the ids the contest
    /// names them by: identity ids, or document ids in a vote among documents.
    ///
    /// Each attached document is decoded under a decoded-value budget proportional to
    /// its encoded byte length ([`ContenderWithSerializedDocument::try_to_contender_bounded`]),
    /// so legitimate contender pages carrying large non-zero-width typed arrays always fit
    /// while zero-width typed arrays on protocol-version-14 contracts cannot expand a small
    /// payload into unbounded memory.
    pub fn to_contenders(
        &self,
        document_type: &DocumentType,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<Identifier, Contender>, crate::Error> {
        self.contenders
            .iter()
            .map(|(id, v)| {
                let contender =
                    v.try_to_contender_bounded(document_type.as_ref(), platform_version)?;
                Ok((*id, contender))
            })
            .collect::<Result<BTreeMap<Identifier, Contender>, dpp::ProtocolError>>()
            .map_err(Into::into)
    }

    /// Return a map of deserialized [Contender] objects while enforcing a shared `budget`
    /// across all contender documents in the page.
    pub fn to_contenders_with_budget(
        &self,
        document_type: &DocumentType,
        budget: &mut DecodedValueBudget,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<Identifier, Contender>, crate::Error> {
        self.contenders
            .iter()
            .map(|(id, v)| {
                let contender = v.try_to_contender_with_budget(
                    document_type.as_ref(),
                    budget,
                    platform_version,
                )?;
                Ok((*id, contender))
            })
            .collect::<Result<BTreeMap<Identifier, Contender>, dpp::ProtocolError>>()
            .map_err(Into::into)
    }
}

/// Create Contenders from an iterator of tuples.
///
/// This trait is a requirement of the [FetchMany](crate::FetchMany) trait.
impl FromIterator<(Identifier, Option<ContenderWithSerializedDocument>)> for Contenders {
    fn from_iter<T: IntoIterator<Item = (Identifier, Option<ContenderWithSerializedDocument>)>>(
        iter: T,
    ) -> Self {
        Self {
            winner: None,
            contenders: BTreeMap::from_iter(
                iter.into_iter().filter_map(|(k, v)| v.map(|v| (k, v))),
            ),
            abstain_vote_tally: None,
            lock_vote_tally: None,
        }
    }
}

/// Identifier of a single voter
#[derive(Debug, PartialOrd, Ord, PartialEq, Eq, Hash, Clone, derive_more::From, Default)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct Voter(pub Identifier);

/// Multiple voters.
#[derive(Debug, Clone, derive_more::From, Default)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct Voters(pub BTreeSet<Voter>);

/// Create [Voters] from an iterator of tuples.
///
/// This trait is a requirement of the [FetchMany](crate::FetchMany) trait.
impl<A> FromIterator<(A, Option<Voter>)> for Voters {
    fn from_iter<T: IntoIterator<Item = (A, Option<Voter>)>>(iter: T) -> Self {
        Self::from_iter(iter.into_iter().filter_map(|(_, v)| v))
    }
}

impl FromIterator<Voter> for Voters {
    fn from_iter<T: IntoIterator<Item = Voter>>(iter: T) -> Self {
        iter.into_iter().collect::<BTreeSet<_>>().into()
    }
}

/// Multiple grovedb elements.
///
/// Mapping between the key id and associated elements.
/// If element is not found, it is represented as `None`.
pub type Elements = RetrievedObjects<Vec<u8>, Element>;

/// Identity balance.
pub type IdentityBalance = u64;

/// Keys in a Path
#[derive(Debug, Clone)]
pub struct KeysInPath {
    /// The path of the keys
    pub path: Path,
    /// The keys
    pub keys: Vec<Vec<u8>>,
}

/// The total credits on Platform.
#[derive(Debug, derive_more::From, Clone, Copy)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct TotalCreditsInPlatform(pub Credits);

/// A query with no parameters
#[derive(Debug, Clone, Copy)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct NoParamQuery;

/// The item of an element fetch request
#[derive(Debug, derive_more::From, Clone)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct ElementFetchRequestItem(pub Element);

/// Identity balance and revision of the identity.
pub type IdentityBalanceAndRevision = (u64, Revision);

/// Contested resource values.
#[derive(Debug, Clone, PartialEq)]
pub struct ContestedResource(pub Value);

#[cfg(feature = "mocks")]
impl ContestedResource {
    /// Get the value.
    pub fn encode_to_vec(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, bincode::error::EncodeError> {
        platform_serialization::platform_encode_to_vec(
            self,
            bincode::config::standard(),
            platform_version,
        )
    }
}
impl From<ContestedResource> for Value {
    fn from(resource: ContestedResource) -> Self {
        resource.0
    }
}

#[cfg(feature = "mocks")]
impl PlatformVersionEncode for ContestedResource {
    fn platform_encode<E: bincode::enc::Encoder>(
        &self,
        encoder: &mut E,
        _platform_version: &platform_version::PlatformVersion,
    ) -> Result<(), bincode::error::EncodeError> {
        self.0.encode(encoder)
    }
}

#[cfg(feature = "mocks")]
impl PlatformVersionedDecode for ContestedResource {
    fn platform_versioned_decode<D: bincode::de::Decoder>(
        decoder: &mut D,
        _platform_version: &platform_version::PlatformVersion,
    ) -> Result<Self, bincode::error::DecodeError> {
        Ok(ContestedResource(Value::decode(decoder)?))
    }
}

/// Contested resources
#[derive(derive_more::From, Clone, Debug, Default)]
pub struct ContestedResources(pub Vec<ContestedResource>);

#[cfg(feature = "mocks")]
impl PlatformVersionEncode for ContestedResources {
    fn platform_encode<E: bincode::enc::Encoder>(
        &self,
        encoder: &mut E,
        platform_version: &platform_version::PlatformVersion,
    ) -> Result<(), bincode::error::EncodeError> {
        self.0.platform_encode(encoder, platform_version)
    }
}

#[cfg(feature = "mocks")]
impl PlatformVersionedDecode for ContestedResources {
    fn platform_versioned_decode<D: bincode::de::Decoder<Context = ()>>(
        decoder: &mut D,
        platform_version: &platform_version::PlatformVersion,
    ) -> Result<Self, bincode::error::DecodeError> {
        let inner = <Vec<ContestedResource>>::platform_versioned_decode(decoder, platform_version)?;
        Ok(Self(inner))
    }
}

/// Create [ContestedResources] from an iterator of tuples.
///
/// This trait is a requirement of the [FetchMany](crate::FetchMany) trait.
impl<A> FromIterator<(A, Option<ContestedResource>)> for ContestedResources {
    fn from_iter<T: IntoIterator<Item = (A, Option<ContestedResource>)>>(iter: T) -> Self {
        Self::from_iter(iter.into_iter().filter_map(|(_k, v)| v))
    }
}

impl FromIterator<ContestedResource> for ContestedResources {
    fn from_iter<T: IntoIterator<Item = ContestedResource>>(iter: T) -> Self {
        Self(iter.into_iter().collect())
    }
}

/// A contested vote for querying
#[derive(Debug, derive_more::From, Clone)]
#[cfg_attr(
    feature = "mocks",
    derive(PlatformSerialize, PlatformDeserializeTrusted, Encode, Decode),
    platform_serialize(unversioned)
)]
pub struct ContestedVote(
    pub ContestedDocumentResourceVotePoll,
    pub ResourceVoteChoice,
);

/// The vote an identity currently has on a vote poll, with the number of times the identity
/// has voted on that poll.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct ResourceVoteWithCount {
    /// The identity's current vote on the vote poll
    pub resource_vote: ResourceVote,
    /// How many times the identity has voted on the vote poll, the current vote included: 1
    /// after a first vote, one more with each changed vote. Platform refuses a changed vote
    /// once this reaches the `votes_allowed_per_masternode` of the active protocol version.
    pub vote_count: u16,
}

/// Votes casted by some identity, each with the number of times the identity has voted on its
/// vote poll, by vote poll unique id.
///
/// Every entry is `Some`: a vote poll the identity has not voted on has no entry.
pub type ResourceVotesByIdentity = RetrievedObjects<Identifier, ResourceVoteWithCount>;

/// Represents the current state of quorums in the platform.
///
/// This struct holds various information related to the current quorums,
/// including the list of quorum hashes, the current active quorum hash,
/// and details about the validators and their statuses.
///
/// # Fields
///
/// - `quorum_hashes`: A list of 32-byte hashes representing the active quorums.
/// - `current_quorum_hash`: A 32-byte hash identifying the currently active quorum.
///   This is the quorum that is currently responsible for platform operations.
/// - `validator_sets`: A collection of [`ValidatorSet`] structs, each representing
///   a set of validators for different quorums. This provides detailed information
///   about the members of each quorum.
/// - `last_block_proposer`: A vector of bytes representing the identity of the last
///   block proposer. This is typically the ProTxHash of the masternode that proposed
///   the most recent platform block.
/// - `last_platform_block_height`: The height of the most recent platform block.
///   This indicates the latest block height at the platform level, which may differ
///   from the core blockchain height.
/// - `last_core_block_height`: The height of the most recent core blockchain block
///   associated with the platform. This is the height of the blockchain where the
///   platform block was anchored.
///
/// # Derives
///
/// - `Debug`: Provides a debug representation of the `CurrentQuorumsInfo` struct, useful
///   for logging and debugging purposes.
/// - `Clone`: Allows the `CurrentQuorumsInfo` struct to be cloned, creating a deep copy
///   of its contents.
///
/// # Conditional Derives
///
/// When the `mocks` feature is enabled, the following derives and attributes are applied:
///
/// - `Encode`: Allows the struct to be serialized into a binary format using the `bincode` crate.
/// - `Decode`: Allows the struct to be deserialized from a binary format using the `bincode` crate.
/// - `PlatformSerialize`: Enables serialization of the struct using the platform-specific
///   serialization format.
/// - `PlatformDeserializeTrusted`: Enables deserialization of the struct using the platform-specific
///   deserialization format.
/// - `platform_serialize(unversioned)`: Specifies that the struct should be serialized
///   without including a version field in the serialized data.
///
/// This structure is typically used in scenarios where the state of the current quorums
/// needs to be accessed, for example, when validating or proposing new blocks, or when
/// determining the active set of validators.
#[derive(Debug, Clone)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct CurrentQuorumsInfo {
    /// A list of 32-byte hashes representing the active quorums.
    pub quorum_hashes: Vec<[u8; 32]>,
    /// A 32-byte hash identifying the currently active quorum.
    pub current_quorum_hash: [u8; 32],
    /// A collection of [`ValidatorSet`] structs, each representing a set of validators for different quorums.
    pub validator_sets: Vec<ValidatorSet>,
    /// A vector of bytes representing the identity of the last block proposer.
    pub last_block_proposer: [u8; 32],
    /// The height of the most recent platform block.
    pub last_platform_block_height: u64,
    /// The height of the most recent core blockchain block associated with the platform.
    pub last_core_block_height: u32,
}

/// Prefunded specialized balance.
#[derive(Debug, derive_more::From, Copy, Clone)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct PrefundedSpecializedBalance(pub Credits);
impl PrefundedSpecializedBalance {
    /// Get the balance.
    pub fn to_credits(&self) -> Credits {
        Credits::from(self)
    }
}

impl From<&PrefundedSpecializedBalance> for Credits {
    fn from(value: &PrefundedSpecializedBalance) -> Self {
        value.0
    }
}

/// Contested document resource vote polls grouped by timestamp.
#[derive(Clone, Debug, Default, derive_more::From)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct VotePollsGroupedByTimestamp(pub Vec<(TimestampMillis, Vec<VotePoll>)>);
impl VotePollsGroupedByTimestamp {
    /// Sort the vote polls by timestamp.
    pub fn sorted(mut self, ascending: bool) -> Self {
        self.0.sort_by(|a, b| {
            if ascending {
                a.0.cmp(&b.0)
            } else {
                b.0.cmp(&a.0)
            }
        });

        self
    }
}

/// Insert items into the map, appending them to the existing values for the same key.
impl FromIterator<(u64, Vec<VotePoll>)> for VotePollsGroupedByTimestamp {
    fn from_iter<T: IntoIterator<Item = (u64, Vec<VotePoll>)>>(iter: T) -> Self {
        // collect all vote polls for the same timestamp into a single vector
        let data = iter
            .into_iter()
            .fold(BTreeMap::new(), |mut acc, (timestamp, vote_poll)| {
                let entry: &mut Vec<VotePoll> = acc.entry(timestamp).or_default();
                entry.extend(vote_poll);
                acc
            });

        Self(data.into_iter().collect())
    }
}

/// Insert items into the map, grouping them by timestamp.
impl FromIterator<(u64, VotePoll)> for VotePollsGroupedByTimestamp {
    fn from_iter<T: IntoIterator<Item = (u64, VotePoll)>>(iter: T) -> Self {
        Self::from_iter(iter.into_iter().map(|(k, v)| (k, vec![v])))
    }
}

/// Create [VotePollsGroupedByTimestamp] from an iterator of tuples.
///
/// If multiple vote polls are found for the same timestamp, they are appended to the same vector.
///
/// This trait is a requirement of the [FetchMany](crate::FetchMany) trait.
impl FromIterator<(u64, Option<VotePoll>)> for VotePollsGroupedByTimestamp {
    fn from_iter<T: IntoIterator<Item = (u64, Option<VotePoll>)>>(iter: T) -> Self {
        Self::from_iter(iter.into_iter().filter_map(|(k, v)| v.map(|v| (k, v))))
    }
}

impl IntoIterator for VotePollsGroupedByTimestamp {
    type Item = (u64, Vec<VotePoll>);
    type IntoIter = std::vec::IntoIter<(u64, Vec<VotePoll>)>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

/// An identity nonce
#[derive(Debug)]
pub struct IdentityNonceFetcher(pub IdentityNonce);

/// An identity contract nonce
#[derive(Debug)]
pub struct IdentityContractNonceFetcher(pub IdentityNonce);

/// Public keys belonging to some identity.
///
/// Map of [key IDs](KeyID) to the [public key](IdentityPublicKey).
pub type IdentityPublicKeys = RetrievedObjects<KeyID, IdentityPublicKey>;

/// Collection of documents.
pub type Documents = RetrievedObjects<Identifier, Document>;

/// Collection of balances.
pub type IdentityBalances = RetrievedObjects<Identifier, Credits>;

/// Collection of epoch information
pub type ExtendedEpochInfos = RetrievedObjects<EpochIndex, ExtendedEpochInfo>;

/// Collection of finalized epoch information
pub type FinalizedEpochInfos = RetrievedObjects<EpochIndex, FinalizedEpochInfo>;

/// Results of protocol version upgrade voting.
///
/// Information about the protocol version upgrade states and number of received votes, indexed by protocol version.
/// Returned by [ProtocolVersionVoteCount::fetch_many()].
///
/// ## Data Structure
///
/// * [`ProtocolVersion`] - key determining protocol version
/// * [`ProtocolVersionVoteCount`] - value, number of votes for the protocol version upgrade
pub type ProtocolVersionUpgrades = RetrievedObjects<ProtocolVersion, ProtocolVersionVoteCount>;

/// Vote of a masternode for a protocol version.
#[derive(Debug)]
#[cfg_attr(feature = "mocks", derive(serde::Serialize, serde::Deserialize))]
pub struct MasternodeProtocolVote {
    /// ProTxHash of the masternode
    pub pro_tx_hash: ProTxHash,
    /// Version for which this masternode voted
    pub voted_version: ProtocolVersion,
}

#[cfg(feature = "mocks")]
impl PlatformVersionEncode for MasternodeProtocolVote {
    fn platform_encode<E: bincode::enc::Encoder>(
        &self,
        encoder: &mut E,
        platform_version: &platform_version::PlatformVersion,
    ) -> Result<(), bincode::error::EncodeError> {
        let protx_bytes: [u8; 32] = self.pro_tx_hash.to_raw_hash().to_byte_array();
        protx_bytes.platform_encode(encoder, platform_version)?;

        self.voted_version
            .platform_encode(encoder, platform_version)
    }
}

#[cfg(feature = "mocks")]
impl PlatformVersionedDecode for MasternodeProtocolVote {
    fn platform_versioned_decode<D: bincode::de::Decoder<Context = ()>>(
        decoder: &mut D,
        platform_version: &PlatformVersion,
    ) -> Result<Self, bincode::error::DecodeError> {
        let pro_tx_hash_bytes = <[u8; 32]>::platform_versioned_decode(decoder, platform_version)?;
        let pro_tx_hash = ProTxHash::from_byte_array(pro_tx_hash_bytes);
        let voted_version = ProtocolVersion::platform_versioned_decode(decoder, platform_version)?;
        Ok(Self {
            pro_tx_hash,
            voted_version,
        })
    }
}

/// Information about protocol version voted by each node.
///
/// Information about protocol version voted by each node, returned by [ProtocolVersion::fetch_many()].
/// Indexed by [ProTxHash] of nodes.
pub type MasternodeProtocolVotes = RetrievedObjects<ProTxHash, MasternodeProtocolVote>;

/// Proposer block counts
///
/// Mapping between proposers and the blocks they might have proposed
#[derive(Debug, Default)]
#[cfg_attr(feature = "mocks", derive(serde::Serialize, serde::Deserialize))]
pub struct ProposerBlockCounts(pub RetrievedValues<Identifier, u64>);

impl FromIterator<(ProTxHash, Option<ProposerBlockCountByRange>)> for ProposerBlockCounts {
    fn from_iter<I: IntoIterator<Item = (ProTxHash, Option<ProposerBlockCountByRange>)>>(
        iter: I,
    ) -> Self {
        let map = iter
            .into_iter()
            .map(|(pro_tx_hash, proposer_block_count_by_range)| {
                let block_count = proposer_block_count_by_range
                    .map_or(0, |proposer_block_count| proposer_block_count.0);
                let identifier = Identifier::from(pro_tx_hash.to_byte_array()); // Adjust this conversion logic as needed
                (identifier, block_count)
            })
            .collect::<IndexMap<Identifier, u64>>();

        ProposerBlockCounts(map)
    }
}

impl FromIterator<(ProTxHash, Option<ProposerBlockCountById>)> for ProposerBlockCounts {
    fn from_iter<I: IntoIterator<Item = (ProTxHash, Option<ProposerBlockCountById>)>>(
        iter: I,
    ) -> Self {
        let map = iter
            .into_iter()
            .map(|(pro_tx_hash, proposer_block_count_by_range)| {
                let block_count = proposer_block_count_by_range
                    .map_or(0, |proposer_block_count| proposer_block_count.0);
                let identifier = Identifier::from(pro_tx_hash.to_byte_array()); // Adjust this conversion logic as needed
                (identifier, block_count)
            })
            .collect::<IndexMap<Identifier, u64>>();

        ProposerBlockCounts(map)
    }
}

/// A block count struct
#[derive(Debug)]
#[cfg_attr(feature = "mocks", derive(serde::Serialize, serde::Deserialize))]
pub struct ProposerBlockCountByRange(pub u64);

/// A block count struct
#[derive(Debug)]
#[cfg_attr(feature = "mocks", derive(serde::Serialize, serde::Deserialize))]
pub struct ProposerBlockCountById(pub u64);

/// Prices for direct purchase of tokens. Retrieved by [TokenPricingSchedule::fetch_many()].
pub type TokenDirectPurchasePrices = RetrievedObjects<Identifier, TokenPricingSchedule>;

/// Pre-programmed token distributions grouped by timestamp.
///
/// Each entry maps a timestamp (in milliseconds) to a collection of
/// `(Identifier, Credits)` pairs representing the recipients and their token amounts in credits.
#[derive(Debug, Clone, Default, derive_more::From)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct TokenPreProgrammedDistributions(
    pub BTreeMap<TimestampMillis, BTreeMap<Identifier, Credits>>,
);

impl TokenPreProgrammedDistributions {
    /// Get the inner map.
    pub fn into_inner(self) -> BTreeMap<TimestampMillis, BTreeMap<Identifier, Credits>> {
        self.0
    }
}

impl FromIterator<(TimestampMillis, BTreeMap<Identifier, Credits>)>
    for TokenPreProgrammedDistributions
{
    fn from_iter<T: IntoIterator<Item = (TimestampMillis, BTreeMap<Identifier, Credits>)>>(
        iter: T,
    ) -> Self {
        Self(iter.into_iter().collect())
    }
}

/// Address balance changes for a single block.
#[derive(Debug, Clone)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct BlockAddressBalanceChanges {
    /// The block height
    pub block_height: u64,
    /// The address balance changes in this block
    pub changes: BTreeMap<PlatformAddress, dpp::balances::credits::CreditOperation>,
}

/// Recent address balance changes across multiple blocks.
#[derive(Debug, Clone, Default, derive_more::From)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct RecentAddressBalanceChanges(pub Vec<BlockAddressBalanceChanges>);

impl RecentAddressBalanceChanges {
    /// Get the inner vector
    pub fn into_inner(self) -> Vec<BlockAddressBalanceChanges> {
        self.0
    }
}

/// Compacted address balance changes for a range of blocks.
#[derive(Debug, Clone)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct CompactedBlockAddressBalanceChanges {
    /// The start block height of the compacted range
    pub start_block_height: u64,
    /// The end block height of the compacted range
    pub end_block_height: u64,
    /// The merged address balance changes for this range
    pub changes: BTreeMap<PlatformAddress, dpp::balances::credits::BlockAwareCreditOperation>,
}

/// Compacted address balance changes across multiple ranges.
#[derive(Debug, Clone, Default, derive_more::From)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct RecentCompactedAddressBalanceChanges(pub Vec<CompactedBlockAddressBalanceChanges>);

impl RecentCompactedAddressBalanceChanges {
    /// Get the inner vector
    pub fn into_inner(self) -> Vec<CompactedBlockAddressBalanceChanges> {
        self.0
    }
}

/// Platform address trunk state for address balance synchronization.
///
/// This is a newtype wrapper around [`GroveTrunkQueryResult`](drive::grovedb::GroveTrunkQueryResult)
/// that represents the result of querying the trunk (top levels) of the address funds tree.
///
/// The trunk query returns:
/// - Elements (addresses with balances) found at the queried depth
/// - Leaf boundary keys that indicate subtrees requiring further branch queries
///
/// This type implements [`FromProof`](crate::FromProof) by delegating to the underlying
/// `GroveTrunkQueryResult` implementation.
#[derive(Debug)]
pub struct PlatformAddressTrunkState(pub drive::grovedb::GroveTrunkQueryResult);

impl PlatformAddressTrunkState {
    /// Get the inner `GroveTrunkQueryResult`.
    pub fn into_inner(self) -> drive::grovedb::GroveTrunkQueryResult {
        self.0
    }
}

impl std::ops::Deref for PlatformAddressTrunkState {
    type Target = drive::grovedb::GroveTrunkQueryResult;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for PlatformAddressTrunkState {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// Shielded pool total balance
#[derive(Debug, derive_more::From, Clone, Copy)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct ShieldedPoolState(pub u64);

/// Total number of notes in the shielded pool commitment tree (leaf count).
///
/// Wallets use this as the denominator for a determinate
/// shielded-sync progress bar. The count IS provable: it is the first
/// field (`total_count`) of the serialized `CommitmentTree` element
/// whose bytes are bound into the Merk value hash, so a PathQuery proof
/// of that element authenticates it against the root hash.
#[derive(Debug, derive_more::From, Clone, Copy)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct ShieldedNotesCount(pub u64);

/// A single encrypted note (cmx + encrypted data)
#[derive(Debug, Clone)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct ShieldedEncryptedNote {
    /// The note commitment (cmx), 32 bytes
    pub cmx: Vec<u8>,
    /// The nullifier (32 bytes), needed for Rho derivation in trial decryption
    pub nullifier: Vec<u8>,
    /// The value commitment (cv_net), 32 bytes. Stored unencrypted so a wallet
    /// can recover the value of an outgoing note via OVK decryption.
    pub cv_net: Vec<u8>,
    /// The encrypted note data
    pub encrypted_note: Vec<u8>,
}

/// Collection of encrypted notes returned by query.
///
/// `total_count` is the on-chain total number of notes in the shielded
/// `CommitmentTree` at the proven block — the denominator a wallet needs
/// for a sync progress bar. It is extracted from the SAME note-fetch proof
/// (the parent CommitmentTree element is always present in that proof), so
/// every chunk fetch carries the total "for free" with no separate RPC.
#[derive(Debug, Clone, Default)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct ShieldedEncryptedNotes {
    /// The encrypted notes for the requested chunk, in tree order.
    pub notes: Vec<ShieldedEncryptedNote>,
    /// On-chain total number of notes in the shielded `CommitmentTree`.
    /// Stable across a sync; carried on every chunk fetch.
    pub total_count: u64,
}

/// Valid anchors for building spend proofs
#[derive(Debug, Clone, Default, derive_more::From)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct ShieldedAnchors(pub Vec<[u8; 32]>);

/// The most recent shielded anchor (32 bytes)
#[derive(Debug, Clone, Copy, derive_more::From)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct MostRecentShieldedAnchor(pub [u8; 32]);

/// Status of a single nullifier (spent or unspent)
#[derive(Debug, Clone)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct ShieldedNullifierStatus {
    /// The nullifier bytes (32 bytes)
    pub nullifier: [u8; 32],
    /// Whether this nullifier has been spent
    pub is_spent: bool,
}

/// Collection of nullifier statuses returned by query
#[derive(Debug, Clone, Default, derive_more::From)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct ShieldedNullifierStatuses(pub Vec<ShieldedNullifierStatus>);

/// Query parameters for encrypted notes (pagination)
#[derive(Debug, Clone)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct ShieldedEncryptedNotesQuery {
    /// Starting index in the encrypted notes count tree (inclusive, 0 = from beginning)
    pub start_index: u64,
    /// Max number of notes to return
    pub count: u32,
}

/// Query parameters for nullifier status check
#[derive(Debug, Clone)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct ShieldedNullifiersQuery(pub Vec<[u8; 32]>);

/// Targets one token's shielded pool (protocol version 14+) for the parameterless shielded
/// queries: pool state, notes count, anchors and most recent anchor.
#[derive(Debug, Clone)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct TokenShieldedPoolQuery {
    /// The token whose shielded pool is queried
    pub token_id: Identifier,
}

/// Encrypted notes page of one token's shielded pool
#[derive(Debug, Clone)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct TokenShieldedEncryptedNotesQuery {
    /// The token whose shielded pool is queried
    pub token_id: Identifier,
    /// Starting index in the encrypted notes count tree (inclusive, 0 = from beginning)
    pub start_index: u64,
    /// Max number of notes to return
    pub count: u32,
}

/// Nullifier status check inside one token's shielded pool
#[derive(Debug, Clone)]
#[cfg_attr(
    feature = "mocks",
    derive(Encode, Decode, PlatformSerialize, PlatformDeserializeTrusted),
    platform_serialize(unversioned)
)]
pub struct TokenShieldedNullifiersQuery {
    /// The token whose shielded pool is queried
    pub token_id: Identifier,
    /// The nullifiers to check
    pub nullifiers: Vec<[u8; 32]>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use dpp::data_contract::errors::DataContractError;
    use dpp::data_contract::DataContract;
    use dpp::document::serialization_traits::DocumentPlatformConversionMethodsV0;
    use dpp::document::{Document, DocumentV0};
    use dpp::platform_value::platform_value;
    use dpp::voting::contender_structs::ContenderWithSerializedDocumentV0;
    use dpp::ProtocolError;

    #[test]
    fn should_enforce_proportional_and_explicit_decoded_value_budgets_on_contenders_page() {
        let pv14 = PlatformVersion::get(14).expect("PV14 exists");
        let latest = PlatformVersion::latest();
        // 60 zero-width typed arrays × 1024 elements = 61,500 decoded values from a few hundred
        // bytes: even a single contender exceeds its encoded-size-proportional budget.
        let field_count = 60usize;
        let mut properties = Vec::with_capacity(field_count);
        let mut doc_properties = BTreeMap::new();
        for i in 0..field_count {
            let name = format!("f{i:02}");
            properties.push((
                Value::Text(name.clone()),
                platform_value!({
                    "type": "array",
                    "maxItems": 1024,
                    "items": {
                        "type": "array",
                        "byteArray": true,
                        "minItems": 0,
                        "maxItems": 0,
                    },
                    "position": i as u32,
                }),
            ));
            doc_properties.insert(name, Value::Array(vec![Value::Bytes(vec![]); 1024]));
        }
        let contract = DataContract::from_value(
            platform_value!({
                "$formatVersion": "1",
                "id": Identifier::new([0x11; 32]),
                "version": 1u32,
                "ownerId": Identifier::new([0x22; 32]),
                "config": {
                    "$formatVersion": "1",
                    "canBeDeleted": false,
                    "readonly": false,
                    "keepsHistory": false,
                    "documentsKeepHistoryContractDefault": false,
                    "documentsMutableContractDefault": true,
                    "documentsCanBeDeletedContractDefault": true,
                    "requiresIdentityEncryptionBoundedKey": Value::Null,
                    "requiresIdentityDecryptionBoundedKey": Value::Null,
                    "sizedIntegerTypes": true,
                },
                "documentSchemas": {
                    "entry": {
                        "type": "object",
                        "properties": Value::Map(properties),
                        "additionalProperties": false,
                    }
                }
            }),
            true,
            pv14,
        )
        .expect("PV14 contract validates");
        let document_type = contract
            .document_type_for_name("entry")
            .expect("entry document type")
            .to_owned_document_type();

        let make_contender = |seed: u8| {
            let identity_id = Identifier::new([seed; 32]);
            let doc = Document::V0(DocumentV0 {
                id: Identifier::new([seed.wrapping_add(100); 32]),
                owner_id: identity_id,
                properties: doc_properties.clone(),
                ..Default::default()
            });
            let bytes = doc
                .serialize(document_type.as_ref(), &contract, latest)
                .expect("serialize document");
            (
                identity_id,
                ContenderWithSerializedDocument::V0(ContenderWithSerializedDocumentV0 {
                    identity_id,
                    serialized_document: Some(bytes),
                    vote_tally: Some(1),
                }),
            )
        };

        // Even a single zero-width bomb contender is refused by the proportional budget.
        let single_bomb = Contenders {
            contenders: BTreeMap::from([make_contender(1)]),
            ..Default::default()
        };
        let bomb_error = single_bomb
            .to_contenders(&document_type, latest)
            .expect_err("zero-width bomb contender must exceed proportional budget");
        assert!(
            matches!(
                bomb_error,
                Error::ProtocolError { ref error }
                    if error.contains("decoded value budget exceeded")
            ),
            "expected ProtocolError with decoded value budget exceeded, got: {bomb_error:?}"
        );

        // Explicit caller-supplied shared budget still stops when exhausted across contenders.
        let pair_page = Contenders {
            contenders: (1u8..=2).map(make_contender).collect(),
            ..Default::default()
        };
        let mut explicit_budget = DecodedValueBudget::new(70_000);
        let explicit_error = pair_page
            .to_contenders_with_budget(&document_type, &mut explicit_budget, latest)
            .expect_err("pair must exhaust 70,000 explicit shared budget");
        assert!(
            matches!(
                explicit_error,
                Error::ProtocolError { ref error }
                    if error.contains("decoded value budget exceeded")
            ),
            "expected ProtocolError with decoded value budget exceeded, got: {explicit_error:?}"
        );

        // Direct DPP bounded check verifies the typed DecodedValueBudgetExceeded error.
        let dpp_error = single_bomb
            .contenders
            .values()
            .next()
            .expect("one contender")
            .try_to_contender_bounded(document_type.as_ref(), latest)
            .expect_err("zero-width bomb contender must fail bounded decode");
        assert!(
            matches!(
                dpp_error,
                ProtocolError::DataContractError(DataContractError::DecodedValueBudgetExceeded(_))
            ),
            "expected DecodedValueBudgetExceeded, got: {dpp_error:?}"
        );

        // Legitimate 100-contender page where each contender holds three 1,024-element u8 arrays
        // (~307,500 decoded values > old 262,144 fixed cap) succeeds under proportional budgeting.
        let u8_contract = DataContract::from_value(
            platform_value!({
                "$formatVersion": "1",
                "id": Identifier::new([0x33; 32]),
                "version": 1u32,
                "ownerId": Identifier::new([0x44; 32]),
                "config": {
                    "$formatVersion": "1",
                    "canBeDeleted": false,
                    "readonly": false,
                    "keepsHistory": false,
                    "documentsKeepHistoryContractDefault": false,
                    "documentsMutableContractDefault": true,
                    "documentsCanBeDeletedContractDefault": true,
                    "requiresIdentityEncryptionBoundedKey": Value::Null,
                    "requiresIdentityDecryptionBoundedKey": Value::Null,
                    "sizedIntegerTypes": true,
                },
                "documentSchemas": {
                    "entry": {
                        "type": "object",
                        "properties": {
                            "a": { "type": "array", "maxItems": 1024, "items": { "type": "integer", "minimum": 0, "maximum": 255 }, "position": 0u32 },
                            "b": { "type": "array", "maxItems": 1024, "items": { "type": "integer", "minimum": 0, "maximum": 255 }, "position": 1u32 },
                            "c": { "type": "array", "maxItems": 1024, "items": { "type": "integer", "minimum": 0, "maximum": 255 }, "position": 2u32 },
                        },
                        "additionalProperties": false,
                    }
                }
            }),
            true,
            latest,
        )
        .expect("u8 array contract validates");
        let u8_type = u8_contract
            .document_type_for_name("entry")
            .expect("entry document type")
            .to_owned_document_type();
        let u8_props = BTreeMap::from([
            ("a".to_string(), Value::Array(vec![Value::U8(1); 1024])),
            ("b".to_string(), Value::Array(vec![Value::U8(2); 1024])),
            ("c".to_string(), Value::Array(vec![Value::U8(3); 1024])),
        ]);
        let legitimate_page = Contenders {
            contenders: (0u8..100)
                .map(|seed| {
                    let identity_id = Identifier::new([seed; 32]);
                    let doc = Document::V0(DocumentV0 {
                        id: Identifier::new([seed.wrapping_add(128); 32]),
                        owner_id: identity_id,
                        properties: u8_props.clone(),
                        ..Default::default()
                    });
                    let bytes = doc
                        .serialize(u8_type.as_ref(), &u8_contract, latest)
                        .expect("serialize u8 doc");
                    (
                        identity_id,
                        ContenderWithSerializedDocument::V0(ContenderWithSerializedDocumentV0 {
                            identity_id,
                            serialized_document: Some(bytes),
                            vote_tally: Some(1),
                        }),
                    )
                })
                .collect(),
            ..Default::default()
        };
        let decoded = legitimate_page
            .to_contenders(&u8_type, latest)
            .expect("100 legitimate contenders with 3x1024 u8 arrays must fit proportional budget");
        assert_eq!(decoded.len(), 100);
    }
}
