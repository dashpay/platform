use super::*;
use crate::config::PlatformConfig;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::fixture::abci::{complete_consensus_params, static_init_chain_request};
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use dpp::bls::SecretKey;
use dpp::dashcore::hashes::Hash;
use dpp::dashcore::{BlockHash, ChainLock, QuorumHash};
use dpp::dashcore_rpc::dashcore_rpc_json::{
    ExtendedQuorumDetails, ExtendedQuorumListResult, QuorumInfoResult, SoftforkInfo, SoftforkType,
};
use dpp::version::mocks::v8_test::TEST_PLATFORM_V8;
use rand::{rngs::StdRng, SeedableRng};
use std::collections::HashMap;
use tenderdash_abci::proto::types::{BlockParams, ConsensusParams, VersionParams};

fn platform() -> TempPlatform<MockCoreRPCLike> {
    let mut platform = TestPlatformBuilder::new()
        .with_config(PlatformConfig::default_local())
        .build_with_mock_rpc()
        .with_no_core_masternodes();
    // Hold Core inputs fixed so the genesis root isolates the protocol selection.
    let quorum_type = platform.config.validator_set.quorum_type;
    let chain_lock_type = platform.config.chain_lock.quorum_type;
    let instant_lock_type = platform.config.instant_lock.quorum_type;
    let rpc = &mut platform.core_rpc;
    rpc.expect_get_fork_info().returning(|_| {
        Ok(Some(SoftforkInfo {
            softfork_type: SoftforkType::Bip9,
            active: true,
            height: Some(1),
            bip9: None,
        }))
    });
    rpc.expect_get_best_chain_lock().returning(|| {
        Ok(ChainLock {
            block_height: 1,
            block_hash: BlockHash::all_zeros(),
            signature: [0; 96].into(),
        })
    });
    rpc.expect_get_block_time_from_height().returning(|_| Ok(0));
    let quorum_hash = QuorumHash::from_byte_array([1; 32]);
    rpc.expect_get_quorum_listextended().returning(move |_| {
        let details = ExtendedQuorumDetails {
            creation_height: 1,
            quorum_index: None,
            mined_block_hash: BlockHash::all_zeros(),
            num_valid_members: 0,
            health_ratio: 1.0,
        };
        Ok(ExtendedQuorumListResult {
            quorums_by_type: HashMap::from([
                (chain_lock_type, HashMap::new()),
                (instant_lock_type, HashMap::new()),
                (quorum_type, HashMap::from([(quorum_hash, details)])),
            ]),
        })
    });
    rpc.expect_get_quorum_info().returning(move |_, _, _| {
        Ok(QuorumInfoResult {
            height: 1,
            quorum_type,
            quorum_hash,
            quorum_index: 0,
            mined_block: vec![],
            members: vec![],
            quorum_public_key: SecretKey::random(&mut StdRng::seed_from_u64(1))
                .public_key()
                .to_bytes()
                .to_vec(),
            secret_key_share: None,
        })
    });

    platform
}

#[test]
fn should_reject_incompatible_init_chain_before_dispatch() {
    let platform = platform();
    let tx = platform.drive.grove.start_transaction();
    for (version, bytes, retention) in [(3, 0, 0), (2, 1, 0), (0, 0, 1), (-1, 0, 0), (4, 0, 0)] {
        let mut request = static_init_chain_request(&platform.config, 15);
        request.consensus_params = Some(ConsensusParams {
            version: Some(VersionParams {
                consensus_version: version,
            }),
            block: Some(BlockParams {
                max_witness_bytes: bytes,
                witness_retention: retention,
                ..Default::default()
            }),
            ..Default::default()
        });
        let error = platform.init_chain(request, &tx).unwrap_err();
        assert!(error.to_string().contains("consensus version"), "{error}");
    }
}

#[test]
fn should_keep_the_legacy_init_chain_response_without_a_record() {
    let platform = platform();
    let tx = platform.drive.grove.start_transaction();
    let version = PlatformVersion::get(15).unwrap();
    let mut request = static_init_chain_request(&platform.config, version.protocol_version);
    request.initial_core_height = 1;
    let response = platform.init_chain(request, &tx).unwrap();
    let update = response.consensus_params.unwrap();
    assert_eq!(update.version.unwrap().consensus_version, 2);
    assert_eq!(update.evidence.unwrap().max_bytes, 0);
    assert!(update.block.is_none());
    assert_eq!(
        platform.fetch_consensus_params(Some(&tx), version).unwrap(),
        None
    );
    assert!(!platform
        .state
        .load()
        .split_form_active_at_height(1)
        .unwrap());
}

#[test]
fn should_store_the_effective_init_chain_snapshot_in_the_genesis_transaction() {
    // Each protocol version keeps a complete genesis of the consensus version it selects
    let local = [
        (16, None),
        (16, Some(2)),
        (16, Some(3)),
        (17, None),
        (17, Some(0)),
        (17, Some(1)),
        (17, Some(2)),
        (17, Some(4)),
    ];
    let local = local.map(|(version, cv)| (Network::Regtest, version, cv, Some(100)));
    let public = [Network::Mainnet, Network::Testnet, Network::Devnet]
        .into_iter()
        .flat_map(|network| {
            [(16, 2), (16, 3), (17, 2), (17, 4)]
                .map(|(version, cv)| (network, version, Some(cv), Some(100)))
        });
    for (network, protocol_version, cv, threshold) in local.into_iter().chain(public).chain([
        (Network::Regtest, 16, Some(2), None),
        (Network::Regtest, 16, Some(2), Some(0)),
    ]) {
        let mut platform = platform();
        platform.config.network = network;
        let version = PlatformVersion::get(protocol_version).unwrap();
        let complete = cv == Some(i32::from(version.consensus.tenderdash_consensus_version));
        let mut request = static_init_chain_request(&platform.config, version.protocol_version);
        request.initial_core_height = 1;
        let mut params = complete_consensus_params(100);
        params.validator.as_mut().unwrap().voting_power_threshold = threshold;
        params.version = cv.map(|consensus_version| VersionParams { consensus_version });
        let expected = if complete {
            params.clone()
        } else {
            params.block.as_mut().unwrap().max_witness_bytes = 0;
            params.block.as_mut().unwrap().witness_retention = 0;
            let mut activation = activation_consensus_params(network, version).unwrap();
            if network == Network::Regtest {
                activation
                    .validator
                    .as_mut()
                    .unwrap()
                    .voting_power_threshold = threshold.or(Some(0));
            }
            activation
        };
        request.consensus_params = Some(params);
        let tx = platform.drive.grove.start_transaction();
        // Public chains replay their original protocol at genesis. Exercise this
        // generation directly there to isolate its network-specific defaults.
        let response = match network {
            Network::Mainnet | Network::Testnet => platform.init_chain_v1(request, &tx, version),
            _ => platform.init_chain(request, &tx),
        }
        .unwrap();
        assert_eq!(
            response.consensus_params,
            (!complete).then_some(expected.clone())
        );
        assert_eq!(
            platform.fetch_consensus_params(Some(&tx), version).unwrap(),
            Some(expected.clone())
        );
        assert_eq!(
            platform.fetch_consensus_params(None, version).unwrap(),
            None
        );
        assert!(!platform
            .state
            .load()
            .split_form_active_at_height(0)
            .unwrap());
        assert!(platform
            .state
            .load()
            .split_form_active_at_height(1)
            .unwrap());
        platform.drive.grove.commit_transaction(tx).value.unwrap();
        assert_eq!(
            platform.fetch_consensus_params(None, version).unwrap(),
            Some(expected.clone())
        );
        let config = platform.config.clone();
        drop(platform.platform);
        let reopened = TempPlatform::open_with_tempdir(platform.tempdir, config);
        assert_eq!(
            reopened.fetch_consensus_params(None, version).unwrap(),
            Some(expected)
        );
    }
}

#[test]
fn should_refuse_incomplete_active_genesis_without_substituting_compiled_parameters() {
    let platform = platform();
    let tx = platform.drive.grove.start_transaction();
    let refuse = |params, field: &str| {
        let mut request =
            static_init_chain_request(&platform.config, TEST_PLATFORM_V8.protocol_version);
        request.consensus_params = Some(params);
        let error = platform.init_chain(request, &tx).unwrap_err();
        assert!(error.to_string().contains(field), "{field}: {error}");
    };
    let mut params = complete_consensus_params(0);
    params.validator.as_mut().unwrap().voting_power_threshold = None;
    refuse(params, "threshold");
    refuse(
        ConsensusParams {
            abci: None,
            ..complete_consensus_params(0)
        },
        "abci",
    );
    for version in [-1, 4] {
        let mut params = complete_consensus_params(0);
        params.version.as_mut().unwrap().consensus_version = version;
        refuse(params, "consensus version");
    }
    for value in [0, -1] {
        let mut params = complete_consensus_params(0);
        params.block.as_mut().unwrap().max_witness_bytes = value;
        refuse(params, "max_witness_bytes");
        let mut params = complete_consensus_params(0);
        params.block.as_mut().unwrap().witness_retention = value;
        refuse(params, "witness_retention");
    }
    for duration in [None, Some(Default::default())] {
        let mut params = complete_consensus_params(0);
        params.timeout.as_mut().unwrap().proposer_heartbeat = duration;
        refuse(params, "proposer_heartbeat");
        let mut params = complete_consensus_params(0);
        params.timeout.as_mut().unwrap().proposer_silence = duration;
        refuse(params, "proposer_silence");
    }
    assert_eq!(
        platform
            .fetch_consensus_params(Some(&tx), &TEST_PLATFORM_V8)
            .unwrap(),
        None
    );
}

#[test]
fn should_refuse_an_unknown_consensus_version_with_a_legacy_genesis() {
    let platform = platform();
    let tx = platform.drive.grove.start_transaction();
    let mut version = TEST_PLATFORM_V8;
    version.consensus.tenderdash_consensus_version = 5;
    let request = static_init_chain_request(&platform.config, version.protocol_version);
    assert!(matches!(
        platform.init_chain_v1(request, &tx, &version),
        Err(Error::Execution(ExecutionError::InvalidConsensusActivationParams(reason)))
            if reason.contains("consensus version 5")
    ));
    assert_eq!(
        platform
            .fetch_consensus_params(Some(&tx), &version)
            .unwrap(),
        None
    );
}

#[test]
fn should_refuse_a_complete_genesis_below_the_required_consensus_version() {
    let platform = platform();
    let tx = platform.drive.grove.start_transaction();
    let mut version = TEST_PLATFORM_V8;
    version.consensus.tenderdash_consensus_version = 4;
    let mut request = static_init_chain_request(&platform.config, version.protocol_version);
    request.initial_core_height = 1;
    request.consensus_params = Some(complete_consensus_params(0));
    let error = platform.init_chain_v1(request, &tx, &version).unwrap_err();
    assert!(error.to_string().contains("expected 4"), "{error}");
    assert_eq!(
        platform
            .fetch_consensus_params(Some(&tx), &version)
            .unwrap(),
        None
    );
}

#[test]
fn should_require_room_for_the_largest_transition_in_a_full_genesis() {
    let platform = platform();
    let version = &TEST_PLATFORM_V8;
    let tx = platform.drive.grove.start_transaction();
    for limit in [65_539, 112_003, 112_004] {
        let mut request = static_init_chain_request(&platform.config, version.protocol_version);
        request.initial_core_height = 1;
        let mut params = complete_consensus_params(0);
        params.block.as_mut().unwrap().max_witness_bytes = limit;
        request.consensus_params = Some(params.clone());
        let result = platform.init_chain(request, &tx);
        if limit < 112_004 {
            let error = result.unwrap_err().to_string();
            assert!(
                error.contains("max_witness_bytes") && error.contains("112004"),
                "{error}"
            );
            assert!(platform
                .fetch_consensus_params(Some(&tx), version)
                .unwrap()
                .is_none());
        } else {
            assert!(result.unwrap().consensus_params.is_none());
            assert_eq!(
                platform.fetch_consensus_params(Some(&tx), version).unwrap(),
                Some(params)
            );
        }
    }
}
