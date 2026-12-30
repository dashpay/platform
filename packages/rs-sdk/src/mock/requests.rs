use super::MockDashPlatformSdk;
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::balances::total_single_token_balance::TotalSingleTokenBalance;
use dpp::bincode::config::standard;
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use dpp::data_contract::associated_token::token_perpetual_distribution::reward_distribution_moment::RewardDistributionMoment;
use dpp::data_contract::full_validation_is_built_in;
use dpp::data_contract::group::Group;
use dpp::group::group_action::GroupAction;
use dpp::tokens::contract_info::TokenContractInfo;
use dpp::tokens::info::IdentityTokenInfo;
use dpp::tokens::status::TokenStatus;
use dpp::tokens::token_pricing_schedule::TokenPricingSchedule;
use dpp::{
    bincode,
    block::{extended_epoch_info::ExtendedEpochInfo, finalized_epoch_info::FinalizedEpochInfo},
    dashcore::{hashes::Hash as CoreHash, ProTxHash},
    document::{serialization_traits::DocumentCborMethodsV0, Document},
    identifier::Identifier,
    identity::{identities_contract_keys::IdentitiesContractKeys, IdentityPublicKey},
    platform_serialization::{platform_encode_to_vec, platform_versioned_decode_from_slice},
    prelude::{DataContract, Identity},
    serialization::{
        PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
        PlatformSerializableWithPlatformVersion,
    },
    voting::votes::{resource_vote::ResourceVote, Vote},
};
use drive::grovedb::Element;
use drive::query::smart_contract_query::SmartContractQueryResult;
use drive_proof_verifier::types::identity_keys_remaining_budgets::IdentityKeysRemainingBudgets;
use drive_proof_verifier::types::private_document_entries::{
    PrivateDocumentEntries, PrivateDocumentEntry,
};
use drive_proof_verifier::types::yes_no_vote_polls::{MasternodeYesNoVote, YesNoVotePollState};
use drive_proof_verifier::types::emergency_switches::{EmergencySwitchFlips, EmergencySwitchStatuses};
use dpp::voting::emergency_switch::{
    EmergencySwitch, EmergencySwitchStatus, EvonodeEmergencySwitchFlip,
};
use dpp::voting::vote_choices::yes_no_abstain_vote_choice::YesNoAbstainVoteChoice;
use dpp::voting::vote_info_storage::yes_no_vote_poll_stored_info::YesNoVotePollStoredInfo;
use drive_proof_verifier::types::contract_fee_shares::{
    ContractFeeShareHolding, ContractFeeShareHoldingState, ContractFeeShareOffer, FeeSharesIndex,
    FeeSharesPaidOut,
};
use drive_proof_verifier::types::contract_moderation::{
    ContractDocumentRemoval, ContractDocumentRemovalEntry, ContractDocumentRemovals,
    ContractDocumentRestoration, ContractFeePotLastClaim, ContractFeePotState, ContractFeePots, ContractModerationActionCounts, ContractModerationEntries,
    ContractModerationEntry, ContractModerationListStatus,
    ContractModerationListStatuses, ContractModerationReason, ContractTeamAction,
    ContractTeamActionEntry, ContractTeamActionSigners, ContractTeamActions, ContractWarning,
};
use drive_proof_verifier::types::contract_groups::{
    ContractGroupInfo, ContractGroupMembersPage, ContractGroupMembershipsForContract,
};
use drive_proof_verifier::types::data_contracts_latest_versions::{
    DataContractLatestVersion, DataContractsLatestVersions,
};
use drive_proof_verifier::types::data_contracts_by_range::DataContractsByRange;
use drive_proof_verifier::types::evonode_status::EvoNodeStatus;
use drive_proof_verifier::types::groups::GroupActions;
use drive_proof_verifier::types::identity_token_balance::{
    IdentitiesTokenBalances, IdentityTokenBalances,
};
use drive_proof_verifier::types::token_info::{IdentitiesTokenInfos, IdentityTokenInfos};
use drive_proof_verifier::types::token_status::TokenStatuses;
use drive::grovedb::GroveTrunkQueryResult;
use drive_proof_verifier::types::{
    AddressInfo, Contenders, ContestedResources, CurrentQuorumsInfo, ElementFetchRequestItem,
    IdentityBalanceAndRevision, IdentityKeysPage, IdentityWithKeys, IndexMap, MasternodeProtocolVote, MostRecentShieldedAnchor,
    PlatformAddressTrunkState, PrefundedSpecializedBalance, ProposerBlockCounts,
    RecentAddressBalanceChanges, RecentCompactedAddressBalanceChanges, ResourceVoteWithCount,
    RetrievedValues,
    ShieldedAnchors, ShieldedEncryptedNote, ShieldedEncryptedNotes, ShieldedNotesCount,
    ShieldedNullifierStatus, ShieldedNullifierStatuses, ShieldedPoolState,
    TokenPreProgrammedDistributions, TotalCreditsInPlatform, VotePollsGroupedByTimestamp, Voters,
};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::KeyID;
use std::{collections::BTreeMap, hash::Hash};

static BINCODE_CONFIG: bincode::config::Configuration = bincode::config::standard();

/// Trait implemented by objects that can be used in mock expectation responses.
///
/// ## Panics
///
/// Can panic on errors.
pub trait MockResponse {
    /// Serialize the object to save into expectations
    ///
    /// ## Panics
    ///
    /// Can panic on errors.
    fn mock_serialize(&self, mock_sdk: &MockDashPlatformSdk) -> Vec<u8>;

    /// Deserialize the object from expectations
    ///
    /// ## Panics
    ///
    /// Can panic on errors.
    fn mock_deserialize(mock_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized;
}

impl<T: MockResponse> MockResponse for Option<T> {
    fn mock_deserialize(mock_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        if buf.is_empty() {
            return None;
        }

        Some(T::mock_deserialize(mock_sdk, buf))
    }
    fn mock_serialize(&self, mock_sdk: &MockDashPlatformSdk) -> Vec<u8> {
        match self {
            Some(item) => item.mock_serialize(mock_sdk),
            None => vec![],
        }
    }
}

impl<T: MockResponse> MockResponse for Vec<T> {
    fn mock_deserialize(mock_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let items: Vec<Vec<u8>> = bincode::decode_from_slice(buf, BINCODE_CONFIG)
            .expect("decode vec of data")
            .0;
        items
            .into_iter()
            .map(|item| T::mock_deserialize(mock_sdk, &item))
            .collect()
    }

    fn mock_serialize(&self, mock_sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let data: Vec<Vec<u8>> = self
            .iter()
            .map(|item| item.mock_serialize(mock_sdk))
            .collect();

        bincode::encode_to_vec(data, BINCODE_CONFIG).expect("encode vec of data")
    }
}

impl<K: Ord + MockResponse, V: MockResponse> MockResponse for BTreeMap<K, V> {
    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let (data, _): (BTreeMap<Vec<u8>, Vec<u8>>, _) =
            bincode::decode_from_slice(buf, BINCODE_CONFIG).expect("decode BTreeMap");

        data.into_iter()
            .map(|(k, v)| (K::mock_deserialize(sdk, &k), V::mock_deserialize(sdk, &v)))
            .collect()
    }

    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let data: BTreeMap<Vec<u8>, Vec<u8>> = self
            .iter()
            .map(|(k, v)| (k.mock_serialize(sdk), v.mock_serialize(sdk)))
            .collect();

        bincode::encode_to_vec(data, BINCODE_CONFIG).expect("encode BTreeMap")
    }
}

impl<K: Hash + Eq + MockResponse, V: MockResponse> MockResponse for IndexMap<K, V> {
    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let (data, _): (IndexMap<Vec<u8>, Vec<u8>>, _) =
            bincode::serde::decode_from_slice(buf, BINCODE_CONFIG).expect("decode IndexMap");

        data.into_iter()
            .map(|(k, v)| (K::mock_deserialize(sdk, &k), V::mock_deserialize(sdk, &v)))
            .collect()
    }

    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let data: IndexMap<Vec<u8>, Vec<u8>> = self
            .iter()
            .map(|(k, v)| (k.mock_serialize(sdk), v.mock_serialize(sdk)))
            .collect();

        bincode::serde::encode_to_vec(data, BINCODE_CONFIG).expect("encode IndexMap")
    }
}

/// Serialize and deserialize the object for mocking using bincode.
///
/// Use this macro when the object implements platform serialization.
macro_rules! impl_mock_response {
    ($name:ident) => {
        impl MockResponse for $name {
            fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
                platform_encode_to_vec(self, BINCODE_CONFIG, sdk.version())
                    .expect(concat!("encode ", stringify!($name)))
            }
            fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
            where
                Self: Sized,
            {
                platform_versioned_decode_from_slice(buf, BINCODE_CONFIG, sdk.version())
                    .expect(concat!("decode ", stringify!($name)))
            }
        }
    };
}

// FIXME: Seems that DataContract doesn't implement PlatformVersionedDecode + PlatformVersionEncode,
// so we just use some methods implemented directly on these objects.
impl MockResponse for DataContract {
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        self.serialize_to_bytes_with_platform_version(sdk.version())
            .expect("encode data")
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        decode_mocked_contract(sdk, buf)
    }
}

/// A contract a test mocked, decoded from the bytes [`MockResponse::mock_serialize`] wrote:
/// checked wherever this build of dpp makes the check, and decoded as written where it does
/// not (protocol versions 1 to 14 in a build without the schema checks of those versions).
fn decode_mocked_contract(sdk: &MockDashPlatformSdk, buf: &[u8]) -> DataContract {
    DataContract::versioned_deserialize_untrusted(
        buf,
        full_validation_is_built_in(sdk.version()),
        sdk.version(),
    )
    .expect("decode data")
}

// FIXME: Seems that DataContract doesn't implement PlatformVersionedDecode + PlatformVersionEncode,
// so we just use some methods implemented directly on these objects.
impl MockResponse for (DataContract, Vec<u8>) {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        self.1.clone()
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        (decode_mocked_contract(sdk, buf), buf.to_vec())
    }
}

// FIXME: Seems that Document doesn't implement PlatformVersionedDecode + PlatformVersionEncode,
// so we use cbor.
impl MockResponse for Document {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        self.to_cbor().expect("encode data")
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        Self::from_cbor(buf, None, None, sdk.version()).expect("decode data")
    }
}

/// Entries as (time, revision, document bytes); the lifecycle as its state
/// discriminant, the remaining revision count and the four lifecycle times,
/// so a mocked deleted or erasing history round-trips with its metadata.
type MockDocumentHistory = (
    Vec<(u64, u64, Vec<u8>)>,
    Option<(u8, u64, u64, u64, u64, u64)>,
);

impl MockResponse for drive_proof_verifier::types::DocumentHistoryProofInfo {
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        use dapi_grpc::Message;
        bincode::encode_to_vec(
            (
                self.history.mock_serialize(sdk),
                self.request.encode_to_vec(),
                self.response.encode_to_vec(),
            ),
            BINCODE_CONFIG,
        )
        .expect("encode document history proof info")
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self {
        use dapi_grpc::Message;
        let ((history, request, response), _): ((Vec<u8>, Vec<u8>, Vec<u8>), _) =
            bincode::decode_from_slice(buf, BINCODE_CONFIG)
                .expect("decode document history proof info");
        Self {
            history: drive_proof_verifier::types::DocumentHistory::mock_deserialize(sdk, &history),
            request: dapi_grpc::platform::v0::GetDocumentHistoryRequest::decode(request.as_slice())
                .expect("decode document history request"),
            response: dapi_grpc::platform::v0::GetDocumentHistoryResponse::decode(
                response.as_slice(),
            )
            .expect("decode document history response"),
        }
    }
}

impl MockResponse for drive_proof_verifier::types::DocumentHistory {
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        use drive_proof_verifier::types::DocumentHistoryState;
        let entries = self
            .entries
            .iter()
            .map(|entry| {
                (
                    entry.time_ms,
                    entry.revision,
                    entry.document.mock_serialize(sdk),
                )
            })
            .collect::<Vec<_>>();
        let lifecycle = self.lifecycle.as_ref().map(|lifecycle| {
            let state = match lifecycle.state {
                DocumentHistoryState::Active => 0u8,
                DocumentHistoryState::Deleted => 1,
                DocumentHistoryState::Erasing => 2,
                DocumentHistoryState::Absent => 3,
            };
            (
                state,
                lifecycle.remaining_revisions,
                lifecycle.times.deleted_at_ms,
                lifecycle.times.erasing_started_at_ms,
                lifecycle.times.erasing_from_time_ms,
                lifecycle.times.erasing_from_revision,
            )
        });
        bincode::encode_to_vec((entries, lifecycle), BINCODE_CONFIG)
            .expect("encode document history")
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self {
        use drive_proof_verifier::types::{
            DocumentHistoryEntry, DocumentHistoryLifecycle, DocumentHistoryLifecycleTimes,
            DocumentHistoryState,
        };
        let ((entries, lifecycle), _): (MockDocumentHistory, _) =
            bincode::decode_from_slice(buf, BINCODE_CONFIG).expect("decode document history");
        Self {
            entries: entries
                .into_iter()
                .map(|(time_ms, revision, bytes)| DocumentHistoryEntry {
                    time_ms,
                    revision,
                    document: Document::mock_deserialize(sdk, &bytes),
                })
                .collect(),
            lifecycle: lifecycle.map(
                |(
                    state,
                    remaining_revisions,
                    deleted_at_ms,
                    erasing_started_at_ms,
                    erasing_from_time_ms,
                    erasing_from_revision,
                )| DocumentHistoryLifecycle {
                    state: match state {
                        0 => DocumentHistoryState::Active,
                        1 => DocumentHistoryState::Deleted,
                        2 => DocumentHistoryState::Erasing,
                        _ => DocumentHistoryState::Absent,
                    },
                    remaining_revisions,
                    times: DocumentHistoryLifecycleTimes {
                        deleted_at_ms,
                        erasing_started_at_ms,
                        erasing_from_time_ms,
                        erasing_from_revision,
                    },
                },
            ),
        }
    }
}

#[cfg(test)]
mod document_history_mock_tests {
    use super::*;
    use drive_proof_verifier::types::{
        DocumentHistory, DocumentHistoryLifecycle, DocumentHistoryLifecycleTimes,
        DocumentHistoryState,
    };

    /// Every lifecycle state and every lifecycle time survives the mock
    /// round trip, so a mocked deleted or erasing history looks to the caller
    /// exactly as the verified one would.
    #[test]
    fn should_round_trip_every_lifecycle_state_with_its_times() {
        let mut sdk = crate::SdkBuilder::default()
            .with_version(dpp::version::PlatformVersion::latest())
            .build()
            .unwrap();
        let mock = sdk.mock();
        let sdk: &MockDashPlatformSdk = &mock;
        for (state, remaining_revisions) in [
            (DocumentHistoryState::Active, 3),
            (DocumentHistoryState::Deleted, 3),
            (DocumentHistoryState::Erasing, 1),
            (DocumentHistoryState::Absent, 0),
        ] {
            let history = DocumentHistory {
                entries: vec![],
                lifecycle: Some(DocumentHistoryLifecycle {
                    state,
                    remaining_revisions,
                    times: DocumentHistoryLifecycleTimes {
                        deleted_at_ms: 5_000,
                        erasing_started_at_ms: 6_000,
                        erasing_from_time_ms: 4_000,
                        erasing_from_revision: 3,
                    },
                }),
            };
            let recovered = DocumentHistory::mock_deserialize(sdk, &history.mock_serialize(sdk));
            assert_eq!(recovered, history, "{state:?} did not round-trip");
        }
        let without_lifecycle = DocumentHistory {
            entries: vec![],
            lifecycle: None,
        };
        assert_eq!(
            DocumentHistory::mock_deserialize(sdk, &without_lifecycle.mock_serialize(sdk)),
            without_lifecycle
        );
    }
}

impl MockResponse for Element {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        // Create a bincode configuration
        let config = standard();

        // Serialize using the specified configuration
        bincode::encode_to_vec(self, config).expect("Failed to serialize Element")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        // Create a bincode configuration
        let config = standard();

        // Deserialize using the specified configuration
        bincode::decode_from_slice(buf, config)
            .expect("Failed to deserialize Element")
            .0
    }
}

impl MockResponse for drive_proof_verifier::types::IdentityNonceFetcher {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        self.0.to_be_bytes().to_vec()
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        drive_proof_verifier::types::IdentityNonceFetcher(u64::from_be_bytes(
            buf.try_into()
                .expect("identity contract nonce should be should be 8 bytes"),
        ))
    }
}

impl MockResponse for drive_proof_verifier::types::IdentityContractNonceFetcher {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        self.0.to_be_bytes().to_vec()
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        drive_proof_verifier::types::IdentityContractNonceFetcher(u64::from_be_bytes(
            buf.try_into()
                .expect("identity contract nonce should be should be 8 bytes"),
        ))
    }
}
impl MockResponse for ProTxHash {
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let data = self.as_raw_hash().as_byte_array();
        platform_encode_to_vec(data, BINCODE_CONFIG, sdk.version()).expect("encode ProTxHash")
    }
    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let data = platform_versioned_decode_from_slice(buf, BINCODE_CONFIG, sdk.version())
            .expect("decode ProTxHash");
        ProTxHash::from_raw_hash(CoreHash::from_byte_array(data))
    }
}

impl MockResponse for ProposerBlockCounts {
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        self.0.mock_serialize(sdk)
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let data = RetrievedValues::<Identifier, u64>::mock_deserialize(sdk, buf);
        ProposerBlockCounts(data)
    }
}

impl MockResponse for DataContractsByRange {
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        self.0.mock_serialize(sdk)
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        DataContractsByRange(
            IndexMap::<Identifier, Option<DataContract>>::mock_deserialize(sdk, buf),
        )
    }
}

/// Four big-endian version bytes followed by the optional contract (empty when absent).
impl MockResponse for DataContractLatestVersion {
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let mut buf = self.version.to_be_bytes().to_vec();
        buf.extend(self.data_contract.mock_serialize(sdk));
        buf
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let (version, data_contract) = buf.split_at(4);
        DataContractLatestVersion {
            version: u32::from_be_bytes(version.try_into().expect("4 byte version prefix")),
            data_contract: Option::<DataContract>::mock_deserialize(sdk, data_contract),
        }
    }
}

impl MockResponse for DataContractsLatestVersions {
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        self.0.mock_serialize(sdk)
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        DataContractsLatestVersions(
            IndexMap::<Identifier, Option<DataContractLatestVersion>>::mock_deserialize(sdk, buf),
        )
    }
}

impl MockResponse for ContractGroupInfo {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        bincode::encode_to_vec(self, BINCODE_CONFIG).expect("encode ContractGroupInfo")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        bincode::decode_from_slice(buf, BINCODE_CONFIG)
            .expect("decode ContractGroupInfo")
            .0
    }
}

/// One byte for the kind (0 contracts, 1 document types, 2 tokens) followed by the bincode
/// entries of that kind.
impl MockResponse for ContractModerationListStatuses {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        bincode::encode_to_vec(&self.0, BINCODE_CONFIG)
            .expect("encode ContractModerationListStatuses")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let (statuses, _): (Vec<ContractModerationListStatus>, usize) =
            bincode::decode_from_slice(buf, BINCODE_CONFIG)
                .expect("decode ContractModerationListStatuses");
        ContractModerationListStatuses(statuses)
    }
}

impl MockResponse for YesNoVotePollState {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let state = (
            self.stored_info.clone(),
            self.yes_voting_power,
            self.no_voting_power,
            self.abstain_voting_power,
        );
        bincode::encode_to_vec(state, BINCODE_CONFIG).expect("encode YesNoVotePollState")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let ((stored_info, yes_voting_power, no_voting_power, abstain_voting_power), _): (
            (Option<YesNoVotePollStoredInfo>, u32, u32, u32),
            usize,
        ) = bincode::decode_from_slice(buf, BINCODE_CONFIG).expect("decode YesNoVotePollState");
        YesNoVotePollState {
            stored_info,
            yes_voting_power,
            no_voting_power,
            abstain_voting_power,
        }
    }
}

/// A page of private document entries as the mock encodes it: each entry's position, block
/// height, block time and data, the store's count, and its chunk power when the page has it.
type MockPrivateDocumentEntries = (Vec<(u64, u64, u64, Vec<u8>)>, u64, Option<u8>);

impl MockResponse for PrivateDocumentEntries {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let entries: Vec<(u64, u64, u64, Vec<u8>)> = self
            .entries
            .iter()
            .map(|entry| {
                (
                    entry.position,
                    entry.block_height,
                    entry.block_time_ms,
                    entry.data.clone(),
                )
            })
            .collect();
        bincode::encode_to_vec(
            (entries, self.total_count, self.chunk_power),
            BINCODE_CONFIG,
        )
        .expect("encode PrivateDocumentEntries")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let ((entries, total_count, chunk_power), _): (MockPrivateDocumentEntries, usize) =
            bincode::decode_from_slice(buf, BINCODE_CONFIG).expect("decode PrivateDocumentEntries");
        PrivateDocumentEntries {
            entries: entries
                .into_iter()
                .map(
                    |(position, block_height, block_time_ms, data)| PrivateDocumentEntry {
                        position,
                        block_height,
                        block_time_ms,
                        data,
                    },
                )
                .collect(),
            total_count,
            chunk_power,
        }
    }
}

impl MockResponse for AddressPublicKey {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        self.to_storage_bytes()
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        AddressPublicKey::from_storage_bytes(buf).expect("decode AddressPublicKey")
    }
}

impl MockResponse for EmergencySwitchStatuses {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        bincode::encode_to_vec(&self.0, BINCODE_CONFIG).expect("encode EmergencySwitchStatuses")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let (statuses, _): (BTreeMap<EmergencySwitch, EmergencySwitchStatus>, usize) =
            bincode::decode_from_slice(buf, BINCODE_CONFIG)
                .expect("decode EmergencySwitchStatuses");
        EmergencySwitchStatuses(statuses)
    }
}

impl MockResponse for EmergencySwitchFlips {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        bincode::encode_to_vec(&self.0, BINCODE_CONFIG).expect("encode EmergencySwitchFlips")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let (flips, _): (Vec<EvonodeEmergencySwitchFlip>, usize) =
            bincode::decode_from_slice(buf, BINCODE_CONFIG).expect("decode EmergencySwitchFlips");
        EmergencySwitchFlips(flips)
    }
}

impl MockResponse for SmartContractQueryResult {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        bincode::encode_to_vec(self, BINCODE_CONFIG).expect("encode SmartContractQueryResult")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        bincode::decode_from_slice(buf, BINCODE_CONFIG)
            .expect("decode SmartContractQueryResult")
            .0
    }
}

impl MockResponse for MasternodeYesNoVote {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        bincode::encode_to_vec((self.vote_choice, self.times_voted), BINCODE_CONFIG)
            .expect("encode MasternodeYesNoVote")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let ((vote_choice, times_voted), _): ((YesNoAbstainVoteChoice, u16), usize) =
            bincode::decode_from_slice(buf, BINCODE_CONFIG).expect("decode MasternodeYesNoVote");
        MasternodeYesNoVote {
            vote_choice,
            times_voted,
        }
    }
}

impl MockResponse for ContractFeePots {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let pots: [(u64, Option<ContractFeePotLastClaim>); 2] = [
            (self.owner.credits, self.owner.last_claim),
            (self.moderators.credits, self.moderators.last_claim),
        ];
        bincode::encode_to_vec(pots, BINCODE_CONFIG).expect("encode ContractFeePots")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let ([owner, moderators], _): ([(u64, Option<ContractFeePotLastClaim>); 2], usize) =
            bincode::decode_from_slice(buf, BINCODE_CONFIG).expect("decode ContractFeePots");
        let pot = |(credits, last_claim)| ContractFeePotState {
            credits,
            last_claim,
        };
        ContractFeePots {
            owner: pot(owner),
            moderators: pot(moderators),
        }
    }
}

/// A fee share holding as a fixture holds it: the shares, the settled index and the unclaimed
/// credits.
type EncodedContractFeeShareHolding = (u32, FeeSharesIndex, u64);

fn encoded_fee_share_holding(holding: &ContractFeeShareHolding) -> EncodedContractFeeShareHolding {
    (holding.shares, holding.settled_index, holding.unclaimed)
}

fn decoded_fee_share_holding(
    (shares, settled_index, unclaimed): EncodedContractFeeShareHolding,
) -> ContractFeeShareHolding {
    ContractFeeShareHolding {
        shares,
        settled_index,
        unclaimed,
    }
}

impl MockResponse for ContractFeeShareHolding {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        bincode::encode_to_vec(encoded_fee_share_holding(self), BINCODE_CONFIG)
            .expect("encode ContractFeeShareHolding")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let (holding, _) = bincode::decode_from_slice(buf, BINCODE_CONFIG)
            .expect("decode ContractFeeShareHolding");
        decoded_fee_share_holding(holding)
    }
}

impl MockResponse for ContractFeeShareOffer {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        bincode::encode_to_vec((self.shares, self.price_per_share), BINCODE_CONFIG)
            .expect("encode ContractFeeShareOffer")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let ((shares, price_per_share), _): ((u32, u64), usize) =
            bincode::decode_from_slice(buf, BINCODE_CONFIG).expect("decode ContractFeeShareOffer");
        ContractFeeShareOffer {
            shares,
            price_per_share,
        }
    }
}

impl MockResponse for ContractFeeShareHoldingState {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let state = (
            self.contract_id,
            self.holding.as_ref().map(encoded_fee_share_holding),
            self.pot_credits,
            self.paid_out,
        );
        bincode::encode_to_vec(state, BINCODE_CONFIG).expect("encode ContractFeeShareHoldingState")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let ((contract_id, holding, pot_credits, paid_out), _): (
            (
                Identifier,
                Option<EncodedContractFeeShareHolding>,
                u64,
                Option<FeeSharesPaidOut>,
            ),
            usize,
        ) = bincode::decode_from_slice(buf, BINCODE_CONFIG)
            .expect("decode ContractFeeShareHoldingState");
        ContractFeeShareHoldingState {
            contract_id,
            holding: holding.map(decoded_fee_share_holding),
            pot_credits,
            paid_out,
        }
    }
}

/// One moderation list entry as a fixture holds it: the identity, the suspension end, the
/// reason and the warnings. `ContractModerationEntry` has no bincode encoding of its own.
type EncodedContractModerationEntry = (
    Identifier,
    Option<u64>,
    ContractModerationReason,
    Vec<ContractWarning>,
);

impl MockResponse for ContractModerationEntries {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let entries: Vec<EncodedContractModerationEntry> = self
            .entries()
            .iter()
            .map(|entry| {
                (
                    entry.identity_id,
                    entry.until,
                    entry.reason.clone(),
                    entry.warnings.clone(),
                )
            })
            .collect();
        bincode::encode_to_vec(entries, BINCODE_CONFIG).expect("encode ContractModerationEntries")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let (entries, _): (Vec<EncodedContractModerationEntry>, _) =
            bincode::decode_from_slice(buf, BINCODE_CONFIG)
                .expect("decode ContractModerationEntries");
        ContractModerationEntries(
            entries
                .into_iter()
                .map(
                    |(identity_id, until, reason, warnings)| ContractModerationEntry {
                        identity_id,
                        until,
                        reason,
                        warnings,
                    },
                )
                .collect(),
        )
    }
}

/// One removal record as a fixture holds it: the document id, its owner, the moderator, when
/// the removal happened, why, what the document hashed to, who restored it and when if anyone
/// did, and the values it keeps of the document.
type EncodedContractDocumentRemoval = (
    Identifier,
    Identifier,
    Identifier,
    u64,
    ContractModerationReason,
    [u8; 32],
    Option<(Identifier, u64)>,
    Vec<u8>,
);

/// One removal record in its mock wire shape.
fn encode_removal_entry(entry: &ContractDocumentRemovalEntry) -> EncodedContractDocumentRemoval {
    (
        entry.document_id,
        entry.removal.document_owner_id,
        entry.removal.moderator_id,
        entry.removal.removed_at,
        entry.removal.reason.clone(),
        entry.removal.document_hash,
        entry
            .removal
            .restoration
            .as_ref()
            .map(|restoration| (restoration.moderator_id, restoration.restored_at)),
        entry.removal.kept_fields.clone(),
    )
}

/// One removal record back from its mock wire shape.
fn decode_removal_entry(
    (
        document_id,
        document_owner_id,
        moderator_id,
        removed_at,
        reason,
        document_hash,
        restoration,
        kept_fields,
    ): EncodedContractDocumentRemoval,
) -> ContractDocumentRemovalEntry {
    ContractDocumentRemovalEntry {
        document_id,
        removal: ContractDocumentRemoval {
            document_owner_id,
            moderator_id,
            reason,
            removed_at,
            document_hash,
            restoration: restoration.map(|(moderator_id, restored_at)| {
                ContractDocumentRestoration {
                    moderator_id,
                    restored_at,
                }
            }),
            kept_fields,
        },
    }
}

impl MockResponse for ContractDocumentRemovals {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let removals: Vec<EncodedContractDocumentRemoval> =
            self.removals().iter().map(encode_removal_entry).collect();
        bincode::encode_to_vec(removals, BINCODE_CONFIG).expect("encode ContractDocumentRemovals")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let (removals, _): (Vec<EncodedContractDocumentRemoval>, _) =
            bincode::decode_from_slice(buf, BINCODE_CONFIG)
                .expect("decode ContractDocumentRemovals");
        ContractDocumentRemovals(removals.into_iter().map(decode_removal_entry).collect())
    }
}

impl MockResponse for ContractTeamActions {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        // An action has a bincode encoding of its own; the action id is the key it is stored
        // under, and the approval count the sum of its approvals.
        let actions: Vec<(Identifier, ContractTeamAction, u32)> = self
            .actions()
            .iter()
            .map(|entry| (entry.action_id, entry.action.clone(), entry.approval_count))
            .collect();
        bincode::encode_to_vec(actions, BINCODE_CONFIG).expect("encode ContractTeamActions")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let (actions, _): (Vec<(Identifier, ContractTeamAction, u32)>, _) =
            bincode::decode_from_slice(buf, BINCODE_CONFIG).expect("decode ContractTeamActions");
        ContractTeamActions(
            actions
                .into_iter()
                .map(
                    |(action_id, action, approval_count)| ContractTeamActionEntry {
                        action_id,
                        action,
                        approval_count,
                    },
                )
                .collect(),
        )
    }
}

impl MockResponse for ContractTeamActionSigners {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        bincode::encode_to_vec(self.signers(), BINCODE_CONFIG)
            .expect("encode ContractTeamActionSigners")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let (signers, _): (Vec<Identifier>, _) = bincode::decode_from_slice(buf, BINCODE_CONFIG)
            .expect("decode ContractTeamActionSigners");
        ContractTeamActionSigners(signers)
    }
}

impl MockResponse for ContractModerationActionCounts {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let counts: Vec<(Identifier, u32)> = self
            .counts()
            .iter()
            .map(|(identity_id, count)| (*identity_id, *count))
            .collect();
        bincode::encode_to_vec(counts, BINCODE_CONFIG)
            .expect("encode ContractModerationActionCounts")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let (counts, _): (Vec<(Identifier, u32)>, _) =
            bincode::decode_from_slice(buf, BINCODE_CONFIG)
                .expect("decode ContractModerationActionCounts");
        ContractModerationActionCounts(counts.into_iter().collect())
    }
}

impl MockResponse for ContractGroupMembersPage {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let (kind, entries) = match self {
            ContractGroupMembersPage::Contracts(entries) => (
                0u8,
                bincode::encode_to_vec(entries, BINCODE_CONFIG).expect("encode member contracts"),
            ),
            ContractGroupMembersPage::DocumentTypes(entries) => (
                1u8,
                bincode::encode_to_vec(entries, BINCODE_CONFIG)
                    .expect("encode member document types"),
            ),
            ContractGroupMembersPage::Tokens(entries) => (
                2u8,
                bincode::encode_to_vec(entries, BINCODE_CONFIG).expect("encode member tokens"),
            ),
        };
        let mut buf = vec![kind];
        buf.extend(entries);
        buf
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let (kind, entries) = buf.split_first().expect("members page kind byte");
        match kind {
            0 => ContractGroupMembersPage::Contracts(
                bincode::decode_from_slice(entries, BINCODE_CONFIG)
                    .expect("decode member contracts")
                    .0,
            ),
            1 => ContractGroupMembersPage::DocumentTypes(
                bincode::decode_from_slice(entries, BINCODE_CONFIG)
                    .expect("decode member document types")
                    .0,
            ),
            2 => ContractGroupMembersPage::Tokens(
                bincode::decode_from_slice(entries, BINCODE_CONFIG)
                    .expect("decode member tokens")
                    .0,
            ),
            other => panic!("unknown members page kind {other}"),
        }
    }
}

/// The three membership maps, bincode encoded as a tuple.
impl MockResponse for ContractGroupMembershipsForContract {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        bincode::encode_to_vec(
            (&self.contract, &self.document_types, &self.tokens),
            BINCODE_CONFIG,
        )
        .expect("encode ContractGroupMembershipsForContract")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let (contract, document_types, tokens) = bincode::decode_from_slice(buf, BINCODE_CONFIG)
            .expect("decode ContractGroupMembershipsForContract")
            .0;
        ContractGroupMembershipsForContract {
            contract,
            document_types,
            tokens,
        }
    }
}

impl MockResponse for IdentityKeysRemainingBudgets {
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        self.0.mock_serialize(sdk)
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let map = RetrievedValues::mock_deserialize(sdk, buf);
        Self(map)
    }
}

impl MockResponse for IdentityTokenBalances {
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        self.0.mock_serialize(sdk)
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let map = RetrievedValues::mock_deserialize(sdk, buf);
        Self(map)
    }
}

impl MockResponse for IdentitiesTokenBalances {
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        self.0.mock_serialize(sdk)
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let map = RetrievedValues::mock_deserialize(sdk, buf);
        Self(map)
    }
}

impl MockResponse for IdentityTokenInfos {
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        // Clone and collect into vector
        let vec: Vec<(Identifier, Option<IdentityTokenInfo>)> =
            self.0.iter().map(|(k, v)| (*k, v.clone())).collect();

        // Serialize vector
        platform_encode_to_vec(vec, BINCODE_CONFIG, sdk.version())
            .expect(concat!("encode ", stringify!($name)))
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        // deserialize vector
        let vec: Vec<(Identifier, Option<IdentityTokenInfo>)> =
            platform_versioned_decode_from_slice(buf, BINCODE_CONFIG, sdk.version())
                .expect(concat!("decode ", stringify!($name)));

        Self(RetrievedValues::from_iter(vec))
    }
}

impl MockResponse for IdentitiesTokenInfos {
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        // Clone and collect into vector
        let vec: Vec<(Identifier, Option<IdentityTokenInfo>)> =
            self.0.iter().map(|(k, v)| (*k, v.clone())).collect();

        // Serialize vector
        platform_encode_to_vec(vec, BINCODE_CONFIG, sdk.version())
            .expect(concat!("encode ", stringify!($name)))
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        // deserialize vector
        let vec: Vec<(Identifier, Option<IdentityTokenInfo>)> =
            platform_versioned_decode_from_slice(buf, BINCODE_CONFIG, sdk.version())
                .expect(concat!("decode ", stringify!($name)));

        Self(RetrievedValues::from_iter(vec))
    }
}

impl MockResponse for TokenStatuses {
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        // Clone and collect into vector
        let vec: Vec<(Identifier, Option<TokenStatus>)> =
            self.iter().map(|(k, v)| (*k, v.clone())).collect();

        // Serialize vector
        platform_encode_to_vec(vec, BINCODE_CONFIG, sdk.version())
            .expect(concat!("encode ", stringify!($name)))
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        // deserialize vector
        let vec: Vec<(Identifier, Option<TokenStatus>)> =
            platform_versioned_decode_from_slice(buf, BINCODE_CONFIG, sdk.version())
                .expect(concat!("decode ", stringify!($name)));

        RetrievedValues::from_iter(vec)
    }
}

impl MockResponse for StoredAssetLockInfo {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        serde_json::to_vec(self).expect("encode StoredAssetLockInfo")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        serde_json::from_slice(buf).expect("decode StoredAssetLockInfo")
    }
}

impl MockResponse for TokenContractInfo {
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        platform_encode_to_vec(self, BINCODE_CONFIG, sdk.version())
            .expect("encode TokenContractInfo")
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        platform_versioned_decode_from_slice(buf, BINCODE_CONFIG, sdk.version())
            .expect("decode TokenContractInfo")
    }
}

impl MockResponse for TotalSingleTokenBalance {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        bincode::encode_to_vec(self, BINCODE_CONFIG).expect("encode vec of data")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        bincode::decode_from_slice(buf, BINCODE_CONFIG)
            .expect("decode vec of data")
            .0
    }
}

impl MockResponse for GroupActions {
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        // Clone and collect into vector
        let vec: Vec<(Identifier, Option<GroupAction>)> =
            self.iter().map(|(k, v)| (*k, v.clone())).collect();

        // Serialize vector
        platform_encode_to_vec(vec, BINCODE_CONFIG, sdk.version())
            .expect(concat!("encode ", stringify!($name)))
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        // deserialize vector
        let vec: Vec<(Identifier, Option<GroupAction>)> =
            platform_versioned_decode_from_slice(buf, BINCODE_CONFIG, sdk.version())
                .expect(concat!("decode ", stringify!($name)));

        RetrievedValues::from_iter(vec)
    }
}

impl MockResponse for IdentitiesContractKeys {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        bincode::encode_to_vec(self, BINCODE_CONFIG).expect("encode IdentitiesContractKeys")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        bincode::decode_from_slice(buf, BINCODE_CONFIG)
            .expect("decode IdentitiesContractKeys")
            .0
    }
}

impl_mock_response!(Identity);

/// The fields of an identity with keys, or of a page of keys, as a mock stores them: the id,
/// the balance, the revision, the serialized keys and the key the next page starts after.
type MockedIdentityKeys = (Vec<u8>, Option<u64>, u64, Vec<Vec<u8>>, Option<u32>);

/// What the mocked form of an identity with keys starts with. No encoded [`Identity`] starts
/// with it, so the two are told apart.
const MOCKED_IDENTITY_KEYS_MARKER: &[u8] = b"identity-with-keys:";

fn mock_serialize_identity_keys(
    sdk: &MockDashPlatformSdk,
    id: &Identifier,
    balance: Option<u64>,
    revision: u64,
    public_keys: &BTreeMap<KeyID, IdentityPublicKey>,
    next_start_after: Option<KeyID>,
) -> Vec<u8> {
    let fields: MockedIdentityKeys = (
        id.to_vec(),
        balance,
        revision,
        public_keys
            .values()
            .map(|key| key.mock_serialize(sdk))
            .collect(),
        next_start_after,
    );
    let mut encoded = MOCKED_IDENTITY_KEYS_MARKER.to_vec();
    encoded.extend(bincode::encode_to_vec(fields, BINCODE_CONFIG).expect("encode identity keys"));
    encoded
}

fn mock_deserialize_identity_keys(
    sdk: &MockDashPlatformSdk,
    buf: &[u8],
) -> (
    Identifier,
    Option<u64>,
    u64,
    BTreeMap<KeyID, IdentityPublicKey>,
    Option<KeyID>,
) {
    let buf = buf
        .strip_prefix(MOCKED_IDENTITY_KEYS_MARKER)
        .expect("decode identity keys");
    let ((id, balance, revision, keys, next_start_after), _): (MockedIdentityKeys, _) =
        bincode::decode_from_slice(buf, BINCODE_CONFIG).expect("decode identity keys");
    let public_keys = keys
        .iter()
        .map(|key| {
            let key = IdentityPublicKey::mock_deserialize(sdk, key);
            (key.id(), key)
        })
        .collect();
    (
        Identifier::from_bytes(&id).expect("decode identity id"),
        balance,
        revision,
        public_keys,
        next_start_after,
    )
}

impl MockResponse for IdentityWithKeys {
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        mock_serialize_identity_keys(
            sdk,
            &self.id,
            self.balance,
            self.revision,
            &self.public_keys,
            self.next_start_after,
        )
    }

    /// A whole identity is fetched as its first page of keys and the pages after it once
    /// the network is known to serve them. A test that registered the whole [`Identity`] for
    /// the request is answered as a node would answer: with the first page of its keys, and
    /// the key the next page starts after when that page is full. An identity of less than a
    /// page is read back whichever way the SDK asks; a larger one needs its other pages
    /// registered too, as a node would be asked for them.
    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        if !buf.starts_with(MOCKED_IDENTITY_KEYS_MARKER) {
            let identity = Identity::mock_deserialize(sdk, buf);
            let page_size = sdk.version().drive_abci.query.max_returned_elements as usize;
            let whole = Self {
                id: identity.id(),
                balance: Some(identity.balance()),
                revision: identity.revision(),
                public_keys: identity.public_keys().clone(),
                next_start_after: None,
            };
            let first_page: Vec<IdentityPublicKey> = whole
                .public_keys_in_storage_order()
                .into_iter()
                .take(page_size)
                .cloned()
                .collect();
            let next_start_after = first_page
                .last()
                .filter(|_| first_page.len() == page_size)
                .map(|key| key.id());
            return Self {
                public_keys: first_page.into_iter().map(|key| (key.id(), key)).collect(),
                next_start_after,
                ..whole
            };
        }
        let (id, balance, revision, public_keys, next_start_after) =
            mock_deserialize_identity_keys(sdk, buf);
        Self {
            id,
            balance,
            revision,
            public_keys,
            next_start_after,
        }
    }
}

impl MockResponse for IdentityKeysPage {
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        mock_serialize_identity_keys(
            sdk,
            &self.identity_id,
            None,
            self.revision,
            &self.public_keys,
            self.next_start_after,
        )
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let (identity_id, _, revision, public_keys, next_start_after) =
            mock_deserialize_identity_keys(sdk, buf);
        Self {
            identity_id,
            revision,
            public_keys,
            next_start_after,
        }
    }
}
impl_mock_response!(IdentityPublicKey);
impl_mock_response!(Identifier);
impl_mock_response!(MasternodeProtocolVote);
impl_mock_response!(ResourceVote);
impl_mock_response!(ResourceVoteWithCount);
impl_mock_response!(u8);
impl_mock_response!(u16);
impl_mock_response!(u32);
impl_mock_response!(u64);
impl_mock_response!(Vote);
impl_mock_response!(ExtendedEpochInfo);
impl_mock_response!(FinalizedEpochInfo);
impl_mock_response!(ContestedResources);
impl_mock_response!(IdentityBalanceAndRevision);
impl_mock_response!(Contenders);
impl_mock_response!(Voters);
impl_mock_response!(VotePollsGroupedByTimestamp);
impl_mock_response!(PrefundedSpecializedBalance);
impl_mock_response!(TotalCreditsInPlatform);
impl_mock_response!(ElementFetchRequestItem);
impl_mock_response!(EvoNodeStatus);
impl_mock_response!(CurrentQuorumsInfo);
impl_mock_response!(Group);
impl_mock_response!(TokenPricingSchedule);
impl_mock_response!(RewardDistributionMoment);
impl_mock_response!(TokenPreProgrammedDistributions);
impl_mock_response!(PlatformAddress);
impl_mock_response!(AddressInfo);
impl_mock_response!(RecentAddressBalanceChanges);
impl_mock_response!(RecentCompactedAddressBalanceChanges);
impl_mock_response!(ShieldedPoolState);
impl_mock_response!(ShieldedNotesCount);
impl_mock_response!(ShieldedAnchors);
impl_mock_response!(MostRecentShieldedAnchor);
impl_mock_response!(ShieldedEncryptedNotes);
impl_mock_response!(ShieldedEncryptedNote);
impl_mock_response!(ShieldedNullifierStatuses);
impl_mock_response!(ShieldedNullifierStatus);

/// MockResponse for GroveTrunkQueryResult - panics when called because the Tree type
/// doesn't support serialization. Address sync operations should not be mocked.
impl MockResponse for GroveTrunkQueryResult {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        unimplemented!("GroveTrunkQueryResult does not support mock serialization - the Tree type is not serializable")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, _buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        unimplemented!("GroveTrunkQueryResult does not support mock deserialization - the Tree type is not serializable")
    }
}

/// MockResponse for PlatformAddressTrunkState - panics when called because the underlying
/// Tree type doesn't support serialization. Address sync operations should not be mocked.
impl MockResponse for PlatformAddressTrunkState {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        unimplemented!("PlatformAddressTrunkState does not support mock serialization - the Tree type is not serializable")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, _buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        unimplemented!("PlatformAddressTrunkState does not support mock deserialization - the Tree type is not serializable")
    }
}

impl MockResponse for drive_proof_verifier::DocumentCount {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let bincode_config = standard();
        bincode::encode_to_vec(self.0, bincode_config).expect("encode DocumentCount")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let bincode_config = standard();
        let (count, _): (u64, _) =
            bincode::decode_from_slice(buf, bincode_config).expect("decode DocumentCount");
        drive_proof_verifier::DocumentCount(count)
    }
}

/// Wire shape for `DocumentSplitCounts` mock round-trip:
/// `(in_key, key, count)` triples preserving the In dimension
/// AND the verified-vs-absent count distinction. Shared by
/// `mock_serialize`/`mock_deserialize` below — single source of
/// truth so the encode/decode generics align by construction,
/// and clippy's `type_complexity` lint (CI runs with
/// `-D warnings`) doesn't fire on the inline form.
type DocumentSplitCountTriples = Vec<(Option<Vec<u8>>, Vec<u8>, Option<u64>)>;

impl MockResponse for drive_proof_verifier::DocumentSplitCounts {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let bincode_config = standard();
        // Serialize as `(in_key, key, count)` triples so the In
        // dimension AND the verified-vs-absent count distinction
        // both survive the mock roundtrip. Required for compound
        // (`In + range + distinct`) test fixtures to keep their
        // `in_key` values, and for GroupByIn-absent-branch
        // fixtures to keep their `None` counts.
        let triples: DocumentSplitCountTriples = self
            .0
            .iter()
            .map(|e| (e.in_key.clone(), e.key.clone(), e.count))
            .collect();
        bincode::encode_to_vec(triples, bincode_config).expect("encode DocumentSplitCounts")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let bincode_config = standard();
        let (triples, _): (DocumentSplitCountTriples, _) =
            bincode::decode_from_slice(buf, bincode_config).expect("decode DocumentSplitCounts");
        let entries: Vec<drive_proof_verifier::SplitCountEntry> = triples
            .into_iter()
            .map(
                |(in_key, key, count)| drive_proof_verifier::SplitCountEntry { in_key, key, count },
            )
            .collect();
        drive_proof_verifier::DocumentSplitCounts::from_verified(entries)
    }
}

impl MockResponse for drive_proof_verifier::DocumentSum {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let bincode_config = standard();
        bincode::encode_to_vec(self.0, bincode_config).expect("encode DocumentSum")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let bincode_config = standard();
        let (sum, _): (i128, _) =
            bincode::decode_from_slice(buf, bincode_config).expect("decode DocumentSum");
        drive_proof_verifier::DocumentSum(sum)
    }
}

/// Wire shape for `DocumentSplitSums` mock round-trip. Mirrors
/// [`DocumentSplitCountTriples`] — preserves the `in_key` axis
/// and the verified-vs-absent sum distinction (`Option<i128>`)
/// across the roundtrip.
type DocumentSplitSumTriples = Vec<(Option<Vec<u8>>, Vec<u8>, Option<i128>)>;

impl MockResponse for drive_proof_verifier::DocumentSplitSums {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let bincode_config = standard();
        let triples: DocumentSplitSumTriples = self
            .0
            .iter()
            .map(|e| (e.in_key.clone(), e.key.clone(), e.sum))
            .collect();
        bincode::encode_to_vec(triples, bincode_config).expect("encode DocumentSplitSums")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let bincode_config = standard();
        let (triples, _): (DocumentSplitSumTriples, _) =
            bincode::decode_from_slice(buf, bincode_config).expect("decode DocumentSplitSums");
        let entries: Vec<drive_proof_verifier::SplitSumEntry> = triples
            .into_iter()
            .map(|(in_key, key, sum)| drive_proof_verifier::SplitSumEntry { in_key, key, sum })
            .collect();
        drive_proof_verifier::DocumentSplitSums(entries)
    }
}

impl MockResponse for drive_proof_verifier::DocumentAverage {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let bincode_config = standard();
        bincode::encode_to_vec((self.count, self.sum), bincode_config)
            .expect("encode DocumentAverage")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let bincode_config = standard();
        let ((count, sum), _): ((u64, i128), _) =
            bincode::decode_from_slice(buf, bincode_config).expect("decode DocumentAverage");
        drive_proof_verifier::DocumentAverage { count, sum }
    }
}

/// Wire shape for `DocumentSplitAverages` mock round-trip. Same
/// `(in_key, key)` axes as the sum variant, but carries both
/// `Option<u64>` (count) and `Option<i128>` (sum) so the verified-vs-
/// absent state of each axis can roundtrip independently.
type DocumentSplitAverageTuples = Vec<(Option<Vec<u8>>, Vec<u8>, Option<u64>, Option<i128>)>;

impl MockResponse for drive_proof_verifier::DocumentSplitAverages {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let bincode_config = standard();
        let tuples: DocumentSplitAverageTuples = self
            .0
            .iter()
            .map(|e| (e.in_key.clone(), e.key.clone(), e.count, e.sum))
            .collect();
        bincode::encode_to_vec(tuples, bincode_config).expect("encode DocumentSplitAverages")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let bincode_config = standard();
        let (tuples, _): (DocumentSplitAverageTuples, _) =
            bincode::decode_from_slice(buf, bincode_config).expect("decode DocumentSplitAverages");
        let entries: Vec<drive_proof_verifier::SplitAverageEntry> = tuples
            .into_iter()
            .map(
                |(in_key, key, count, sum)| drive_proof_verifier::SplitAverageEntry {
                    in_key,
                    key,
                    count,
                    sum,
                },
            )
            .collect();
        drive_proof_verifier::DocumentSplitAverages(entries)
    }
}

/// Wire shape for `DocumentRankedEntries` mock round-trip: the page's
/// `starting_rank`, then `(group key, axis tag, value)` triples in list
/// order — **order is the ranking**, so a map-shaped encoding (as used
/// nowhere here, but as would be the obvious alternative) would destroy
/// the answer.
///
/// `starting_rank` is part of the encoding rather than reconstructed as
/// `0` on decode, because it is exactly what an offset test needs to
/// assert: a mock that dropped it would make every expectation look
/// like an offset-0 query and quietly pass a round-trip that lost the
/// rank base.
///
/// The value is widened to `i128` across all three axes: `Count`
/// (`u64`) and `Sum` (`i64`) both fit losslessly, and `AvgFixedPoint`
/// is already an `i128`. One numeric column keeps the tuple flat while
/// the tag preserves which axis produced it, so a mock expectation
/// can't quietly turn a count into a sum.
/// One mock-serialized ranked entry: `(key, axis tag, value, in_key)`.
type MockRankedEntry = (Vec<u8>, u8, i128, Option<Vec<u8>>);
type DocumentRankedPage = (u64, Vec<MockRankedEntry>);

const RANKED_TAG_COUNT: u8 = 0;
const RANKED_TAG_SUM: u8 = 1;
const RANKED_TAG_AVG: u8 = 2;

impl MockResponse for drive_proof_verifier::DocumentRankedEntries {
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let bincode_config = standard();
        let triples: Vec<MockRankedEntry> = self
            .entries
            .iter()
            .map(|e| match e.value {
                drive_proof_verifier::RankedEntryValue::Count(count) => (
                    e.key.clone(),
                    RANKED_TAG_COUNT,
                    count as i128,
                    e.in_key.clone(),
                ),
                drive_proof_verifier::RankedEntryValue::Sum(sum) => {
                    (e.key.clone(), RANKED_TAG_SUM, sum as i128, e.in_key.clone())
                }
                drive_proof_verifier::RankedEntryValue::AvgFixedPoint(avg) => {
                    (e.key.clone(), RANKED_TAG_AVG, avg, e.in_key.clone())
                }
            })
            .collect();
        let page: DocumentRankedPage = (self.starting_rank, triples);
        bincode::encode_to_vec(page, bincode_config).expect("encode DocumentRankedEntries")
    }

    fn mock_deserialize(_sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let bincode_config = standard();
        let ((starting_rank, triples), _): (DocumentRankedPage, _) =
            bincode::decode_from_slice(buf, bincode_config).expect("decode DocumentRankedEntries");
        let entries: Vec<drive_proof_verifier::RankedEntry> = triples
            .into_iter()
            .map(|(key, tag, value, in_key)| {
                let value = match tag {
                    RANKED_TAG_COUNT => drive_proof_verifier::RankedEntryValue::Count(
                        u64::try_from(value).expect("a Count entry round-trips through i128"),
                    ),
                    RANKED_TAG_SUM => drive_proof_verifier::RankedEntryValue::Sum(
                        i64::try_from(value).expect("a Sum entry round-trips through i128"),
                    ),
                    RANKED_TAG_AVG => drive_proof_verifier::RankedEntryValue::AvgFixedPoint(value),
                    other => panic!("unknown ranked axis tag {other} in mock expectation"),
                };
                drive_proof_verifier::RankedEntry { in_key, key, value }
            })
            .collect();
        drive_proof_verifier::DocumentRankedEntries {
            starting_rank,
            entries,
        }
    }
}

impl MockResponse for drive_proof_verifier::DocumentHavingEntries {
    /// Rides the ranked page encoding with a starting rank of `0`: a
    /// having page is the same ordered `(group key, axis tag, value)`
    /// list, just addressed by value bound instead of by rank, and it
    /// has no rank base to preserve.
    fn mock_serialize(&self, sdk: &MockDashPlatformSdk) -> Vec<u8> {
        drive_proof_verifier::DocumentRankedEntries {
            starting_rank: 0,
            entries: self.entries.clone(),
        }
        .mock_serialize(sdk)
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let page = drive_proof_verifier::DocumentRankedEntries::mock_deserialize(sdk, buf);
        drive_proof_verifier::DocumentHavingEntries {
            entries: page.entries,
        }
    }
}

/// Wire shape for `ChainedDocuments` mock round-trip: both halves as
/// per-document CBOR lists.
type MockChainedHalves = (
    Vec<Vec<u8>>,
    Vec<Vec<u8>>,
    Vec<[u8; 32]>,
    Vec<EncodedContractDocumentRemoval>,
);

impl MockResponse for drive_proof_verifier::ChainedDocuments {
    /// Both halves as per-document CBOR, bincode-framed as
    /// `(inner, outer)` — list order IS the answer (inner-proof order,
    /// outer by first appearance), so a map-shaped encoding would
    /// destroy it.
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let bincode_config = standard();
        let halves: MockChainedHalves = (
            self.inner_documents
                .iter()
                .map(|d| d.to_cbor().expect("encode inner document"))
                .collect(),
            self.outer_documents
                .iter()
                .map(|d| d.to_cbor().expect("encode outer document"))
                .collect(),
            self.missing_outer_ids
                .iter()
                .map(|id| id.to_buffer())
                .collect(),
            self.removed_outer_documents
                .iter()
                .map(encode_removal_entry)
                .collect(),
        );
        bincode::encode_to_vec(halves, bincode_config).expect("encode ChainedDocuments")
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let bincode_config = standard();
        let ((inner, outer, missing, removed), _): (MockChainedHalves, _) =
            bincode::decode_from_slice(buf, bincode_config).expect("decode ChainedDocuments");
        let decode = |bufs: Vec<Vec<u8>>| {
            bufs.into_iter()
                .map(|b| {
                    Document::from_cbor(&b, None, None, sdk.version()).expect("decode document")
                })
                .collect()
        };
        drive_proof_verifier::ChainedDocuments {
            inner_documents: decode(inner),
            outer_documents: decode(outer),
            missing_outer_ids: missing.into_iter().map(Identifier::from).collect(),
            removed_outer_documents: removed.into_iter().map(decode_removal_entry).collect(),
        }
    }
}

/// Wire shape for one `CompositeDocuments` sub-result mock round-trip:
/// `(is_documents, documents, count triples)`, only one side populated.
type MockCompositeSubResult = (bool, Vec<Vec<u8>>, DocumentSplitCountTriples);

/// Wire shape for `CompositeDocuments` mock round-trip: the page as a
/// per-document CBOR list, then one entry per sub-query.
type MockCompositeShape = (
    Vec<Vec<u8>>,
    Vec<MockCompositeSubResult>,
    Vec<Vec<[u8; 32]>>,
    Vec<Vec<EncodedContractDocumentRemoval>>,
);

impl MockResponse for drive_proof_verifier::CompositeDocuments {
    /// The page and every documents sub-result as per-document CBOR,
    /// count sub-results as `(in_key, key, count)` triples, all
    /// bincode-framed in request order — list order IS the answer
    /// (page order, a join's first-appearance order), so a map-shaped
    /// encoding would destroy it.
    fn mock_serialize(&self, _sdk: &MockDashPlatformSdk) -> Vec<u8> {
        let bincode_config = standard();
        let encode = |documents: &[Document]| -> Vec<Vec<u8>> {
            documents
                .iter()
                .map(|d| d.to_cbor().expect("encode document"))
                .collect()
        };
        let shape: MockCompositeShape = (
            encode(&self.page_documents),
            self.sub_results
                .iter()
                .map(|result| match result {
                    drive_proof_verifier::CompositeSubQueryResult::Documents(documents) => {
                        (true, encode(documents), Vec::new())
                    }
                    drive_proof_verifier::CompositeSubQueryResult::Counts(entries) => (
                        false,
                        Vec::new(),
                        entries
                            .iter()
                            .map(|e| (e.in_key.clone(), e.key.clone(), e.count))
                            .collect(),
                    ),
                })
                .collect(),
            self.sub_result_missing_ids
                .iter()
                .map(|ids| ids.iter().map(|id| id.to_buffer()).collect())
                .collect(),
            self.sub_result_removals
                .iter()
                .map(|removals| removals.iter().map(encode_removal_entry).collect())
                .collect(),
        );
        bincode::encode_to_vec(shape, bincode_config).expect("encode CompositeDocuments")
    }

    fn mock_deserialize(sdk: &MockDashPlatformSdk, buf: &[u8]) -> Self
    where
        Self: Sized,
    {
        let bincode_config = standard();
        let ((page, sub_results, missing_ids, removals), _): (MockCompositeShape, _) =
            bincode::decode_from_slice(buf, bincode_config).expect("decode CompositeDocuments");
        let decode = |bufs: Vec<Vec<u8>>| -> Vec<Document> {
            bufs.into_iter()
                .map(|b| {
                    Document::from_cbor(&b, None, None, sdk.version()).expect("decode document")
                })
                .collect()
        };
        drive_proof_verifier::CompositeDocuments {
            page_documents: decode(page),
            sub_results: sub_results
                .into_iter()
                .map(|(is_documents, documents, triples)| {
                    if is_documents {
                        drive_proof_verifier::CompositeSubQueryResult::Documents(decode(documents))
                    } else {
                        drive_proof_verifier::CompositeSubQueryResult::Counts(
                            triples
                                .into_iter()
                                .map(
                                    |(in_key, key, count)| drive_proof_verifier::SplitCountEntry {
                                        in_key,
                                        key,
                                        count,
                                    },
                                )
                                .collect(),
                        )
                    }
                })
                .collect(),
            sub_result_missing_ids: missing_ids
                .into_iter()
                .map(|ids| ids.into_iter().map(Identifier::from).collect())
                .collect(),
            sub_result_removals: removals
                .into_iter()
                .map(|removals| removals.into_iter().map(decode_removal_entry).collect())
                .collect(),
        }
    }
}
