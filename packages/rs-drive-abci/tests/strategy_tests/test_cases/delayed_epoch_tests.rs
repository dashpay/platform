//! From protocol version 18 on the epoch of a block follows from the time of the block three
//! heights below it, and the protocol version changes with it. These chains cross such changes
//! while documents are created and deleted, next to the same chain under the older rule.

#[cfg(test)]
mod tests {
    use crate::execution::run_chain_for_strategy;
    use crate::strategy::{NetworkStrategy, UpgradingInfo};
    use dash_platform_macros::stack_size;
    use dpp::block::extended_epoch_info::v0::ExtendedEpochInfoV0Getters;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::document_type::random_document::{
        DocumentFieldFillSize, DocumentFieldFillType,
    };
    use dpp::tests::json_document::json_document_to_created_contract;
    use dpp::version::{PlatformVersion, ProtocolVersion};
    use drive_abci::config::{
        ExecutionConfig, PlatformConfig, PlatformTestConfig, ValidatorSetConfig,
    };
    use drive_abci::platform_types::platform_state::PlatformStateV0Methods;
    use drive_abci::test::helpers::setup::TestPlatformBuilder;
    use platform_version::version::mocks::v10_test::TEST_PROTOCOL_VERSION_10;
    use std::collections::BTreeMap;
    use strategy_tests::frequency::Frequency;
    use strategy_tests::operations::{DocumentAction, DocumentOp, Operation, OperationType};
    use strategy_tests::{IdentityInsertInfo, Strategy};

    /// Enough for every masternode to propose, and so to vote for a version.
    const BLOCKS_PER_EPOCH: u64 = 24;
    const SEED: u64 = 15;

    /// What is left of a chain that ran.
    #[derive(Debug)]
    struct Ran {
        /// The first height and the protocol version of each epoch.
        epochs: Vec<(u64, ProtocolVersion)>,
        /// What the masternodes were paid.
        paid: BTreeMap<[u8; 32], u64>,
        /// How many transitions succeeded and failed.
        results: (usize, usize),
        total_credits: u64,
        version: ProtocolVersion,
    }

    /// Runs a chain on which every block brings an identity, a document and the deletion of one.
    /// After each block the credits have to add up, and a second execution as a validator that
    /// did not propose it has to come to the same state.
    async fn run(version: ProtocolVersion, next: Option<ProtocolVersion>, blocks: u64) -> Ran {
        let platform_version = PlatformVersion::get(version).expect("a known version");
        let created_contract = json_document_to_created_contract(
            "tests/supporting_files/contract/dashpay/dashpay-contract-all-mutable.json",
            1,
            true,
            platform_version,
        )
        .expect("expected to get contract from a json document");
        let contract = created_contract.data_contract().clone();
        let operation = |action| Operation {
            op_type: OperationType::Document(DocumentOp {
                contract: contract.clone(),
                action,
                document_type: contract
                    .document_type_for_name("contactRequest")
                    .expect("expected a contact request document type")
                    .to_owned_document_type(),
            }),
            frequency: Frequency {
                times_per_block_range: 1..2,
                chance_per_block: None,
            },
        };
        let strategy = NetworkStrategy {
            strategy: Strategy {
                start_contracts: vec![(created_contract, None)],
                operations: vec![
                    operation(DocumentAction::DocumentActionInsertRandom(
                        DocumentFieldFillType::FillIfNotRequired,
                        DocumentFieldFillSize::AnyDocumentFillSize,
                    )),
                    operation(DocumentAction::DocumentActionDelete),
                ],
                identity_inserts: IdentityInsertInfo {
                    frequency: Frequency {
                        times_per_block_range: 1..2,
                        chance_per_block: None,
                    },
                    ..Default::default()
                },
                ..Default::default()
            },
            total_hpmns: 10,
            upgrading_info: next.map(|next| UpgradingInfo {
                current_protocol_version: version,
                proposed_protocol_versions_with_weight: vec![(next, 1)],
                upgrade_three_quarters_life: 0.0,
            }),
            sign_instant_locks: true,
            sign_chain_locks: true,
            independent_process_proposal_verification: true,
            ..Default::default()
        };
        let config = PlatformConfig {
            validator_set: ValidatorSetConfig {
                quorum_size: 10,
                ..Default::default()
            },
            execution: ExecutionConfig {
                verify_sum_trees: true,
                epoch_time_length_s: BLOCKS_PER_EPOCH * 10,
                ..Default::default()
            },
            block_spacing_ms: 10_000,
            testing_configs: PlatformTestConfig::default_minimal_verifications(),
            ..Default::default()
        };
        let mut platform = TestPlatformBuilder::new()
            .with_config(config.clone())
            .with_initial_protocol_version(version)
            .build_with_mock_rpc();
        let outcome = run_chain_for_strategy(
            &mut platform,
            blocks,
            strategy,
            config,
            SEED,
            &mut None,
            &mut None,
        )
        .await;

        let mut results = (0, 0);
        for (_, result) in outcome
            .state_transition_results_per_block
            .values()
            .flatten()
        {
            match result.code {
                0 => results.0 += 1,
                _ => results.1 += 1,
            }
        }
        let paid = outcome.masternode_identity_balances.clone();
        let platform = outcome.abci_app.platform;
        let state = platform.state.load();
        let platform_version = state
            .current_platform_version()
            .expect("expected a platform version");
        let last_epoch = state.last_committed_block_epoch().index;
        let epochs = platform
            .drive
            .get_epochs_infos(0, last_epoch + 1, true, None, platform_version)
            .expect("expected the epochs")
            .into_iter()
            .map(|epoch| (epoch.first_block_height(), epoch.protocol_version()))
            .collect();
        let issues = platform
            .drive
            .grove
            .visualize_verify_grovedb(None, true, false, &platform_version.drive.grove_version)
            .expect("expected to verify the state");
        assert!(issues.is_empty(), "the state is damaged: {issues:?}");
        let total_credits = platform
            .drive
            .calculate_total_credits_balance(None, &platform_version.drive)
            .expect("expected the total credits");
        assert!(total_credits.ok().expect("expected to compare credits"));
        Ran {
            epochs,
            paid,
            results,
            total_credits: total_credits.total_credits_in_platform,
            version: state.current_protocol_version_in_consensus(),
        }
    }

    #[stack_size(8 * 1024 * 1024)]
    #[test]
    async fn should_start_epochs_three_blocks_later_and_pay_for_all_of_them() {
        let blocks = 4 * BLOCKS_PER_EPOCH + 6;
        let serial = run(17, None, blocks).await;
        let delayed = run(18, None, blocks).await;
        assert_eq!(serial.epochs.len(), 5);
        let later: Vec<_> = serial
            .epochs
            .iter()
            .enumerate()
            .map(|(epoch, (first, _))| (first + if epoch == 0 { 0 } else { 3 }, 18))
            .collect();
        assert_eq!(delayed.epochs, later);
        assert_eq!(serial.results, delayed.results);
        // Every identity brings credits, and so does Dash Core for each epoch.
        assert_eq!(serial.total_credits, delayed.total_credits);
        assert_eq!(serial.paid.len(), delayed.paid.len());
        assert!(delayed.paid.values().all(|paid| *paid > 0));
    }

    #[stack_size(8 * 1024 * 1024)]
    #[test]
    async fn should_change_the_version_with_the_delayed_epoch() {
        // The first epoch collects the votes, the second locks the version in and the third
        // starts with it.
        let blocks = 4 * BLOCKS_PER_EPOCH + 6;
        let ran = run(18, Some(TEST_PROTOCOL_VERSION_10), blocks).await;
        let versions: Vec<_> = ran.epochs.iter().map(|(_, version)| *version).collect();
        let next = TEST_PROTOCOL_VERSION_10;
        assert_eq!(versions, [18, 18, next, next, next]);
        assert_eq!(ran.version, next);
        // Refunds are priced by the version that an epoch started with, so an epoch must not have
        // two. The credits added up after every block, before and after the change.
        assert!(ran.results.0 > 0);
    }

    #[stack_size(8 * 1024 * 1024)]
    #[test]
    async fn should_go_over_to_the_delayed_epoch_at_the_upgrade() {
        let blocks = 4 * BLOCKS_PER_EPOCH + 6;
        let serial = run(17, None, blocks).await;
        let ran = run(17, Some(18), blocks).await;
        // The upgrade comes in time, and every later epoch three blocks after its time.
        let expected: Vec<_> = serial
            .epochs
            .iter()
            .zip([(0, 17), (0, 17), (0, 18), (3, 18), (3, 18)])
            .map(|((first, _), (later, version))| (first + later, version))
            .collect();
        assert_eq!(ran.epochs, expected);
    }
}
