mod accessors;
pub mod entry_changes;
mod masternode_list_changes;
/// The saved forms of the platform state, one structure per version.
pub mod platform_state_for_saving;
pub mod recent;

use crate::error::Error;

use crate::platform_types::validator_set::ValidatorSet;
use derive_more::From;
use dpp::block::extended_block_info::ExtendedBlockInfo;
use dpp::dashcore::{ProTxHash, QuorumHash};
use dpp::serialization::{
    PlatformDeserializableFromVersionedStructureTrusted, PlatformSerializable,
};
use dpp::util::deserializer::ProtocolVersion;

use dpp::version::{PlatformVersion, TryFromPlatformVersioned, TryIntoPlatformVersioned};
use dpp::ProtocolError;
use indexmap::IndexMap;

use crate::config::PlatformConfig;
use crate::error::execution::ExecutionError;
pub use crate::platform_types::platform_state::accessors::PlatformStateV0Methods;
use crate::platform_types::platform_state::entry_changes::EntryChanges;
use crate::platform_types::platform_state::platform_state_for_saving::v1::PlatformStateForSavingV1;
use crate::platform_types::platform_state::platform_state_for_saving::v2::PlatformStateForSavingV2;
use crate::platform_types::platform_state::platform_state_for_saving::PlatformStateForSaving;
use crate::platform_types::signature_verification_quorum_set::{
    SignatureVerificationQuorumSet, SignatureVerificationQuorumSetV0Methods,
};
use dpp::block::block_info::BlockInfo;
use dpp::dashcore_rpc::json::MasternodeListItem;
use dpp::fee::default_costs::CachedEpochIndexFeeVersions;
use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
use dpp::reduced_platform_state::v0::{
    ReducedBlockInfoV0, ReducedPlatformStateV0, ReducedPreviousQuorumsV0,
    ReducedVerificationQuorumV0,
};
use dpp::reduced_platform_state::ReducedPlatformState;
use dpp::util::hash::hash_double;
use dpp::voting::emergency_switch::{EmergencySwitch, EmergencySwitchStatus};
use std::collections::BTreeMap;
use std::fmt::{Debug, Formatter};

/// Platform state
#[derive(Clone)]
pub struct PlatformState {
    /// Information about the genesis block
    pub genesis_block_info: Option<BlockInfo>, // TODO: we already have it in epoch 0
    /// Information about the last block
    pub last_committed_block_info: Option<ExtendedBlockInfo>,
    /// Current Version
    pub current_protocol_version_in_consensus: ProtocolVersion,
    /// upcoming protocol version
    pub next_epoch_protocol_version: ProtocolVersion,
    /// current quorum
    pub current_validator_set_quorum_hash: QuorumHash,
    /// next quorum
    pub next_validator_set_quorum_hash: Option<QuorumHash>,
    /// current validator set quorums
    /// The validator set quorums are a subset of the quorums, but they also contain the list of
    /// all members
    pub validator_sets: IndexMap<QuorumHash, ValidatorSet>,

    /// Quorums used for validating chain locks (400 60 for mainnet)
    pub chain_lock_validating_quorums: SignatureVerificationQuorumSet,

    /// Quorums used for validating instant locks
    pub instant_lock_validating_quorums: SignatureVerificationQuorumSet,

    /// current full masternode list
    pub full_masternode_list: BTreeMap<ProTxHash, MasternodeListItem>,

    /// current HPMN masternode list
    pub hpmn_masternode_list: BTreeMap<ProTxHash, MasternodeListItem>,

    /// The fee versions earlier epochs ran on. Saved with the state and not read by block
    /// execution: from protocol version 15 a refund uses the schedule of the epoch that stored
    /// the bytes, read from that epoch's tree, and before it the removing block's schedule.
    pub previous_fee_versions: CachedEpochIndexFeeVersions,

    /// True when a field carried only by the full saved record has changed since
    /// the state was last written in full. The masternode lists, validator sets
    /// and quorum sets are over a megabyte on mainnet and change on a minority of
    /// blocks, so the full record is rewritten only when this is set; every block
    /// still writes the small record holding the block info and quorum hashes.
    /// Not part of the saved record: a state read back from disk starts dirty.
    ///
    /// Drives the structure 0 store only. Under structure 1 the record is small
    /// and written every block, and the large collections track their own
    /// changes below.
    pub heavy_fields_dirty: bool,

    /// Which masternode entries the next store writes or deletes. Not part of
    /// the saved record.
    pub masternode_changes: EntryChanges<ProTxHash>,

    /// Which validator set entries the next store writes or deletes. Not part
    /// of the saved record.
    pub validator_set_changes: EntryChanges<QuorumHash>,

    /// Where each emergency switch stands (protocol version 16), as the block's
    /// evaluation left it, so the checks that refuse a gated state transition
    /// read no storage. A switch nobody has voted on is not in the map: its
    /// status is the default one. Not part of the saved record: the statuses
    /// are in Drive, written in the block that changes them, and are read from
    /// there when the state is loaded (`fetch_platform_state`).
    pub emergency_switch_statuses: BTreeMap<EmergencySwitch, EmergencySwitchStatus>,
}

fn hex_encoded_validator_sets(validator_sets: &IndexMap<QuorumHash, ValidatorSet>) -> String {
    let entries = validator_sets
        .iter()
        .map(|(k, v)| format!("{:?}: {:?}", k.to_string(), v))
        .collect::<Vec<_>>();
    format!("{:?}", entries)
}

impl Debug for PlatformState {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformState")
            .field("genesis_block_info", &self.genesis_block_info)
            .field("last_committed_block_info", &self.last_committed_block_info)
            .field(
                "current_protocol_version_in_consensus",
                &self.current_protocol_version_in_consensus,
            )
            .field(
                "next_epoch_protocol_version",
                &self.next_epoch_protocol_version,
            )
            .field(
                "current_validator_set_quorum_hash",
                &self.current_validator_set_quorum_hash.to_string(),
            )
            .field(
                "next_validator_set_quorum_hash",
                &self
                    .next_validator_set_quorum_hash
                    .as_ref()
                    .map_or(String::from("None"), |h| format!("Some({})", h)),
            )
            .field(
                "validator_sets",
                &hex_encoded_validator_sets(&self.validator_sets),
            )
            .field("full_masternode_list", &self.full_masternode_list)
            .field("hpmn_masternode_list", &self.hpmn_masternode_list)
            .field("previous_fee_versions", &self.previous_fee_versions)
            .field(
                "chain_lock_validating_quorums",
                &self.chain_lock_validating_quorums,
            )
            .field(
                "instant_lock_validating_quorums",
                &self.instant_lock_validating_quorums,
            )
            .field("heavy_fields_dirty", &self.heavy_fields_dirty)
            .field("masternode_changes", &self.masternode_changes)
            .field("validator_set_changes", &self.validator_set_changes)
            .finish()
    }
}

impl PlatformState {
    /// Get the state fingerprint: a hash over the whole state, the per-entry
    /// collections included.
    pub fn fingerprint(&self) -> Result<[u8; 32], Error> {
        Ok(hash_double(self.serialize_standalone_to_bytes()?))
    }

    /// The whole state in one record, for a standalone snapshot such as the
    /// file written beside a checkpoint. Structure 1 keeps the masternode list
    /// and the validator sets as entries in the database, so a structure 1
    /// record cannot be read on its own; this always writes structure 0.
    pub fn serialize_standalone_to_bytes(&self) -> Result<Vec<u8>, Error> {
        let config = PLATFORM_BINCODE_CONFIG;
        let saving_v1: PlatformStateForSavingV1 = self.try_into()?;
        bincode::encode_to_vec(PlatformStateForSaving::V1(saving_v1), config).map_err(|e| {
            ProtocolError::PlatformSerializationError(format!(
                "unable to serialize PlatformState: {}",
                e
            ))
            .into()
        })
    }

    /// Nothing on disk can be trusted to match this state: the next store
    /// rewrites the full record and every entry of the per-entry collections.
    pub fn mark_all_unsaved(&mut self) {
        self.heavy_fields_dirty = true;
        self.masternode_changes.mark_rewrite_all();
        self.validator_set_changes.mark_rewrite_all();
    }

    /// What the store just wrote is now what is on disk for this state.
    pub fn mark_saved(&mut self) {
        self.heavy_fields_dirty = false;
        self.masternode_changes.clear();
        self.validator_set_changes.clear();
    }

    /// Builds the reduced platform state that is written into the replicated grovedb
    /// state each block so a state-synced node can reconstruct the full platform state.
    ///
    /// `last_committed_block_info` describes the block currently being processed (it
    /// becomes the last committed block once the block finalizes); fields that are not
    /// known during proposal processing (app hash, block id hash, signature) are `None`.
    /// `quorum_positions` records the order of the validator sets, which is not
    /// otherwise recoverable from Core RPC during reconstruction.
    /// `consensus_params_record` is the consensus parameter record in force after the
    /// block, as the protobuf bytes the aux record holds; the platform state does not
    /// hold it.
    pub fn to_reduced_platform_state(
        &self,
        last_committed_block_info: Option<ReducedBlockInfoV0>,
        proposed_core_chain_locked_height: u32,
        consensus_params_record: Option<Vec<u8>>,
    ) -> ReducedPlatformState {
        ReducedPlatformState::V0(ReducedPlatformStateV0 {
            last_committed_block_info,
            current_protocol_version_in_consensus: self.current_protocol_version_in_consensus,
            next_epoch_protocol_version: self.next_epoch_protocol_version,
            current_validator_set_quorum_hash: self
                .current_validator_set_quorum_hash
                .to_byte_array()
                .into(),
            next_validator_set_quorum_hash: self
                .next_validator_set_quorum_hash
                .map(|quorum_hash| quorum_hash.to_byte_array().into()),
            previous_fee_versions: self
                .previous_fee_versions
                .iter()
                .map(|(epoch_index, fee_version)| (*epoch_index, fee_version.fee_version_number))
                .collect(),
            quorum_positions: self
                .validator_sets
                .keys()
                .map(|quorum_hash| quorum_hash.to_byte_array().into())
                .collect(),
            proposed_core_chain_locked_height,
            previous_chain_lock_quorums: to_reduced_previous_quorums(
                &self.chain_lock_validating_quorums,
            ),
            previous_instant_lock_quorums: to_reduced_previous_quorums(
                &self.instant_lock_validating_quorums,
            ),
            consensus_params_record,
        })
    }
    /// The default state at init chain
    pub fn default_with_protocol_versions(
        current_protocol_version_in_consensus: ProtocolVersion,
        next_epoch_protocol_version: ProtocolVersion,
        config: &PlatformConfig,
    ) -> Result<PlatformState, Error> {
        let platform_version = PlatformVersion::get(current_protocol_version_in_consensus)?;

        let state = PlatformState {
            last_committed_block_info: None,
            current_protocol_version_in_consensus,
            next_epoch_protocol_version,
            current_validator_set_quorum_hash: QuorumHash::all_zeros(),
            next_validator_set_quorum_hash: None,
            validator_sets: Default::default(),
            chain_lock_validating_quorums: SignatureVerificationQuorumSet::new(
                &config.chain_lock,
                platform_version,
            )?,
            instant_lock_validating_quorums: SignatureVerificationQuorumSet::new(
                &config.instant_lock,
                platform_version,
            )?,
            full_masternode_list: Default::default(),
            hpmn_masternode_list: Default::default(),
            genesis_block_info: None,
            previous_fee_versions: Default::default(),
            heavy_fields_dirty: true,
            masternode_changes: EntryChanges::all(),
            validator_set_changes: EntryChanges::all(),
            emergency_switch_statuses: Default::default(),
        };

        Ok(state)
    }
}

/// Captures the superseded quorums of a signature-verification quorum set for the reduced
/// platform state.
///
/// The CURRENT quorums are deliberately not captured: reconstruction re-derives them from
/// Core, where the set at a given core height is exactly what Core reports. The history is
/// the part Core cannot answer, so it is the part that has to be carried.
pub(crate) fn to_reduced_previous_quorums(
    quorum_set: &SignatureVerificationQuorumSet,
) -> Option<ReducedPreviousQuorumsV0> {
    let previous = quorum_set.previous_past_quorums()?;

    Some(ReducedPreviousQuorumsV0 {
        quorums: previous
            .quorums
            .iter()
            .map(|(quorum_hash, quorum)| ReducedVerificationQuorumV0 {
                quorum_hash: quorum_hash.to_byte_array().into(),
                public_key: quorum.public_key.to_bytes(),
                index: quorum.index,
            })
            .collect(),
        last_active_core_height: previous.last_active_core_height,
        updated_at_core_height: previous.updated_at_core_height,
        previous_change_height: previous.previous_change_height,
    })
}

impl PlatformSerializable for PlatformState {
    type Error = Error;

    fn serialize_to_bytes(&self) -> Result<Vec<u8>, Self::Error> {
        let platform_version = self.current_platform_version()?;
        let config = PLATFORM_BINCODE_CONFIG;
        let platform_state_for_saving: PlatformStateForSaving =
            self.try_into_platform_versioned(platform_version)?;
        bincode::encode_to_vec(platform_state_for_saving, config).map_err(|e| {
            ProtocolError::PlatformSerializationError(format!(
                "unable to serialize PlatformState: {}",
                e
            ))
            .into()
        })
    }
}

impl PlatformDeserializableFromVersionedStructureTrusted for PlatformState {
    fn versioned_deserialize_trusted(
        data: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized,
    {
        let config = PLATFORM_BINCODE_CONFIG;
        let platform_state_in_save_format: PlatformStateForSaving =
            bincode::decode_from_slice(data, config)
                .map_err(|e| {
                    ProtocolError::PlatformDeserializationError(format!(
                        "unable to deserialize PlatformStateForSaving: {}",
                        e
                    ))
                })?
                .0;

        platform_state_in_save_format
            .try_into_platform_versioned(platform_version)
            .map_err(|e: Error| ProtocolError::Generic(e.to_string()))
    }
}

impl TryFromPlatformVersioned<&PlatformState> for PlatformStateForSaving {
    type Error = Error;
    fn try_from_platform_versioned(
        value: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Self::Error> {
        match platform_version
            .drive_abci
            .structs
            .platform_state_for_saving_structure_default
        {
            0 => {
                let saving_v1: PlatformStateForSavingV1 = value.try_into()?;
                Ok(saving_v1.into())
            }
            1 => Ok(PlatformStateForSavingV2::from(value).into()),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "PlatformStateForSaving::try_from_platform_versioned(&PlatformState)"
                    .to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}

impl TryFromPlatformVersioned<PlatformState> for PlatformStateForSaving {
    type Error = Error;
    fn try_from_platform_versioned(
        value: PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Self::Error> {
        match platform_version
            .drive_abci
            .structs
            .platform_state_for_saving_structure_default
        {
            0 => {
                let saving_v1: PlatformStateForSavingV1 = value.try_into()?;
                Ok(saving_v1.into())
            }
            1 => Ok(PlatformStateForSavingV2::from(&value).into()),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "PlatformStateForSaving::try_from_platform_versioned(PlatformState)"
                    .to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}

impl TryFromPlatformVersioned<PlatformStateForSaving> for PlatformState {
    type Error = Error;

    fn try_from_platform_versioned(
        value: PlatformStateForSaving,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Self::Error> {
        match value {
            PlatformStateForSaving::V0(retired) => match retired {},
            PlatformStateForSaving::V1(v1) => {
                match platform_version.drive_abci.structs.platform_state_structure {
                    0 => PlatformState::try_from(v1),
                    version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                        method:
                            "PlatformState::try_from_platform_versioned(PlatformStateForSavingV1)"
                                .to_string(),
                        known_versions: vec![0],
                        received: version,
                    })),
                }
            }
            // The record alone is not the state: its masternode list and
            // validator sets are entries in the database, read together with it
            // by `fetch_platform_state`.
            PlatformStateForSaving::V2(_) => {
                Err(Error::Execution(ExecutionError::CorruptedCachedState(
                    "a structure 1 platform state record is only readable together with its \
                     entries; load it through fetch_platform_state"
                        .to_string(),
                )))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod versioned_deserialize {
        use super::*;
        use crate::test::fixture::platform_state::{
            PLATFORM_STATE_V3_TESTNET, PLATFORM_STATE_V8_DEVNET, PLATFORM_STATE_V8_DEVNET_SUPPORTED,
        };
        use platform_version::error::PlatformVersionError;
        use platform_version::version::v3::PLATFORM_V3;
        use platform_version::version::v9::PLATFORM_V9;
        use std::ops::Deref;

        #[test]
        fn should_reject_legacy_bls_state_from_testnet_with_upgrade_instructions() {
            let serialized_state =
                hex::decode(PLATFORM_STATE_V3_TESTNET.deref()).expect("failed to decode hex");

            let error =
                match PlatformState::versioned_deserialize_trusted(&serialized_state, &PLATFORM_V3)
                {
                    Ok(_) => panic!("legacy state must require an intermediate upgrade"),
                    Err(error) => error,
                };
            assert!(matches!(
                error,
                ProtocolError::PlatformDeserializationError(_)
            ));
            assert!(error.to_string().contains("v4.0.0"));
            assert!(error.to_string().contains("commit at least one block"));
        }

        /// Serializing through the borrowed conversion must preserve the saved format.
        #[test]
        fn should_preserve_pre_change_serialization_hash() {
            let serialized_state = hex::decode(PLATFORM_STATE_V8_DEVNET_SUPPORTED.deref())
                .expect("failed to decode hex");

            let state =
                PlatformState::versioned_deserialize_trusted(&serialized_state, &PLATFORM_V9)
                    .expect("failed to deserialize state");

            // Generated with serialize_to_bytes() at pre-change commit
            // 9dfffa611a9554cb14c9464374c8de1356c1d92f, using the fixture above.
            assert_eq!(
                hex::encode(hash_double(
                    state.serialize_to_bytes().expect("borrowed serialize")
                )),
                "079e5cb38c07a9e1818a4a71a40fe8936e7c93bf2fec39c7d346afa215b76679"
            );
        }

        #[test]
        fn should_reject_a_saved_state_with_an_unknown_fee_version() {
            fn is_unknown_version(error: &Error) -> bool {
                matches!(
                    error,
                    Error::Protocol(ProtocolError::PlatformVersionError(
                        PlatformVersionError::UnknownVersionError(_)
                    ))
                )
            }

            let bytes = hex::decode(PLATFORM_STATE_V8_DEVNET_SUPPORTED.deref()).unwrap();
            let state = PlatformState::versioned_deserialize_trusted(&bytes, &PLATFORM_V9).unwrap();

            let mut v1 = PlatformStateForSavingV1::try_from(&state).unwrap();
            v1.previous_fee_versions.insert(7, 1);
            assert!(PlatformState::try_from(v1.clone()).is_ok());
            v1.previous_fee_versions.insert(7, u32::MAX);
            let error = PlatformState::try_from(v1).expect_err("expected an error");
            assert!(is_unknown_version(&error), "{error:?}");

            let mut v2 = PlatformStateForSavingV2::from(&state);
            v2.validator_set_quorum_hashes.clear();
            v2.previous_fee_versions.insert(7, 1);
            assert!(v2.clone().into_platform_state(vec![], vec![]).is_ok());
            v2.previous_fee_versions.insert(7, u32::MAX);
            let error = v2
                .into_platform_state(vec![], vec![])
                .expect_err("expected an error");
            assert!(is_unknown_version(&error), "{error:?}");
        }

        #[test]
        fn should_preserve_supported_storage_tags_and_bytes() {
            let bytes = hex::decode(PLATFORM_STATE_V8_DEVNET_SUPPORTED.deref()).unwrap();
            let state = PlatformState::versioned_deserialize_trusted(&bytes, &PLATFORM_V9).unwrap();
            let config = PLATFORM_BINCODE_CONFIG;
            let v1 = PlatformStateForSavingV1::try_from(&state).unwrap();
            for quorums in [
                &v1.chain_lock_validating_quorums,
                &v1.instant_lock_validating_quorums,
            ] {
                let encoded = bincode::encode_to_vec(quorums, config).unwrap();
                assert_eq!(encoded[0], 2, "quorum storage tag must remain V2");
            }
            let v2 = PlatformStateForSavingV2::from(&state);
            for (tag, record) in [
                (1, PlatformStateForSaving::V1(v1)),
                (2, PlatformStateForSaving::V2(v2)),
            ] {
                let encoded = bincode::encode_to_vec(record, config).unwrap();
                assert_eq!(encoded[0], tag, "platform storage tag must not change");
                let (decoded, consumed): (PlatformStateForSaving, _) =
                    bincode::borrow_decode_from_slice(&encoded, config).unwrap();
                assert_eq!(consumed, encoded.len());
                assert_eq!(bincode::encode_to_vec(decoded, config).unwrap(), encoded);
            }
        }

        #[test]
        fn should_reject_devnet_state_containing_legacy_quorums() {
            let serialized_state =
                hex::decode(PLATFORM_STATE_V8_DEVNET.deref()).expect("failed to decode hex");

            let error =
                match PlatformState::versioned_deserialize_trusted(&serialized_state, &PLATFORM_V9)
                {
                    Ok(_) => panic!("legacy quorums must require an intermediate upgrade"),
                    Err(error) => error,
                };
            assert!(matches!(
                error,
                ProtocolError::PlatformDeserializationError(_)
            ));
            assert!(error.to_string().contains("v4.0.0"));
        }
    }
}
