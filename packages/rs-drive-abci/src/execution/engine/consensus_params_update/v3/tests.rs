use super::*;
use crate::config::PlatformConfig;
use crate::execution::types::block_execution_context::v0::BlockExecutionContextV0;
use crate::execution::types::block_state_info::v0::BlockStateInfoV0;
use crate::platform_types::epoch_info::v0::EpochInfoV0;
use crate::platform_types::epoch_info::EpochInfo;
use crate::platform_types::platform::validate_activation_params;
use crate::platform_types::platform_state::PlatformState;
use crate::platform_types::withdrawal::unsigned_withdrawal_txs::v0::UnsignedWithdrawalTxs;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::fixture::abci::complete_consensus_params;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use dpp::dashcore::Network;
use dpp::version::mocks::v7_test::TEST_PLATFORM_V7;
use dpp::version::mocks::v8_test::TEST_PLATFORM_V8;
use dpp::version::{ConsensusBlockParams, PLATFORM_VERSIONS};
use prost::Message;
use tenderdash_abci::consensus_params::hashed_params_v2_hash;
use tenderdash_abci::proto::types::{AbciParams, SynchronyParams, TimeoutParams, ValidatorParams};

fn platform() -> TempPlatform<MockCoreRPCLike> {
    TestPlatformBuilder::new()
        .with_config(PlatformConfig::default_local())
        .build_with_mock_rpc()
}

fn block_execution_context(platform_state: PlatformState) -> BlockExecutionContext {
    BlockExecutionContextV0 {
        block_state_info: BlockStateInfoV0 {
            height: 1,
            round: 0,
            block_time_ms: 1,
            previous_block_time_ms: None,
            proposer_pro_tx_hash: [0u8; 32],
            core_chain_locked_height: 1,
            block_hash: None,
            app_hash: None,
        }
        .into(),
        epoch_info: EpochInfo::V0(EpochInfoV0 {
            current_epoch_index: 0,
            previous_epoch_index: None,
            is_epoch_change: false,
        }),
        unsigned_withdrawal_transactions: UnsignedWithdrawalTxs::default(),
        block_address_balance_changes: Default::default(),
        block_platform_state: platform_state,
        proposer_results: None,
        consensus_params_record: None,
    }
    .into()
}

#[test]
fn should_match_the_golden_consensus_params_encoding_and_full_hash() {
    let params = complete_consensus_params(0);
    assert_eq!(params.encoded_len(), 112);
    assert_eq!(hex::encode(params.encode_to_vec()), "0a18088080c00a10ffffffffffffffffff012080804028a08d06120e08a08d0612040880c60a188080401a0c0a08626c7331323338311000220210032a0c0a02080c120610c0e0e6f00132200a02080312061080cab5ee011a02080122061080cab5ee013a0208024202080a3a020801");
    assert_eq!(
        hex::encode(hashed_params_v2_hash(&params).unwrap()),
        "6d92bc5f771ce3676f7be5490025dbff5954f3ba99047ea7c7eef26f42d78c73"
    );
}

#[test]
fn should_build_valid_activation_params_for_every_network() {
    for network in [
        Network::Mainnet,
        Network::Testnet,
        Network::Devnet,
        Network::Regtest,
    ] {
        let params = activation_consensus_params(network, &TEST_PLATFORM_V8).unwrap();
        validate_activation_params(&params, &TEST_PLATFORM_V8).unwrap();
        let block = params.block.unwrap();
        let evidence = params.evidence.unwrap();
        assert_eq!(evidence.max_bytes, 0);
        assert!(evidence.max_bytes <= block.max_bytes);
        assert!(block.max_witness_bytes > 0);
        assert!(block.witness_retention > 0);
        let validator = params.validator.as_ref().unwrap();
        assert!(!validator.pub_key_types.is_empty());
        assert_eq!(validator.voting_power_threshold, Some(0));
        let timeout = params.timeout.unwrap();
        let silence = timeout.proposer_silence.unwrap();
        let heartbeat = timeout.proposer_heartbeat.unwrap();
        assert!((silence.seconds, silence.nanos) > (heartbeat.seconds, heartbeat.nanos));
        if matches!(network, Network::Devnet | Network::Regtest) {
            assert_eq!(
                params,
                activation_consensus_params(Network::Mainnet, &TEST_PLATFORM_V8).unwrap()
            );
        }
    }
}

#[test]
fn should_match_the_network_activation_hashes() {
    for (network, expected) in [
        (
            Network::Mainnet,
            "7f884de73fba10d1a2eaefe82a3ef08b5ae6989650e947d86da7fc66b35dfe07",
        ),
        (
            Network::Testnet,
            "376a1e92a7d42354a6cee843e6642caf66178549bc81fe675f7f42c2dbcb8217",
        ),
    ] {
        let params = activation_consensus_params(network, &TEST_PLATFORM_V8).unwrap();
        assert_eq!(
            hex::encode(hashed_params_v2_hash(&params).unwrap()),
            expected,
            "{network:?}"
        );
    }
}

#[test]
fn should_refuse_missing_activation_policies() {
    let mut missing_block = TEST_PLATFORM_V8;
    missing_block.consensus.block = None;
    let mut missing_evidence = TEST_PLATFORM_V8;
    missing_evidence.consensus.evidence = None;
    for version in [missing_block, missing_evidence] {
        assert!(matches!(
            activation_consensus_params(Network::Mainnet, &version),
            Err(Error::Execution(ExecutionError::CorruptedCodeExecution(_)))
        ));
    }
}

#[test]
fn should_return_the_network_consensus_params_at_activation_and_on_a_skipped_upgrade() {
    let platform = platform();
    let tx = platform.drive.grove.start_transaction();
    let mut later = TEST_PLATFORM_V8;
    later.protocol_version += 2;
    later.consensus.block.as_mut().unwrap().max_gas = -1;
    later
        .consensus
        .evidence
        .as_mut()
        .unwrap()
        .max_age_num_blocks = 80_000;
    later.consensus.max_witness_bytes = 200_000;
    later.consensus.witness_retention = 345;
    for next in [&TEST_PLATFORM_V8, &later] {
        let mut context = block_execution_context(platform.state.load().as_ref().clone());
        let update = platform
            .consensus_params_update(PlatformVersion::latest(), &mut context, &tx, next)
            .unwrap()
            .unwrap();
        assert_eq!(
            update.validator.as_ref().unwrap().voting_power_threshold,
            Some(0)
        );
        assert_eq!(
            update,
            activation_consensus_params(platform.config.network, next).unwrap()
        );
        let block = update.block.unwrap();
        assert_eq!(block.max_gas, next.consensus.block.unwrap().max_gas);
        assert_eq!(block.max_witness_bytes, next.consensus.max_witness_bytes);
        assert_eq!(block.witness_retention, next.consensus.witness_retention);
        assert_eq!(
            update.evidence.unwrap().max_age_num_blocks,
            next.consensus.evidence.unwrap().max_age_num_blocks
        );
        assert_eq!(context.consensus_params_record(), Some(&update));
        assert_eq!(
            platform.fetch_consensus_params(Some(&tx), next).unwrap(),
            None
        );
    }
}

#[test]
fn should_keep_pre_activation_updates_legacy() {
    let platform = platform();
    let tx = platform.drive.grove.start_transaction();
    let mut context = block_execution_context(platform.state.load().as_ref().clone());
    let mut inactive = TEST_PLATFORM_V7;
    inactive.drive_abci.methods.engine.consensus_params_update = 3;
    for next in PLATFORM_VERSIONS
        .iter()
        .chain([&TEST_PLATFORM_V7, &inactive])
    {
        let update = platform
            .consensus_params_update(PlatformVersion::first(), &mut context, &tx, next)
            .unwrap();
        if let Some(update) = update {
            assert!(update.version.unwrap().consensus_version < 3);
            assert!(update.block.is_none());
        }
        assert!(context.consensus_params_record().is_none());
    }
}

#[test]
fn should_preserve_effective_witness_limits_in_whole_block_updates() {
    let platform = platform();
    let version = &TEST_PLATFORM_V8;
    let mut next = TEST_PLATFORM_V8;
    next.protocol_version += 1;
    let mut record = complete_consensus_params(0);
    let tx = platform.drive.grove.start_transaction();
    let mut context = block_execution_context(platform.state.load().as_ref().clone());
    assert!(platform
        .consensus_params_update(version, &mut context, &tx, &next)
        .unwrap()
        .is_none());
    next.consensus.block = Some(ConsensusBlockParams {
        max_bytes: 10_000_000,
        max_gas: -1,
    });
    assert!(platform
        .consensus_params_update(version, &mut context, &tx, &next)
        .is_err());
    for limit in [0, 200_000] {
        let mut block = record.block.unwrap();
        block.max_witness_bytes = limit;
        block.witness_retention = 345;
        record.block = Some(block);
        platform
            .store_consensus_params(&record, &tx, version)
            .unwrap();
        let mut context = block_execution_context(platform.state.load().as_ref().clone());
        let update = platform
            .consensus_params_update(version, &mut context, &tx, &next)
            .unwrap()
            .unwrap();
        block.max_bytes = 10_000_000;
        assert_eq!(
            update,
            ConsensusParams {
                block: Some(block),
                ..Default::default()
            }
        );
        let expected = ConsensusParams {
            block: Some(block),
            ..record.clone()
        };
        assert_eq!(context.consensus_params_record(), Some(&expected));
        assert_eq!(
            platform
                .fetch_consensus_params(Some(&tx), version)
                .unwrap()
                .as_ref(),
            Some(&record)
        );
        platform
            .store_consensus_params(&expected, &tx, version)
            .unwrap();
        let mut context = block_execution_context(platform.state.load().as_ref().clone());
        assert!(platform
            .consensus_params_update(version, &mut context, &tx, &next)
            .unwrap()
            .is_none());
        assert!(context.consensus_params_record().is_none());
    }
}

#[test]
fn should_never_stage_an_incomplete_consensus_params_record() {
    let platform = platform();
    let version = &TEST_PLATFORM_V8;
    let mut next = TEST_PLATFORM_V8;
    next.consensus.block = Some(ConsensusBlockParams {
        max_bytes: 10_000_000,
        max_gas: -1,
    });
    let tx = platform.drive.grove.start_transaction();
    let mut corrupt = complete_consensus_params(0);
    corrupt.abci = None;
    platform
        .store_consensus_params(&corrupt, &tx, version)
        .unwrap();
    let mut context = block_execution_context(platform.state.load().as_ref().clone());
    assert!(matches!(
        platform.consensus_params_update(version, &mut context, &tx, &next),
        Err(Error::Execution(ExecutionError::CorruptedCachedState(_)))
    ));
    assert!(context.consensus_params_record().is_none());
}

#[test]
fn should_send_only_the_changed_evidence_group() {
    let platform = platform();
    let version = &TEST_PLATFORM_V8;
    let mut next = TEST_PLATFORM_V8;
    next.consensus.evidence.as_mut().unwrap().max_age_num_blocks = 80_000;
    let mut expected = complete_consensus_params(0);
    let tx = platform.drive.grove.start_transaction();
    platform
        .store_consensus_params(&expected, &tx, version)
        .unwrap();
    let mut context = block_execution_context(platform.state.load().as_ref().clone());
    let update = platform
        .consensus_params_update(version, &mut context, &tx, &next)
        .unwrap()
        .unwrap();
    expected.evidence.as_mut().unwrap().max_age_num_blocks = 80_000;
    expected.evidence.as_mut().unwrap().max_bytes = 0;
    assert_eq!(
        update,
        ConsensusParams {
            evidence: expected.evidence,
            ..Default::default()
        }
    );
    assert_eq!(context.consensus_params_record(), Some(&expected));
}

#[test]
fn should_merge_ordinary_updates_by_presence_including_explicit_zero() {
    let platform = platform();
    let mut record = complete_consensus_params(0);
    record.validator.as_mut().unwrap().voting_power_threshold = Some(100);
    for (threshold, effective) in [(None, 100), (Some(0), 0), (None, 0), (Some(200), 200)] {
        let update = ConsensusParams {
            validator: Some(ValidatorParams {
                pub_key_types: vec!["ed25519".into(), "bls12381".into()],
                voting_power_threshold: threshold,
            }),
            ..Default::default()
        };
        let mut expected = record.clone();
        expected.validator = update.validator.clone();
        expected.validator.as_mut().unwrap().voting_power_threshold = Some(effective);
        merge_update(&mut record, &update);
        assert_eq!(record, expected);
        let tx = platform.drive.grove.start_transaction();
        platform
            .store_consensus_params(&record, &tx, &TEST_PLATFORM_V8)
            .unwrap();
        platform.drive.grove.commit_transaction(tx).value.unwrap();
        assert_eq!(
            platform
                .fetch_consensus_params(None, &TEST_PLATFORM_V8)
                .unwrap(),
            Some(expected)
        );
    }
    let duration = Some(Duration {
        seconds: 4,
        nanos: 0,
    });
    let mut expected = record.clone();
    expected.timeout.as_mut().unwrap().proposer_heartbeat = duration;
    expected.synchrony.as_mut().unwrap().message_delay = duration;
    expected.abci.as_mut().unwrap().recheck_tx = false;
    merge_update(
        &mut record,
        &ConsensusParams {
            timeout: Some(TimeoutParams {
                proposer_heartbeat: duration,
                ..Default::default()
            }),
            synchrony: Some(SynchronyParams {
                message_delay: duration,
                ..Default::default()
            }),
            abci: Some(AbciParams { recheck_tx: false }),
            ..Default::default()
        },
    );
    assert_eq!(record, expected);
}

#[test]
fn should_report_the_invalid_witness_limit_before_staging_activation() {
    let platform = platform();
    let tx = platform.drive.grove.start_transaction();
    let mut context = block_execution_context(platform.state.load().as_ref().clone());
    let mut next = TEST_PLATFORM_V8;
    next.consensus.max_witness_bytes = 112_003;
    let error = platform
        .consensus_params_update(PlatformVersion::latest(), &mut context, &tx, &next)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("max_witness_bytes") && error.contains("112004"),
        "{error}"
    );
    assert!(context.consensus_params_record().is_none());
}
