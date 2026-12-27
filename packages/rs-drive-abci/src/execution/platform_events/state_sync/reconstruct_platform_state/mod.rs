use crate::abci::AbciError;
use crate::error::Error;
use crate::platform_types::platform::{validate_consensus_params_record, Platform};
use crate::platform_types::platform_state::entry_changes::EntryChanges;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::platform_types::signature_verification_quorum_set::{
    Quorums, SignatureVerificationQuorumSet, SignatureVerificationQuorumSetV0Methods,
    VerificationQuorum,
};
use crate::platform_types::validator_set::ValidatorSet;
use crate::rpc::core::CoreRPCLike;
use dpp::block::extended_block_info::v0::ExtendedBlockInfoV0;
use dpp::block::extended_block_info::ExtendedBlockInfo;
use dpp::bls::PublicKey as BlsPublicKey;
use dpp::dashcore::QuorumHash;
use dpp::fee::default_costs::CachedEpochIndexFeeVersions;
use dpp::platform_value::Bytes32;
use dpp::reduced_platform_state::v0::ReducedPreviousQuorumsV0;
use dpp::reduced_platform_state::ReducedPlatformState;
use dpp::version::fee::FeeVersion;
use dpp::version::PlatformVersion;
use indexmap::IndexMap;
use prost::Message;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tenderdash_abci::proto::types::ConsensusParams;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Reconstructs the full in-memory platform state after a state sync snapshot
    /// restore, and persists it to aux storage so it survives restarts.
    ///
    /// ## Expected state
    ///
    /// The restored grovedb contains the reduced platform state that
    /// `run_block_proposal` 2 wrote while processing the snapshot block, i.e. the
    /// state after the whole block including `validator_set_update`, immediately
    /// before the root hash was computed. Reconstruction:
    ///
    /// 1. restores the scalar fields (protocol versions, quorum hashes, fee versions)
    ///    directly from the reduced state;
    /// 2. re-derives the masternode lists and quorums from Core, in memory only, via
    ///    `rebuild_core_info_in_memory`; the restored grovedb already holds every
    ///    masternode identity, so nothing is written and the root hash cannot change;
    /// 3. restores the validator set order recorded by the source (`quorum_positions`),
    ///    which cannot be recovered from Core RPC;
    /// 4. loads the emergency switch statuses from the restored Drive, as a restart does;
    /// 5. writes the consensus parameter record the reduced state carries to aux storage,
    ///    where block execution and check tx read it, and refuses a record that does not
    ///    decode or is incomplete;
    /// 6. advances the state to the snapshot block with the same next-into-current
    ///    validator set rotation the source node performed when it finalized that block,
    ///    persists the state to aux storage, and publishes it only after that commit so
    ///    the `info` handler reports the snapshot height and app hash after both this
    ///    restore and any later restart.
    pub fn reconstruct_platform_state(
        &self,
        app_hash: &[u8; 32],
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let reduced_platform_state = self
            .fetch_reduced_platform_state(None, platform_version)?
            .ok_or_else(|| {
                AbciError::StateSyncInternalError(
                    "reconstruct_platform_state restored snapshot does not contain a reduced \
                     platform state (was it taken before the protocol version that writes it?)"
                        .to_string(),
                )
            })?;
        let ReducedPlatformState::V0(saved) = reduced_platform_state;

        // Everything below runs with the platform version the snapshot's chain was
        // actually on, which may lag the version this binary considers latest.
        let state_platform_version =
            PlatformVersion::get(saved.current_protocol_version_in_consensus)?;

        // The app hash covers the record's bytes, so a record that does not decode or is
        // incomplete is the chain's own, and this node cannot follow that chain: refuse
        // the restore, before Dash Core is asked for anything.
        let consensus_params_record = saved
            .consensus_params_record
            .as_deref()
            .map(decode_consensus_params_record)
            .transpose()?;

        // Restore the fee versions of previous epochs faithfully, by version number
        let previous_fee_versions: CachedEpochIndexFeeVersions = saved
            .previous_fee_versions
            .iter()
            .map(|(epoch_index, fee_version_number)| {
                Ok((*epoch_index, FeeVersion::get(*fee_version_number)?))
            })
            .collect::<Result<_, dpp::version::PlatformVersionError>>()?;

        let mut platform_state = PlatformState {
            genesis_block_info: None,
            last_committed_block_info: None,
            current_protocol_version_in_consensus: saved.current_protocol_version_in_consensus,
            next_epoch_protocol_version: saved.next_epoch_protocol_version,
            current_validator_set_quorum_hash: QuorumHash::from_byte_array(
                saved.current_validator_set_quorum_hash.to_buffer(),
            ),
            next_validator_set_quorum_hash: saved
                .next_validator_set_quorum_hash
                .map(|quorum_hash| QuorumHash::from_byte_array(quorum_hash.to_buffer())),
            validator_sets: Default::default(),
            chain_lock_validating_quorums: SignatureVerificationQuorumSet::new(
                &self.config.chain_lock,
                state_platform_version,
            )?,
            instant_lock_validating_quorums: SignatureVerificationQuorumSet::new(
                &self.config.instant_lock,
                state_platform_version,
            )?,
            full_masternode_list: Default::default(),
            hpmn_masternode_list: Default::default(),
            previous_fee_versions,
            // Nothing in aux storage describes this state yet (the restore wiped it), so
            // the first store must write the full record and every per-entry collection.
            heavy_fields_dirty: true,
            masternode_changes: EntryChanges::all(),
            validator_set_changes: EntryChanges::all(),
            // Loaded from the restored Drive below.
            emergency_switch_statuses: Default::default(),
        };

        let saved_block_info =
            saved
                .last_committed_block_info
                .ok_or(AbciError::StateSyncInternalError(
                    "reconstruct_platform_state reduced platform state has no last committed \
                     block info"
                        .to_string(),
                ))?;

        let current_block_info: ExtendedBlockInfo = ExtendedBlockInfoV0 {
            basic_info: saved_block_info.basic_info,
            app_hash: *app_hash,
            quorum_hash: saved_block_info.quorum_hash.to_buffer(),
            proposer_pro_tx_hash: saved_block_info.proposer_pro_tx_hash.to_buffer(),
            // The block id hash, signature and round are not part of the reduced state
            // (they are unknown while the block executes, and the round must not affect
            // the app hash). They are zero until the next block is finalized; proofs are
            // refused until then, see `ensure_block_proof_metadata_is_available`.
            block_id_hash: [0u8; 32],
            signature: [0u8; 96],
            round: 0,
        }
        .into();

        // Rebuild the Core-derived state in memory only, from scratch, at the core height
        // the snapshot block ran with. The restored grovedb already
        // holds every masternode identity as the source chain wrote it; rewriting them
        // here would be thousands of no-op writes at best and a root-hash mismatch at
        // worst, and the caller compares the root hash against the snapshot afterwards.
        //
        // The transaction is read through here and takes the aux writes at the end. Aux
        // writes are not part of the root hash, so committing them cannot change the app
        // hash the caller verified.
        let aux_transaction = self.drive.grove.start_transaction();
        self.rebuild_core_info_in_memory(
            &mut platform_state,
            saved.proposed_core_chain_locked_height,
            &aux_transaction,
            state_platform_version,
        )?;

        // The validator sets live in the platform state, NOT in grovedb, so the caller's
        // app-hash equality check cannot see a disagreement between what Core just handed
        // us and what the snapshot source actually ran with. `quorum_positions` is the
        // consensus-covered list of validator set hashes from the source, so require an
        // exact match before publishing anything: a restored node running with validator
        // sets the chain never agreed on is worse than no restore at all, and the caller
        // turns this error into a REJECT_SNAPSHOT.
        let derived_validator_sets: BTreeSet<[u8; 32]> = platform_state
            .validator_sets()
            .keys()
            .map(|quorum_hash| quorum_hash.to_byte_array())
            .collect();
        let saved_validator_sets: BTreeSet<[u8; 32]> = saved
            .quorum_positions
            .iter()
            .map(|quorum_hash| quorum_hash.to_buffer())
            .collect();
        if derived_validator_sets != saved_validator_sets {
            return Err(AbciError::StateSyncInternalError(format!(
                "reconstruct_platform_state validator sets re-derived from Core do not match the \
                 snapshot: {} derived, {} saved, {} only in Core, {} only in the snapshot",
                derived_validator_sets.len(),
                saved_validator_sets.len(),
                derived_validator_sets
                    .difference(&saved_validator_sets)
                    .count(),
                saved_validator_sets
                    .difference(&derived_validator_sets)
                    .count(),
            ))
            .into());
        }

        // Core RPC returns quorums in an order that need not match the incremental
        // order the source node maintained; restore the recorded order.
        sort_validator_sets_by_saved_positions(
            platform_state.validator_sets_mut(),
            &saved.quorum_positions,
        );

        // Reinstate the signature-verification quorum HISTORY. The rebuild above
        // derived the current sets from Core — which is exact, the quorums of a type at a
        // core height are whatever Core reports — but it was given `platform_state = None`
        // and so could not produce any previous set. That history is consensus-relevant:
        // `select_quorums` uses the previous set for locks signed within `SIGN_OFFSET`
        // core blocks of a change, and for instant locks there is no Core fallback, so a
        // restored node missing it would reject an asset lock proof the network accepted.
        restore_previous_quorums(
            platform_state.chain_lock_validating_quorums_mut(),
            saved.previous_chain_lock_quorums.as_ref(),
        )?;
        restore_previous_quorums(
            platform_state.instant_lock_validating_quorums_mut(),
            saved.previous_instant_lock_quorums.as_ref(),
        )?;

        let block_height = saved_block_info.basic_info.height;

        // The emergency switch statuses are not part of the saved state either: they live
        // in Drive, which the snapshot carried, and a restart reads them from there.
        Self::load_emergency_switch_statuses(
            &self.drive,
            &mut platform_state,
            Some(&aux_transaction),
        )?;

        // The consensus parameter record goes back to aux storage, where the witness limit
        // and the next parameter update read it. A chain without a record restores to a
        // node without one, which the wipe left.
        if let Some(record) = consensus_params_record.as_ref() {
            self.store_consensus_params(record, &aux_transaction, state_platform_version)?;
        }

        // Advance the state to the snapshot block: rotates next-into-current exactly as
        // the source did on finalization, persists to aux storage and publishes the
        // state for the info handler.
        // Prepare and persist the state without publishing it. A failed commit must
        // leave the in-memory state describing the empty, wiped database; publishing
        // before the commit creates a root/height mismatch that makes `info` panic.
        if let Some(next_validator_set_quorum_hash) =
            platform_state.take_next_validator_set_quorum_hash()
        {
            platform_state.set_current_validator_set_quorum_hash(next_validator_set_quorum_hash);
        }
        platform_state.set_last_committed_block_info(Some(current_block_info));
        platform_state.set_genesis_block_info(None);
        self.store_platform_state(
            &platform_state,
            Some(&aux_transaction),
            state_platform_version,
        )?;
        let commit_result = self.drive.grove.commit_transaction(aux_transaction);
        let commit_result = commit_result.value;
        if let Err(error) = commit_result {
            return Err(AbciError::StateSyncInternalError(format!(
                "reconstruct_platform_state unable to commit aux transaction: {}",
                error
            ))
            .into());
        }
        self.state.store(Arc::new(platform_state));
        // No proof can be made of this state: its block signature is not known before the
        // next block is finalized.
        self.restored_snapshot_height
            .store(block_height, Ordering::Relaxed);

        tracing::debug!(
            block_height,
            app_hash = hex::encode(app_hash),
            "[state_sync] platform state reconstructed",
        );

        Ok(())
    }
}

/// Decodes the consensus parameter record of a reduced platform state and checks that it
/// is one block execution can use.
fn decode_consensus_params_record(record_bytes: &[u8]) -> Result<ConsensusParams, Error> {
    let record = ConsensusParams::decode(record_bytes).map_err(|error| {
        AbciError::StateSyncInternalError(format!(
            "reconstruct_platform_state consensus parameter record does not decode: {error}"
        ))
    })?;
    validate_consensus_params_record(&record).map_err(|error| {
        AbciError::StateSyncInternalError(format!(
            "reconstruct_platform_state consensus parameter record is not usable: {error}"
        ))
    })?;
    Ok(record)
}

/// Reinstates the superseded quorums of a signature-verification quorum set exactly as the
/// snapshot source held them.
///
/// `None` is a legitimate answer (the source had seen no quorum change yet) and leaves the
/// set without a history, which is what the source had.
fn restore_previous_quorums(
    quorum_set: &mut SignatureVerificationQuorumSet,
    saved: Option<&ReducedPreviousQuorumsV0>,
) -> Result<(), Error> {
    let Some(saved) = saved else {
        return Ok(());
    };

    let quorums = saved
        .quorums
        .iter()
        .map(|quorum| {
            let public_key = BlsPublicKey::try_from(quorum.public_key.as_slice()).map_err(|e| {
                AbciError::StateSyncInternalError(format!(
                    "reconstruct_platform_state previous quorum {} has an undeserializable public \
                     key: {}",
                    hex::encode(quorum.quorum_hash.to_buffer()),
                    e
                ))
            })?;

            Ok((
                QuorumHash::from_byte_array(quorum.quorum_hash.to_buffer()),
                VerificationQuorum {
                    public_key,
                    index: quorum.index,
                },
            ))
        })
        .collect::<Result<Quorums<VerificationQuorum>, Error>>()?;

    quorum_set.restore_previous_past_quorums(
        quorums,
        saved.last_active_core_height,
        saved.updated_at_core_height,
        saved.previous_change_height,
    );

    Ok(())
}

/// Sorts the validator sets into the order recorded in the reduced platform state.
///
/// Validator sets not present in the recorded order (which should not happen when the
/// reduced state and Core agree on the quorum list) sort last, preserving their
/// relative order.
fn sort_validator_sets_by_saved_positions(
    validator_sets: &mut IndexMap<QuorumHash, ValidatorSet>,
    quorum_positions: &[Bytes32],
) {
    let lookup_table: BTreeMap<&[u8], usize> = quorum_positions
        .iter()
        .enumerate()
        .map(|(position, quorum_hash)| (quorum_hash.as_slice(), position))
        .collect();

    validator_sets.sort_by(|a_hash, _, b_hash, _| {
        let a_position = lookup_table
            .get(a_hash.as_byte_array().as_slice())
            .unwrap_or(&usize::MAX);
        let b_position = lookup_table
            .get(b_hash.as_byte_array().as_slice())
            .unwrap_or(&usize::MAX);

        a_position.cmp(b_position)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test::fixture::abci::complete_consensus_params;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::block::block_info::BlockInfo;
    use dpp::reduced_platform_state::v0::{ReducedBlockInfoV0, ReducedPlatformStateV0};

    fn quorum_hash(seed: u8) -> QuorumHash {
        let mut bytes = [0u8; 32];
        bytes[31] = seed;
        QuorumHash::from_byte_array(bytes)
    }

    /// A reduced platform state as a block writes it, carrying `record`.
    fn reduced_state_with_record(record: Option<Vec<u8>>) -> ReducedPlatformState {
        let platform_version = PlatformVersion::latest();
        ReducedPlatformState::V0(ReducedPlatformStateV0 {
            last_committed_block_info: Some(ReducedBlockInfoV0 {
                basic_info: BlockInfo::default_with_time(1_700_000_000_000),
                quorum_hash: [1u8; 32].into(),
                proposer_pro_tx_hash: [2u8; 32].into(),
            }),
            current_protocol_version_in_consensus: platform_version.protocol_version,
            next_epoch_protocol_version: platform_version.protocol_version,
            current_validator_set_quorum_hash: [1u8; 32].into(),
            next_validator_set_quorum_hash: None,
            previous_fee_versions: Default::default(),
            quorum_positions: vec![],
            proposed_core_chain_locked_height: 1,
            previous_chain_lock_quorums: None,
            previous_instant_lock_quorums: None,
            consensus_params_record: record,
        })
    }

    /// The app hash covers the record: two blocks that differ only in the record they
    /// leave in force end on different roots, and the same record gives the same root.
    #[test]
    fn should_change_the_app_hash_when_the_consensus_parameter_record_changes() {
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_version = PlatformVersion::latest();
        let root_with = |record: Option<Vec<u8>>| {
            let transaction = platform.drive.grove.start_transaction();
            platform
                .store_reduced_platform_state(
                    &reduced_state_with_record(record),
                    Some(&transaction),
                    platform_version,
                )
                .expect("store the reduced state");
            platform
                .drive
                .grove
                .root_hash(Some(&transaction), &platform_version.drive.grove_version)
                .unwrap()
                .expect("root hash")
        };

        let record = complete_consensus_params(0);
        let mut changed = record.clone();
        changed
            .block
            .as_mut()
            .expect("block group")
            .max_witness_bytes += 1;
        // The threshold is an optional field: present with the default differs from absent.
        let mut without_threshold = record.clone();
        without_threshold
            .validator
            .as_mut()
            .expect("validator group")
            .voting_power_threshold = None;

        let root = root_with(Some(record.encode_to_vec()));
        assert_eq!(root, root_with(Some(record.encode_to_vec())));
        assert_ne!(root, root_with(Some(changed.encode_to_vec())));
        assert_ne!(root, root_with(Some(without_threshold.encode_to_vec())));
        assert_ne!(root, root_with(None));
    }

    /// A snapshot whose consensus parameter record cannot be used is refused: the restore
    /// fails before anything is asked of Dash Core or written, which the chunk handler
    /// answers with a rejected snapshot.
    #[test]
    fn should_refuse_a_reduced_state_with_a_broken_consensus_parameter_record() {
        let platform_version = PlatformVersion::latest();
        let mut incomplete = complete_consensus_params(0);
        incomplete.timeout = None;
        let mut without_threshold = complete_consensus_params(0);
        without_threshold
            .validator
            .as_mut()
            .expect("validator group")
            .voting_power_threshold = None;

        for (record, expected) in [
            (vec![0xff], "does not decode"),
            (vec![], "is not usable"),
            (incomplete.encode_to_vec(), "is not usable"),
            (without_threshold.encode_to_vec(), "is not usable"),
        ] {
            // The mock answers no Core call: reaching one would fail the test differently.
            let platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();
            let state_before = platform.state.load_full();
            platform
                .store_reduced_platform_state(
                    &reduced_state_with_record(Some(record)),
                    None,
                    platform_version,
                )
                .expect("store the reduced state");

            let error = platform
                .reconstruct_platform_state(&[3u8; 32], platform_version)
                .expect_err("a broken record must fail the reconstruction");
            assert!(
                matches!(
                    &error,
                    Error::Abci(AbciError::StateSyncInternalError(message))
                        if message.contains("consensus parameter record")
                            && message.contains(expected)
                ),
                "expected a record that {expected}, got {error:?}"
            );
            assert_eq!(
                platform
                    .fetch_consensus_params(None, platform_version)
                    .expect("read the record"),
                None,
                "a refused record must not be written"
            );
            assert_eq!(
                platform.state.load().last_committed_block_height(),
                state_before.last_committed_block_height(),
                "a refused restore must not publish a state"
            );
        }
    }

    #[test]
    fn should_accept_a_complete_consensus_parameter_record() {
        let record = complete_consensus_params(0);
        assert_eq!(
            decode_consensus_params_record(&record.encode_to_vec()).expect("a usable record"),
            record
        );
    }

    /// The quorum-set history that travels with a snapshot must come back byte for byte,
    /// including `previous_change_height` — `set_previous_past_quorums` DERIVES that field
    /// from whatever the set already holds, which on a freshly reconstructed set is
    /// nothing, so restoring through it would silently lose it and change which quorums
    /// `select_quorums` considers verifiable.
    #[test]
    fn should_restore_the_previous_quorum_history_verbatim() {
        use crate::config::ChainLockConfig;
        use crate::platform_types::platform_state::to_reduced_previous_quorums;
        use dpp::bls::SecretKey;
        use rand::rngs::StdRng;
        use rand::SeedableRng;

        let mut rng = StdRng::seed_from_u64(11);
        let quorums: Quorums<VerificationQuorum> = [(1u8, None), (2u8, Some(3u32))]
            .into_iter()
            .map(|(seed, index)| {
                (
                    quorum_hash(seed),
                    VerificationQuorum {
                        public_key: SecretKey::random(&mut rng).public_key(),
                        index,
                    },
                )
            })
            .collect();

        let mut source = SignatureVerificationQuorumSet::new(
            &ChainLockConfig::default_100_67(),
            PlatformVersion::latest(),
        )
        .expect("should build quorum set");
        // Two changes, so `previous_change_height` is populated and can be lost
        source.set_previous_past_quorums(quorums.clone(), 900, 950);
        source.set_previous_past_quorums(quorums.clone(), 990, 995);

        let saved = to_reduced_previous_quorums(&source).expect("should capture the history");

        let mut restored = SignatureVerificationQuorumSet::new(
            &ChainLockConfig::default_100_67(),
            PlatformVersion::latest(),
        )
        .expect("should build quorum set");
        restore_previous_quorums(&mut restored, Some(&saved)).expect("should restore");

        let source_previous = source.previous_past_quorums().expect("source has history");
        let restored_previous = restored
            .previous_past_quorums()
            .expect("restored must have history");

        assert_eq!(
            restored_previous.last_active_core_height,
            source_previous.last_active_core_height
        );
        assert_eq!(
            restored_previous.updated_at_core_height,
            source_previous.updated_at_core_height
        );
        assert_eq!(
            restored_previous.previous_change_height,
            source_previous.previous_change_height
        );
        assert_eq!(restored_previous.previous_change_height, Some(950));

        assert_eq!(
            restored_previous.quorums.len(),
            source_previous.quorums.len()
        );
        for (quorum_hash, source_quorum) in source_previous.quorums.iter() {
            let restored_quorum = restored_previous
                .quorums
                .get(quorum_hash)
                .expect("every quorum must be restored");
            assert_eq!(restored_quorum.public_key, source_quorum.public_key);
            assert_eq!(restored_quorum.index, source_quorum.index);
        }
    }

    /// A set with no history restores to no history, not to an empty one — an empty
    /// previous set would make `select_quorums` consider locks verifiable against nothing.
    #[test]
    fn should_leave_a_set_without_history_alone() {
        use crate::config::ChainLockConfig;

        let mut restored = SignatureVerificationQuorumSet::new(
            &ChainLockConfig::default_100_67(),
            PlatformVersion::latest(),
        )
        .expect("should build quorum set");
        restore_previous_quorums(&mut restored, None).expect("should restore");
        assert!(!restored.has_previous_past_quorums());
    }

    #[test]
    fn should_sort_validator_sets_into_saved_positions() {
        use dpp::bls::SecretKey;
        use dpp::core_types::validator_set::v0::ValidatorSetV0;
        use rand::rngs::StdRng;
        use rand::SeedableRng;

        let mut rng = StdRng::seed_from_u64(7);
        let mut validator_sets: IndexMap<QuorumHash, ValidatorSet> = IndexMap::new();
        for seed in [1u8, 2, 3] {
            validator_sets.insert(
                quorum_hash(seed),
                ValidatorSet::V0(ValidatorSetV0 {
                    quorum_hash: quorum_hash(seed),
                    quorum_index: None,
                    core_height: 100,
                    members: Default::default(),
                    threshold_public_key: SecretKey::random(&mut rng).public_key(),
                }),
            );
        }

        let saved_positions: Vec<Bytes32> = [3u8, 1, 2]
            .into_iter()
            .map(|seed| quorum_hash(seed).to_byte_array().into())
            .collect();

        sort_validator_sets_by_saved_positions(&mut validator_sets, &saved_positions);

        let order: Vec<QuorumHash> = validator_sets.keys().copied().collect();
        assert_eq!(order, vec![quorum_hash(3), quorum_hash(1), quorum_hash(2)]);
    }
}
