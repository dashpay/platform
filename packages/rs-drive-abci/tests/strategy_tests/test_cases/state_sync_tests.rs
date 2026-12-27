//! Two-instance ABCI state sync integration tests: a source chain serves snapshots from
//! its checkpoint registry and a fresh target restores one chunk by chunk, then
//! reconstructs its platform state.

#[cfg(test)]
pub(crate) mod tests {
    use crate::addresses_with_balance::AddressesWithBalance;
    use crate::execution::{continue_chain_for_strategy, run_chain_for_strategy, GENESIS_TIME_MS};
    use crate::masternodes::MasternodeListItemWithUpdates;
    use crate::strategy::{
        ChainExecutionOutcome, ChainExecutionParameters, NetworkStrategy, StrategyRandomness,
        ValidatorVersionMigration,
    };
    use dash_platform_macros::stack_size;
    use dpp::dashcore::hashes::Hash;
    use dpp::dashcore::{BlockHash, ChainLock, ProTxHash, QuorumHash};
    use dpp::dashcore_rpc::dashcore_rpc_json::{
        ExtendedQuorumDetails, MasternodeListDiff, MasternodeListItem, QuorumInfoResult,
    };
    use dpp::dashcore_rpc::json::{ExtendedQuorumListResult, QuorumType};
    use dpp::prelude::{Identifier, IdentityNonce};
    use dpp::reduced_platform_state::ReducedPlatformState;
    use dpp::serialization::PlatformDeserializableTrusted;
    use dpp::version::v17::PROTOCOL_VERSION_17;
    use dpp::version::PlatformVersion;
    use drive_abci::abci::app::FullAbciApplication;
    use drive_abci::config::{
        ChainLockConfig, ExecutionConfig, InstantLockConfig, PlatformConfig, PlatformTestConfig,
        ValidatorSetConfig,
    };
    use drive_abci::mimic::test_quorum::TestQuorumInfo;
    use drive_abci::platform_types::platform::Platform;
    use drive_abci::platform_types::platform_state::PlatformStateV0Methods;
    use drive_abci::platform_types::signature_verification_quorum_set::{Quorums, SigningQuorum};
    use drive_abci::platform_types::snapshot::encode_snapshot_metadata;
    use drive_abci::rpc::core::MockCoreRPCLike;
    use drive_abci::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
    use prost::Message;
    use std::collections::{BTreeMap, HashMap, VecDeque};
    use strategy_tests::frequency::Frequency;
    use strategy_tests::{IdentityInsertInfo, StartAddresses, StartIdentities, Strategy};
    use tenderdash_abci::proto::abci as proto;
    use tenderdash_abci::proto::abci::{response_apply_snapshot_chunk, response_offer_snapshot};
    use tenderdash_abci::Application;

    /// A first-block time near the wall clock. Checkpoints are only taken for blocks
    /// younger than ten minutes (`is_historical_block`), so a source chain that starts
    /// at the fixed 2023 genesis time never produces a snapshot.
    pub(crate) fn recent_start_time_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is before the unix epoch")
            .as_millis() as u64
    }

    /// A quiet chain with a trickle of identity inserts, no masternode churn and no
    /// quorum rotation, so the target's from-scratch Core re-derivation sees exactly
    /// the same masternodes and quorums the source chain ran with.
    fn state_sync_network_strategy() -> NetworkStrategy {
        NetworkStrategy {
            strategy: Strategy {
                start_contracts: vec![],
                operations: vec![],
                start_identities: StartIdentities::default(),
                start_addresses: StartAddresses::default(),
                identity_inserts: IdentityInsertInfo {
                    frequency: Frequency {
                        times_per_block_range: 1..2,
                        chance_per_block: None,
                    },
                    ..Default::default()
                },
                identity_contract_nonce_gaps: None,
                signer: None,
            },
            total_hpmns: 100,
            extra_normal_mns: 0,
            validator_quorum_count: 24,
            chain_lock_quorum_count: 24,
            upgrading_info: None,
            proposer_strategy: Default::default(),
            rotate_quorums: false,
            failure_testing: None,
            query_testing: None,
            verify_state_transition_results: false,
            start_time_ms: recent_start_time_ms(),
            ..Default::default()
        }
    }

    /// Snapshot serving on with a 1s frequency (every 3s block crosses the boundary,
    /// so every block after the first creates a checkpoint), keeping 3 checkpoints.
    fn state_sync_platform_config() -> PlatformConfig {
        let mut testing_configs = PlatformTestConfig::default_minimal_verifications();
        testing_configs.disable_checkpoints = false;
        testing_configs.store_platform_state = true;

        let mut config = PlatformConfig {
            validator_set: ValidatorSetConfig::default_100_67(),
            chain_lock: ChainLockConfig::default_100_67(),
            instant_lock: InstantLockConfig::default_100_67(),
            execution: ExecutionConfig {
                verify_sum_trees: true,
                ..ExecutionConfig::default()
            },
            block_spacing_ms: 3000,
            testing_configs,
            ..Default::default()
        };
        config.abci.state_sync.snapshots_enabled = true;
        config.abci.state_sync.snapshots_frequency_seconds = 1;
        config.abci.state_sync.max_num_snapshots = 3;
        config
    }

    /// Installs on a fresh target the Core RPC answers its platform state
    /// reconstruction will ask for: the full masternode list (the target requests it
    /// from scratch, base height None) and the same quorums the source ran with.
    pub(crate) fn install_reconstruction_core_mocks(
        platform: &mut Platform<MockCoreRPCLike>,
        masternodes: Vec<MasternodeListItem>,
        validator_quorums: &BTreeMap<QuorumHash, TestQuorumInfo>,
    ) {
        platform
            .core_rpc
            .expect_get_protx_diff_with_masternodes()
            .returning(move |base_block, block| {
                assert!(
                    base_block.is_none(),
                    "state reconstruction must request the full masternode list from scratch"
                );
                Ok(MasternodeListDiff {
                    base_height: 0,
                    block_height: block,
                    added_mns: masternodes.clone(),
                    removed_mns: vec![],
                    updated_mns: vec![],
                })
            });

        let quorum_details: Vec<(QuorumHash, ExtendedQuorumDetails)> = validator_quorums
            .keys()
            .map(|quorum_hash| {
                (
                    *quorum_hash,
                    ExtendedQuorumDetails {
                        creation_height: 0,
                        quorum_index: None,
                        mined_block_hash: BlockHash::all_zeros(),
                        num_valid_members: 0,
                        health_ratio: 0.0,
                    },
                )
            })
            .collect();
        platform
            .core_rpc
            .expect_get_quorum_listextended()
            .returning(move |_| {
                Ok(ExtendedQuorumListResult {
                    quorums_by_type: HashMap::from([(
                        QuorumType::Llmq100_67,
                        quorum_details.clone().into_iter().collect(),
                    )]),
                })
            });

        let quorum_infos: HashMap<QuorumHash, QuorumInfoResult> = validator_quorums
            .iter()
            .map(|(quorum_hash, test_quorum_info)| (*quorum_hash, test_quorum_info.into()))
            .collect();
        platform.core_rpc.expect_get_quorum_info().returning(
            move |_, quorum_hash: &QuorumHash, _| {
                Ok(quorum_infos
                    .get::<QuorumHash>(quorum_hash)
                    .unwrap_or_else(|| {
                        panic!("expected to get quorum {}", hex::encode(quorum_hash))
                    })
                    .clone())
            },
        );
    }

    /// How a snapshot transfer ended.
    ///
    /// `Rejected` is not an error: the target restored the snapshot, found it unusable,
    /// wiped itself back to a clean slate and asked Tenderdash for a different one. The
    /// driver reports it so tests can tell a clean refusal from a transport failure.
    #[derive(Debug, PartialEq, Eq)]
    pub(crate) enum SnapshotSyncOutcome {
        /// The target restored and accepted the snapshot.
        Completed,
        /// The target answered REJECT_SNAPSHOT; Tenderdash would move on to the next one.
        Rejected,
    }

    /// Drives the chunk transfer loop between a serving app and a restoring app,
    /// modeled on grovedb's run_sync driver: start from the root chunk (id == app
    /// hash) and keep requesting whatever the target asks for next.
    ///
    /// When `tamper_with_first_chunk` is set, the first served chunk is corrupted to
    /// prove the target answers RETRY_SNAPSHOT (banning the sender) instead of killing
    /// the session: grovedb invalidates its session on a failed chunk, so the driver
    /// handles that the way Tenderdash would, by re-offering the same snapshot and
    /// restarting the transfer.
    pub(crate) fn sync_snapshot(
        source_app: &FullAbciApplication<MockCoreRPCLike>,
        target_app: &FullAbciApplication<MockCoreRPCLike>,
        snapshot: &proto::Snapshot,
        tamper_with_first_chunk: bool,
    ) -> Result<SnapshotSyncOutcome, proto::ResponseException> {
        let mut tamper_next = tamper_with_first_chunk;
        let mut restarts = 0usize;

        'snapshot_attempt: loop {
            let offer_response = target_app.offer_snapshot(proto::RequestOfferSnapshot {
                snapshot: Some(snapshot.clone()),
                app_hash: snapshot.hash.clone(),
            })?;
            assert_eq!(
                offer_response.result,
                i32::from(response_offer_snapshot::Result::Accept),
                "target must accept the offered snapshot"
            );

            let mut chunk_queue: VecDeque<Vec<u8>> = VecDeque::from([snapshot.hash.clone()]);

            while let Some(chunk_id) = chunk_queue.pop_front() {
                let chunk = source_app
                    .load_snapshot_chunk(proto::RequestLoadSnapshotChunk {
                        height: snapshot.height,
                        version: snapshot.version,
                        chunk_id: chunk_id.clone(),
                    })?
                    .chunk;

                if tamper_next {
                    tamper_next = false;
                    let mut tampered = chunk.clone();
                    let last = tampered.len() - 1;
                    tampered[last] ^= 0xff;

                    let response =
                        target_app.apply_snapshot_chunk(proto::RequestApplySnapshotChunk {
                            chunk_id: chunk_id.clone(),
                            chunk: tampered,
                            sender: "malicious-peer".to_string(),
                        })?;
                    assert_eq!(
                        response.result,
                        i32::from(response_apply_snapshot_chunk::Result::RetrySnapshot),
                        "a tampered chunk must be answered with a snapshot restart, not an error"
                    );
                    assert!(response.refetch_chunks.is_empty());
                    assert_eq!(response.reject_senders, vec!["malicious-peer".to_string()]);
                    assert!(
                        target_app
                            .snapshot_fetching_session
                            .read()
                            .unwrap()
                            .is_some(),
                        "the session stays in place until the re-offer replaces it"
                    );
                    restarts += 1;
                    continue 'snapshot_attempt;
                }

                let response =
                    target_app.apply_snapshot_chunk(proto::RequestApplySnapshotChunk {
                        chunk_id,
                        chunk,
                        sender: "honest-peer".to_string(),
                    })?;

                match response.result {
                    result
                        if result == i32::from(response_apply_snapshot_chunk::Result::Accept) =>
                    {
                        chunk_queue.extend(response.next_chunks);
                    }
                    result
                        if result
                            == i32::from(
                                response_apply_snapshot_chunk::Result::CompleteSnapshot,
                            ) =>
                    {
                        assert!(
                            chunk_queue.is_empty(),
                            "transfer completed with chunks still queued"
                        );
                        return Ok(SnapshotSyncOutcome::Completed);
                    }
                    result
                        if result
                            == i32::from(response_apply_snapshot_chunk::Result::RejectSnapshot) =>
                    {
                        // The target restored the snapshot, found it unusable and wiped
                        // itself back to a clean slate. Tenderdash would try the next
                        // snapshot; there is nothing more for this driver to do.
                        assert!(
                            target_app
                                .snapshot_fetching_session
                                .read()
                                .unwrap()
                                .is_none(),
                            "a rejected snapshot must not leave a session open"
                        );
                        return Ok(SnapshotSyncOutcome::Rejected);
                    }
                    result
                        if result
                            == i32::from(response_apply_snapshot_chunk::Result::RetrySnapshot) =>
                    {
                        restarts += 1;
                        assert!(restarts <= 2, "too many snapshot restarts");
                        continue 'snapshot_attempt;
                    }
                    other => panic!("unexpected apply_snapshot_chunk result {}", other),
                }
            }

            panic!("chunk transfer ran out of chunks without completing");
        }
    }

    struct SourceChain<'a> {
        source_app: FullAbciApplication<'a, MockCoreRPCLike>,
        proposers: Vec<MasternodeListItem>,
        validator_quorums: BTreeMap<QuorumHash, TestQuorumInfo>,
        snapshot: proto::Snapshot,
        /// What the harness needs to run more blocks on this chain, or on a node restored
        /// from its tip.
        next_blocks: NextBlocks,
    }

    /// The harness's view of a chain at its tip.
    struct NextBlocks {
        proposers: Vec<MasternodeListItemWithUpdates>,
        current_validator_quorum_hash: QuorumHash,
        current_proposer_versions: Option<HashMap<ProTxHash, ValidatorVersionMigration>>,
        instant_lock_quorums: Quorums<SigningQuorum>,
        identity_nonce_counter: BTreeMap<Identifier, IdentityNonce>,
        start_time_ms: u64,
        end_time_ms: u64,
    }

    impl NextBlocks {
        fn parameters(
            &self,
            tip: u64,
            block_count: u64,
            validator_quorums: &BTreeMap<QuorumHash, TestQuorumInfo>,
        ) -> ChainExecutionParameters {
            ChainExecutionParameters {
                block_start: tip + 1,
                core_height_start: 1,
                block_count,
                proposers: self.proposers.clone(),
                validator_quorums: validator_quorums.clone(),
                current_validator_quorum_hash: self.current_validator_quorum_hash,
                instant_lock_quorums: self.instant_lock_quorums.clone(),
                current_proposer_versions: Some(self.current_proposer_versions.clone()),
                current_identity_nonce_counter: self.identity_nonce_counter.clone(),
                current_identity_contract_nonce_counter: BTreeMap::new(),
                current_votes: BTreeMap::new(),
                start_time_ms: self.start_time_ms,
                current_time_ms: self.end_time_ms,
                current_identities: Vec::new(),
                current_addresses_with_balance: AddressesWithBalance::default(),
            }
        }
    }

    /// Runs the source chain past several checkpoints and picks its newest offered
    /// snapshot.
    async fn run_source_chain<'a>(
        source_platform: &'a mut drive_abci::test::helpers::setup::TempPlatform<MockCoreRPCLike>,
        config: &PlatformConfig,
    ) -> SourceChain<'a> {
        let ChainExecutionOutcome {
            abci_app: source_app,
            proposers,
            validator_quorums,
            current_validator_quorum_hash,
            current_proposer_versions,
            instant_lock_quorums,
            identity_nonce_counter,
            end_time_ms,
            strategy,
            ..
        } = run_chain_for_strategy(
            source_platform,
            15,
            state_sync_network_strategy(),
            config.clone(),
            15,
            &mut None,
            &mut None,
        )
        .await;
        let next_blocks = NextBlocks {
            proposers: proposers.clone(),
            current_validator_quorum_hash,
            current_proposer_versions,
            instant_lock_quorums,
            identity_nonce_counter,
            start_time_ms: strategy.start_time_ms,
            end_time_ms,
        };

        let snapshots = source_app
            .list_snapshots(Default::default())
            .expect("source should list snapshots")
            .snapshots;
        assert!(
            !snapshots.is_empty(),
            "the source chain must have produced at least one restorable snapshot"
        );
        let snapshot = snapshots
            .iter()
            .max_by_key(|snapshot| snapshot.height)
            .expect("at least one snapshot")
            .clone();

        SourceChain {
            source_app,
            proposers: proposers
                .iter()
                .map(|proposer| proposer.masternode.clone())
                .collect(),
            validator_quorums,
            snapshot,
            next_blocks,
        }
    }

    /// Installs on a restored target the Core RPC answers block execution asks for, as the
    /// harness gives them to the source: Core stays at the height the snapshot block ran
    /// with, so no block brings a chain lock update.
    fn install_block_execution_core_mocks(
        platform: &mut Platform<MockCoreRPCLike>,
        core_height: u32,
    ) {
        platform
            .core_rpc
            .expect_get_best_chain_lock()
            .returning(move || {
                Ok(ChainLock {
                    block_height: core_height,
                    block_hash: BlockHash::all_zeros(),
                    signature: [2; 96].into(),
                })
            });
        platform
            .core_rpc
            .expect_submit_chain_lock()
            .returning(|chain_lock: &ChainLock| Ok(chain_lock.block_height));
        platform
            .core_rpc
            .expect_verify_chain_lock()
            .returning(|_| Ok(true));
        platform
            .core_rpc
            .expect_get_block_time_from_height()
            .returning(|_| Ok(GENESIS_TIME_MS));
    }

    /// A node restored from a snapshot executes the blocks that follow it as the node that
    /// replayed the chain does: both run the same next blocks, through prepare and process
    /// proposal and finalization, and end on the same app hash at every height compared.
    /// The blocks hold no state transitions, so what is compared is everything a block does
    /// by itself from the platform state the restore rebuilt: Core info, epochs and fee
    /// pools, the validator set update, the consensus parameter update and the reduced
    /// platform state.
    #[stack_size(8 * 1024 * 1024)]
    #[test]
    async fn should_execute_the_same_next_blocks_on_a_restored_node_as_on_its_source() {
        let config = state_sync_platform_config();
        let mut source_platform = TestPlatformBuilder::new()
            .with_config(config.clone())
            .build_with_mock_rpc();
        let SourceChain {
            source_app,
            proposers,
            validator_quorums,
            snapshot,
            next_blocks,
        } = run_source_chain(&mut source_platform, &config).await;
        let tip = source_app
            .platform
            .state
            .load()
            .last_committed_block_height();
        assert_eq!(
            snapshot.height, tip,
            "the newest snapshot of this chain is its tip, so both nodes can run the next block"
        );

        let mut target_platform = TestPlatformBuilder::new()
            .with_config(config.clone())
            .build_with_mock_rpc();
        install_reconstruction_core_mocks(
            &mut target_platform.platform,
            proposers,
            &validator_quorums,
        );
        install_block_execution_core_mocks(
            &mut target_platform.platform,
            source_app
                .platform
                .state
                .load()
                .last_committed_core_height(),
        );
        let target_app = FullAbciApplication::new(&target_platform);
        assert_eq!(
            sync_snapshot(&source_app, &target_app, &snapshot, false)
                .expect("state sync must not error"),
            SnapshotSyncOutcome::Completed
        );

        // The same blocks on both, one at a time, comparing after each.
        let quiet_strategy = NetworkStrategy {
            strategy: Strategy {
                identity_inserts: IdentityInsertInfo::default(),
                ..state_sync_network_strategy().strategy
            },
            ..state_sync_network_strategy()
        };
        let mut source_app = source_app;
        let mut target_app = target_app;
        let mut next_blocks = next_blocks;
        for height in tip + 1..=tip + 4 {
            let source_after = continue_chain_for_strategy(
                source_app,
                next_blocks.parameters(height - 1, 1, &validator_quorums),
                quiet_strategy.clone(),
                config.clone(),
                StrategyRandomness::SeedEntropy(height),
            )
            .await;
            let target_after = continue_chain_for_strategy(
                target_app,
                next_blocks.parameters(height - 1, 1, &validator_quorums),
                quiet_strategy.clone(),
                config.clone(),
                StrategyRandomness::SeedEntropy(height),
            )
            .await;

            let source_state = source_after.abci_app.platform.state.load();
            let target_state = target_after.abci_app.platform.state.load();
            assert_eq!(source_state.last_committed_block_height(), height);
            assert_eq!(target_state.last_committed_block_height(), height);
            assert!(source_state.last_committed_block_app_hash().is_some());
            assert_eq!(
                target_state
                    .last_committed_block_app_hash()
                    .map(hex::encode),
                source_state
                    .last_committed_block_app_hash()
                    .map(hex::encode),
                "the restored node must reach the source's app hash at height {height}"
            );
            assert_eq!(
                target_after.consensus_param_updates,
                source_after.consensus_param_updates
            );
            assert_eq!(
                target_after.validator_set_updates,
                source_after.validator_set_updates
            );
            assert_eq!(
                target_state.current_validator_set_quorum_hash(),
                source_state.current_validator_set_quorum_hash()
            );
            drop((source_state, target_state));

            next_blocks = NextBlocks {
                proposers: source_after.proposers.clone(),
                current_validator_quorum_hash: source_after.current_validator_quorum_hash,
                current_proposer_versions: source_after.current_proposer_versions.clone(),
                instant_lock_quorums: source_after.instant_lock_quorums.clone(),
                identity_nonce_counter: source_after.identity_nonce_counter.clone(),
                start_time_ms: next_blocks.start_time_ms,
                end_time_ms: source_after.end_time_ms,
            };
            source_app = source_after.abci_app;
            target_app = target_after.abci_app;
        }
    }

    /// End to end: run a source chain past several checkpoints, serve its newest
    /// snapshot, restore it chunk by chunk on a fresh target (with one tampered chunk
    /// along the way to prove refetch/restart recovery), reconstruct the target
    /// platform state, and verify the target matches the source checkpoint exactly.
    #[stack_size(8 * 1024 * 1024)]
    #[test]
    async fn run_state_sync_between_two_platforms() {
        let config = state_sync_platform_config();
        let mut source_platform = TestPlatformBuilder::new()
            .with_config(config.clone())
            .build_with_mock_rpc();
        let source = run_source_chain(&mut source_platform, &config).await;
        let snapshot = &source.snapshot;

        // The platform state the source had at exactly the snapshot height
        let source_platform_state = source
            .source_app
            .platform
            .checkpoint_platform_states
            .load()
            .get(&snapshot.height)
            .expect("source must cache the platform state of its checkpoint")
            .clone();

        // A fresh target node, knowing nothing but Core RPC
        let mut target_platform = TestPlatformBuilder::new()
            .with_config(config.clone())
            .build_with_mock_rpc();
        install_reconstruction_core_mocks(
            &mut target_platform.platform,
            source.proposers.clone(),
            &source.validator_quorums,
        );
        let target_app = FullAbciApplication::new(&target_platform);

        assert_eq!(
            sync_snapshot(&source.source_app, &target_app, snapshot, true)
                .expect("state sync must not error"),
            SnapshotSyncOutcome::Completed,
            "state sync must complete"
        );

        let platform_version = PlatformVersion::latest();
        let grove_version = &platform_version.drive.grove_version;

        // Grove roots agree between source checkpoint and target
        let target_root_hash = target_platform
            .drive
            .grove
            .root_hash(None, grove_version)
            .unwrap()
            .expect("target root hash");
        assert_eq!(target_root_hash.to_vec(), snapshot.hash);

        // The restored grovedb is internally consistent
        let verification_issues = target_platform
            .drive
            .grove
            .verify_grovedb(None, true, false, grove_version)
            .expect("expected to verify grovedb");
        assert!(
            verification_issues.is_empty(),
            "restored grovedb must verify cleanly: {:?}",
            verification_issues
        );

        // The reconstructed platform state matches the source's state at the snapshot
        // height, except for the fields that are not replicated (block signature and
        // block id hash restore as zeroes)
        let target_state = target_platform.state.load();
        assert_eq!(
            target_state.current_protocol_version_in_consensus(),
            source_platform_state.current_protocol_version_in_consensus()
        );
        assert_eq!(
            target_state.next_epoch_protocol_version(),
            source_platform_state.next_epoch_protocol_version()
        );
        assert_eq!(
            target_state.last_committed_block_height(),
            snapshot.height,
            "target must be at the snapshot height"
        );
        assert_eq!(
            target_platform
                .committed_block_height_guard
                .load(std::sync::atomic::Ordering::Relaxed),
            snapshot.height,
            "a completed restore must open the query height gate at the snapshot height"
        );
        assert_eq!(
            target_state.last_committed_block_app_hash(),
            source_platform_state.last_committed_block_app_hash()
        );
        assert_eq!(
            target_state.current_validator_set_quorum_hash(),
            source_platform_state.current_validator_set_quorum_hash()
        );
        assert_eq!(
            target_state.next_validator_set_quorum_hash(),
            source_platform_state.next_validator_set_quorum_hash()
        );
        assert_eq!(
            target_state.validator_sets().keys().collect::<Vec<_>>(),
            source_platform_state
                .validator_sets()
                .keys()
                .collect::<Vec<_>>(),
            "validator set order must be restored from the recorded quorum positions"
        );
        assert_eq!(
            target_state.validator_sets(),
            source_platform_state.validator_sets(),
            "validator sets must match"
        );
        assert_eq!(
            target_state.full_masternode_list(),
            source_platform_state.full_masternode_list()
        );
        assert_eq!(
            target_state.hpmn_masternode_list(),
            source_platform_state.hpmn_masternode_list()
        );
        assert_eq!(
            target_state.previous_fee_versions(),
            source_platform_state.previous_fee_versions(),
            "fee versions of previous epochs must be restored faithfully"
        );

        // The consensus parameter record lives in aux storage, which the snapshot does not
        // carry. It came with the reduced platform state: the target holds the record the
        // source holds, and with it the same witness limit, and it is the committed one,
        // which check tx and the next block read.
        let source_record = source
            .source_app
            .platform
            .fetch_consensus_params(None, platform_version)
            .expect("read the source's record")
            .expect("a chain born at this protocol version has a record");
        let target_record = target_platform
            .fetch_consensus_params(None, platform_version)
            .expect("read the target's record")
            .expect("the restore must write the record");
        assert_eq!(target_record, source_record);
        assert_eq!(
            target_record.encode_to_vec(),
            source_record.encode_to_vec(),
            "the presence of optional fields must survive the transfer"
        );
        assert!(
            target_record
                .block
                .expect("a record has a block group")
                .max_witness_bytes
                > 0,
            "the witness limit comes from the record"
        );
        // It is the record the app hash of the snapshot block covers.
        let reduced_state_bytes = target_platform
            .drive
            .fetch_reduced_platform_state_bytes(None, platform_version)
            .expect("read the reduced platform state")
            .expect("the snapshot carries the reduced platform state");
        let ReducedPlatformState::V0(reduced_state) =
            ReducedPlatformState::deserialize_from_bytes_trusted(&reduced_state_bytes)
                .expect("decode the reduced platform state");
        assert_eq!(
            reduced_state.consensus_params_record,
            Some(source_record.encode_to_vec())
        );

        // Queries are let in again once the rebuilt state is published.
        assert!(!target_platform.restore_fence.is_raised());

        // The target's info handler must pass its own app-hash consistency check and
        // report the snapshot height and hash to Tenderdash's post-sync verifyApp
        let info = target_app
            .info(proto::RequestInfo {
                version: tenderdash_abci::proto::meta::TENDERDASH_VERSION.to_string(),
                block_version: 0,
                p2p_version: 0,
                abci_version: tenderdash_abci::proto::meta::ABCI_VERSION.to_string(),
            })
            .expect("target info handler must succeed");
        assert_eq!(info.last_block_height as u64, snapshot.height);
        assert_eq!(info.last_block_app_hash, snapshot.hash);

        // Restart the restored node. It must come back from what reconstruction stored in
        // aux (the base record and the per-entry masternode and validator set
        // collections), with the restore marker gone, as the same node it was before.
        let restored_state = target_platform.state.load_full();
        drop(target_app);
        let TempPlatform {
            platform, tempdir, ..
        } = target_platform;
        drop(platform);
        assert!(
            !drive_abci::platform_types::snapshot::restore_sentinel_exists(tempdir.path()),
            "a completed restore must clear its marker, or the restart would wipe it"
        );
        let reopened = TempPlatform::open_with_tempdir(tempdir, config.clone());
        let reopened_state = reopened.state.load();
        assert_eq!(
            reopened_state.last_committed_block_height(),
            snapshot.height
        );
        assert_eq!(
            reopened_state.last_committed_block_app_hash(),
            restored_state.last_committed_block_app_hash()
        );
        assert_eq!(
            reopened_state.validator_sets(),
            restored_state.validator_sets()
        );
        // The saved form of a masternode has no room for an absent collateral address:
        // zero bytes are stored for it and read back as absent. The masternodes of this
        // harness have a zero address, so it is compared as it reloads.
        let as_reloaded = |list: &BTreeMap<ProTxHash, MasternodeListItem>| {
            list.iter()
                .map(|(pro_tx_hash, masternode)| {
                    let mut masternode = masternode.clone();
                    masternode.collateral_address = masternode
                        .collateral_address
                        .filter(|address| *address != [0u8; 20]);
                    (*pro_tx_hash, masternode)
                })
                .collect::<BTreeMap<_, _>>()
        };
        assert_eq!(
            reopened_state.full_masternode_list(),
            &as_reloaded(restored_state.full_masternode_list())
        );
        assert_eq!(
            reopened_state.hpmn_masternode_list(),
            &as_reloaded(restored_state.hpmn_masternode_list())
        );

        // The reopened node still has the consensus parameter record the restore wrote.
        assert_eq!(
            reopened
                .fetch_consensus_params(None, platform_version)
                .expect("read the reopened node's record"),
            Some(source_record.clone())
        );
        assert_eq!(
            reopened_state.previous_fee_versions(),
            restored_state.previous_fee_versions()
        );
        let reopened_root_hash = reopened
            .drive
            .grove
            .root_hash(None, grove_version)
            .unwrap()
            .expect("reopened root hash");
        assert_eq!(reopened_root_hash.to_vec(), snapshot.hash);
        let info = FullAbciApplication::new(&reopened)
            .info(proto::RequestInfo {
                version: tenderdash_abci::proto::meta::TENDERDASH_VERSION.to_string(),
                block_version: 0,
                p2p_version: 0,
                abci_version: tenderdash_abci::proto::meta::ABCI_VERSION.to_string(),
            })
            .expect("the reopened node's info handler must succeed");
        assert_eq!(info.last_block_height as u64, snapshot.height);
        assert_eq!(info.last_block_app_hash, snapshot.hash);
    }

    /// Tenderdash gives up on a restore and syncs by blocks: it initializes the chain on
    /// the application that holds the unfinished restore. The session, whose transaction
    /// holds every chunk applied so far, must be dropped there, and readers let back in.
    #[stack_size(8 * 1024 * 1024)]
    #[test]
    async fn should_drop_an_unfinished_restore_and_lift_the_fence_at_init_chain() {
        let config = state_sync_platform_config();
        let mut source_platform = TestPlatformBuilder::new()
            .with_config(config.clone())
            .build_with_mock_rpc();
        let source = run_source_chain(&mut source_platform, &config).await;
        let snapshot = &source.snapshot;

        let target_platform = TestPlatformBuilder::new()
            .with_config(config.clone())
            .build_with_mock_rpc();
        let target_app = FullAbciApplication::new(&target_platform);
        assert!(target_platform.restore_fence.enter().is_some());

        // An honest transfer that stops after its first chunk.
        let offer = target_app
            .offer_snapshot(proto::RequestOfferSnapshot {
                snapshot: Some(snapshot.clone()),
                app_hash: snapshot.hash.clone(),
            })
            .expect("offer the snapshot");
        assert_eq!(
            offer.result,
            i32::from(response_offer_snapshot::Result::Accept)
        );
        assert!(
            target_platform.restore_fence.is_raised(),
            "readers stay out from the wipe on"
        );
        let root_chunk = source
            .source_app
            .load_snapshot_chunk(proto::RequestLoadSnapshotChunk {
                height: snapshot.height,
                version: snapshot.version,
                chunk_id: snapshot.hash.clone(),
            })
            .expect("serve the root chunk")
            .chunk;
        let applied = target_app
            .apply_snapshot_chunk(proto::RequestApplySnapshotChunk {
                chunk_id: snapshot.hash.clone(),
                chunk: root_chunk,
                sender: "honest-peer".to_string(),
            })
            .expect("apply the root chunk");
        assert_eq!(
            applied.result,
            i32::from(response_apply_snapshot_chunk::Result::Accept)
        );
        assert!(
            !applied.next_chunks.is_empty(),
            "the transfer must be unfinished"
        );
        assert!(target_app
            .snapshot_fetching_session
            .read()
            .unwrap()
            .is_some());
        assert!(target_platform.restore_fence.enter().is_none());

        // What this request initializes is beside the point: the restore is over as soon
        // as Tenderdash asks for a chain from genesis on this application.
        let _ = target_app.init_chain(proto::RequestInitChain::default());

        assert!(
            target_app
                .snapshot_fetching_session
                .read()
                .unwrap()
                .is_none(),
            "the unfinished restore must be dropped"
        );
        assert!(
            target_platform.restore_fence.enter().is_some(),
            "readers are let in again"
        );
    }

    /// Indexed trees (the ranked-aggregate trees protocol v14 contracts can declare)
    /// cross the ABCI handlers intact: the source serves a checkpoint holding a populated
    /// indexed tree, the target restores it one chunk id per request, and both sides end
    /// with the same root hash and a clean `verify_grovedb`. Snapshot serving relies on
    /// this to offer checkpoints of chains that hold such trees.
    #[stack_size(8 * 1024 * 1024)]
    #[test]
    async fn state_sync_restores_indexed_trees() {
        use drive::drive::RootTree;
        use drive::grovedb::Element;

        let config = state_sync_platform_config();
        let mut source_platform = TestPlatformBuilder::new()
            .with_config(config.clone())
            .build_with_mock_rpc();
        let source = run_source_chain(&mut source_platform, &config).await;

        let platform_version = PlatformVersion::latest();
        let grove_version = &platform_version.drive.grove_version;

        // Put a populated two-axis indexed tree into the newest checkpoint. The
        // checkpoint is its own database, so this changes only what it serves.
        let checkpoints = source.source_app.platform.drive.checkpoints.load();
        let checkpoint = &checkpoints
            .get(&source.snapshot.height)
            .expect("the offered snapshot is a checkpoint")
            .checkpoint;
        let misc = [RootTree::Misc as u8];
        let axes: Vec<(u8, Option<Vec<u8>>)> = vec![(0, None), (1, None)];
        checkpoint
            .grove_db
            .insert(
                [misc.as_slice()].as_ref(),
                b"indexed",
                Element::empty_provable_count_provable_sum_indexed_tree(axes)
                    .expect("canonical axes"),
                None,
                None,
                grove_version,
            )
            .unwrap()
            .expect("create the indexed tree");
        for (key, sum) in [(b"a", 5i64), (b"b", -3), (b"c", 12)] {
            checkpoint
                .grove_db
                .insert_into_provable_count_provable_sum_indexed_tree(
                    [misc.as_slice(), b"indexed"].as_ref(),
                    key,
                    Element::new_item_with_sum_item(b"v".to_vec(), sum),
                    None,
                    grove_version,
                )
                .unwrap()
                .expect("insert an indexed tree entry");
        }

        let snapshot = source
            .source_app
            .list_snapshots(Default::default())
            .expect("source should list snapshots")
            .snapshots
            .into_iter()
            .find(|snapshot| snapshot.height == source.snapshot.height)
            .expect("a checkpoint holding an indexed tree must still be offered");
        assert_ne!(
            snapshot.hash, source.snapshot.hash,
            "the offered snapshot must include the indexed tree"
        );

        let mut target_platform = TestPlatformBuilder::new()
            .with_config(config.clone())
            .build_with_mock_rpc();
        install_reconstruction_core_mocks(
            &mut target_platform.platform,
            source.proposers.clone(),
            &source.validator_quorums,
        );
        let target_app = FullAbciApplication::new(&target_platform);

        assert_eq!(
            sync_snapshot(&source.source_app, &target_app, &snapshot, false)
                .expect("state sync must not error"),
            SnapshotSyncOutcome::Completed,
            "a snapshot holding an indexed tree must restore"
        );

        let target_root_hash = target_platform
            .drive
            .grove
            .root_hash(None, grove_version)
            .unwrap()
            .expect("target root hash");
        assert_eq!(target_root_hash.to_vec(), snapshot.hash);
        let verification_issues = target_platform
            .drive
            .grove
            .verify_grovedb(None, true, false, grove_version)
            .expect("expected to verify grovedb");
        assert!(
            verification_issues.is_empty(),
            "restored grovedb must verify cleanly: {:?}",
            verification_issues
        );
    }

    /// Exercises the platform state reconstruction end to end without going through
    /// the grovedb chunk restore: the source chain's
    /// own grovedb IS a faithfully "restored" snapshot of itself, so reconstructing
    /// on it must (a) not change the grovedb root hash — reconstruction rebuilds the
    /// Core-derived state in memory and writes nothing to the replicated tree — and
    /// (b) reproduce the source's in-memory platform state from the reduced platform
    /// state alone.
    #[stack_size(8 * 1024 * 1024)]
    #[test]
    async fn platform_state_reconstruction_is_idempotent_and_matches_source_state() {
        let config = state_sync_platform_config();
        let mut source_platform = TestPlatformBuilder::new()
            .with_config(config.clone())
            .build_with_mock_rpc();
        let source = run_source_chain(&mut source_platform, &config).await;
        let platform = source.source_app.platform;

        let platform_version = PlatformVersion::latest();
        let grove_version = &platform_version.drive.grove_version;

        let original_state = platform.state.load().clone();
        let tip_app_hash = platform
            .drive
            .grove
            .root_hash(None, grove_version)
            .unwrap()
            .expect("source root hash");
        assert_eq!(
            original_state.last_committed_block_app_hash(),
            Some(tip_app_hash),
            "sanity: chain tip state matches grove root"
        );

        // The run_chain mocks already answer the from-scratch masternode/quorum
        // requests reconstruction makes, exactly as they did for the chain itself.
        platform
            .reconstruct_platform_state(&tip_app_hash, platform_version)
            .expect("platform state reconstruction must succeed");

        // (a) reconstruction wrote nothing to the replicated tree
        let root_hash_after = platform
            .drive
            .grove
            .root_hash(None, grove_version)
            .unwrap()
            .expect("source root hash after reconstruction");
        assert_eq!(
            root_hash_after, tip_app_hash,
            "reconstruction must not change the grovedb root hash"
        );

        // (b) the reconstructed state matches the original, except the fields the
        // reduced state cannot carry (block signature / block id hash)
        let reconstructed_state = platform.state.load();
        assert_eq!(
            reconstructed_state.current_protocol_version_in_consensus(),
            original_state.current_protocol_version_in_consensus()
        );
        assert_eq!(
            reconstructed_state.next_epoch_protocol_version(),
            original_state.next_epoch_protocol_version()
        );
        assert_eq!(
            reconstructed_state.last_committed_block_height(),
            original_state.last_committed_block_height()
        );
        assert_eq!(
            reconstructed_state.last_committed_block_app_hash(),
            original_state.last_committed_block_app_hash()
        );
        assert_eq!(
            reconstructed_state.last_committed_core_height(),
            original_state.last_committed_core_height()
        );
        assert_eq!(
            reconstructed_state.current_validator_set_quorum_hash(),
            original_state.current_validator_set_quorum_hash()
        );
        assert_eq!(
            reconstructed_state.next_validator_set_quorum_hash(),
            original_state.next_validator_set_quorum_hash()
        );
        assert_eq!(
            reconstructed_state
                .validator_sets()
                .keys()
                .collect::<Vec<_>>(),
            original_state.validator_sets().keys().collect::<Vec<_>>(),
            "validator set order must be restored from the recorded quorum positions"
        );
        assert_eq!(
            reconstructed_state.validator_sets(),
            original_state.validator_sets()
        );
        assert_eq!(
            reconstructed_state.full_masternode_list(),
            original_state.full_masternode_list()
        );
        assert_eq!(
            reconstructed_state.hpmn_masternode_list(),
            original_state.hpmn_masternode_list()
        );
        assert_eq!(
            reconstructed_state.previous_fee_versions(),
            original_state.previous_fee_versions()
        );

        // The info handler accepts the reconstructed state (it panics on an app-hash
        // mismatch between the in-memory state and the grove root)
        let info = source
            .source_app
            .info(proto::RequestInfo {
                version: tenderdash_abci::proto::meta::TENDERDASH_VERSION.to_string(),
                block_version: 0,
                p2p_version: 0,
                abci_version: tenderdash_abci::proto::meta::ABCI_VERSION.to_string(),
            })
            .expect("info handler must accept the reconstructed state");
        assert_eq!(
            info.last_block_height as u64,
            original_state.last_committed_block_height()
        );
        assert_eq!(info.last_block_app_hash, tip_app_hash.to_vec());
    }

    /// Checkpoints are created under the operator-configured `CHECKPOINTS_PATH`, so
    /// startup has to read them back from the SAME place. When the reload path was
    /// hard-coded to `<db_path>/checkpoints`, a node configured with a custom path came
    /// back from a restart with an empty registry: it stopped advertising the snapshots it
    /// had retained, and could never prune the directories it had written.
    #[stack_size(8 * 1024 * 1024)]
    #[test]
    async fn checkpoints_in_a_custom_path_are_reloaded_after_a_restart() {
        let checkpoints_dir = tempfile::tempdir().expect("should create a checkpoints dir");
        let mut config = state_sync_platform_config();
        config.abci.state_sync.checkpoints_path = Some(checkpoints_dir.path().to_path_buf());

        let mut platform = TestPlatformBuilder::new()
            .with_config(config.clone())
            .build_with_mock_rpc();

        let (heights_before, db_path) = {
            let outcome = run_chain_for_strategy(
                &mut platform.platform,
                15,
                state_sync_network_strategy(),
                config.clone(),
                15,
                &mut None,
                &mut None,
            )
            .await;

            let source = outcome.abci_app.platform;
            let heights: Vec<u64> = source.drive.checkpoints.load().keys().copied().collect();
            (heights, source.config.db_path.clone())
        };

        assert!(
            !heights_before.is_empty(),
            "the chain must have created checkpoints"
        );
        assert!(
            checkpoints_dir
                .path()
                .join(heights_before[0].to_string())
                .is_dir(),
            "checkpoints must be written under the configured path"
        );
        assert!(
            !db_path.join("checkpoints").exists(),
            "nothing must be written to the default path when one is configured"
        );

        let TempPlatform {
            platform: original,
            tempdir,
            ..
        } = platform;
        drop(original);
        let restarted = TempPlatform::open_with_tempdir(tempdir, config.clone());

        let heights_after: Vec<u64> = restarted.drive.checkpoints.load().keys().copied().collect();
        assert_eq!(
            heights_after, heights_before,
            "a restart must reload the checkpoints from the configured path"
        );

        let app = FullAbciApplication::new(&restarted);
        assert!(
            !app.list_snapshots(Default::default())
                .expect("should list snapshots")
                .snapshots
                .is_empty(),
            "a restarted node must keep advertising the snapshots it retained"
        );
    }

    /// Protocol version 16, the last one before state sync, writes no reduced platform
    /// state. A snapshot of such a chain is not offered by the source, and a target
    /// driven at it anyway refuses to restore it.
    #[stack_size(8 * 1024 * 1024)]
    #[test]
    async fn should_write_no_reduced_state_before_protocol_version_17_and_refuse_such_a_snapshot() {
        let config = state_sync_platform_config();

        let mut source_platform = TestPlatformBuilder::new()
            .with_config(config.clone())
            .with_initial_protocol_version(PROTOCOL_VERSION_17 - 1)
            .build_with_mock_rpc();

        let ChainExecutionOutcome {
            abci_app: source_app,
            proposers,
            validator_quorums,
            ..
        } = run_chain_for_strategy(
            &mut source_platform,
            15,
            state_sync_network_strategy(),
            config.clone(),
            15,
            &mut None,
            &mut None,
        )
        .await;

        // The chain stayed at protocol version 16 and wrote no reduced platform state, in
        // its live database or in any checkpoint, so no checkpoint may be offered.
        assert_eq!(
            source_app
                .platform
                .state
                .load()
                .current_protocol_version_in_consensus(),
            PROTOCOL_VERSION_17 - 1
        );
        // Read with the latest version's method: version 16 has none to read it with.
        assert_eq!(
            source_app
                .platform
                .drive
                .fetch_reduced_platform_state_bytes(None, PlatformVersion::latest())
                .expect("probe the live database"),
            None,
            "protocol version 16 must not write the reduced platform state"
        );
        let version_16 = PlatformVersion::get(PROTOCOL_VERSION_17 - 1).expect("version 16");
        let checkpoints = source_app.platform.drive.checkpoints.load();
        assert!(
            !checkpoints.is_empty(),
            "the source must have created checkpoints"
        );
        for checkpoint_info in checkpoints.values() {
            assert!(!checkpoint_info
                .checkpoint
                .has_reduced_platform_state(&version_16.drive.grove_version)
                .expect("probe the checkpoint"));
        }
        drop(checkpoints);
        let snapshots = source_app
            .list_snapshots(Default::default())
            .expect("source should list snapshots")
            .snapshots;
        assert!(
            snapshots.is_empty(),
            "pre-v17 checkpoints are unrestorable and must not be offered"
        );

        // Offered honestly — with its real, pre-v17 protocol version — such a snapshot is
        // refused before anything is wiped.
        let honest_offer_of_version_16 = proto::RequestOfferSnapshot {
            snapshot: Some(proto::Snapshot {
                height: 1,
                version: 1,
                hash: vec![7u8; 32],
                metadata: encode_snapshot_metadata(PROTOCOL_VERSION_17 - 1),
            }),
            app_hash: vec![7u8; 32],
        };

        // Even if a peer maliciously offers such a snapshot — lying in the metadata that
        // it is restorable — the target must refuse to restore it: the chunk transfer
        // completes, but the reconstruction step finds no reduced platform state.
        let (height, checkpoint) = {
            let checkpoints = source_app.platform.drive.checkpoints.load();
            let (height, info) = checkpoints
                .last_key_value()
                .expect("at least one checkpoint");
            (*height, std::sync::Arc::clone(&info.checkpoint))
        };
        let platform_version = PlatformVersion::latest();
        let checkpoint_root = checkpoint
            .grove_db
            .root_hash(None, &platform_version.drive.grove_version)
            .unwrap()
            .expect("checkpoint root hash");
        let forged_snapshot = proto::Snapshot {
            height,
            version: 1,
            hash: checkpoint_root.to_vec(),
            metadata: encode_snapshot_metadata(PROTOCOL_VERSION_17),
        };

        let mut target_platform = TestPlatformBuilder::new()
            .with_config(config.clone())
            .build_with_mock_rpc();
        install_reconstruction_core_mocks(
            &mut target_platform.platform,
            proposers
                .iter()
                .map(|proposer| proposer.masternode.clone())
                .collect(),
            &validator_quorums,
        );
        let target_app = FullAbciApplication::new(&target_platform);

        let honest_offer_response = target_app
            .offer_snapshot(honest_offer_of_version_16)
            .expect("an honestly-labelled pre-v17 offer is answered, not errored");
        assert_eq!(
            honest_offer_response.result,
            i32::from(response_offer_snapshot::Result::Reject),
            "a snapshot that declares a pre-v17 protocol version must be refused up front"
        );

        let outcome = sync_snapshot(&source_app, &target_app, &forged_snapshot, false)
            .expect("a refused snapshot is answered, not errored");
        assert_eq!(
            outcome,
            SnapshotSyncOutcome::Rejected,
            "a snapshot without the reduced platform state must be refused"
        );
        assert!(
            target_platform.restore_fence.is_raised(),
            "a refused restore leaves the node empty and readers out, until another offer or \
             a genesis initialization"
        );

        // The target holds no usable platform state: it never advanced past genesis
        assert_eq!(
            target_platform.state.load().last_committed_block_height(),
            0
        );
        // ...and it did not keep the state it could not use: the refusal wipes back to a
        // clean slate so Tenderdash can offer another snapshot or fall back to block sync.
        assert_ne!(
            target_platform
                .drive
                .grove
                .root_hash(None, &platform_version.drive.grove_version)
                .unwrap()
                .expect("target root hash")
                .to_vec(),
            forged_snapshot.hash,
            "a refused snapshot must not be left on disk"
        );
    }
}
