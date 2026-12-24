use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::engine::consensus_params_update::v0::consensus_params_update_v0;
use crate::platform_types::epoch_info::EpochInfo;
use dpp::dashcore::Network;
use dpp::version::PlatformVersion;
use tenderdash_abci::proto::types::ConsensusParams;

mod v0;
mod v1;
mod v2;

pub(crate) fn consensus_params_update(
    network: Network,
    original_platform_version: &PlatformVersion,
    new_platform_version: &PlatformVersion,
    epoch_info: &EpochInfo,
) -> Result<Option<ConsensusParams>, Error> {
    match new_platform_version
        .drive_abci
        .methods
        .engine
        .consensus_params_update
    {
        0 => Ok(consensus_params_update_v0(
            network,
            original_platform_version,
            new_platform_version,
            epoch_info,
        )),
        1 => Ok(v1::consensus_params_update_v1(
            network,
            original_platform_version,
            new_platform_version,
            epoch_info,
        )),
        2 => Ok(v2::consensus_params_update_v2(
            network,
            original_platform_version,
            new_platform_version,
            epoch_info,
        )),
        version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "consensus_params_update".to_string(),
            known_versions: vec![0, 1, 2],
            received: version,
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform_types::epoch_info::v0::EpochInfoV0;
    use dpp::dashcore::Network;
    use dpp::version::PlatformVersion;

    /// Helper: build an EpochInfo that represents the first block of a given epoch.
    fn epoch_change_to(epoch_index: u16) -> EpochInfo {
        EpochInfo::V0(EpochInfoV0 {
            current_epoch_index: epoch_index,
            previous_epoch_index: if epoch_index > 0 {
                Some(epoch_index - 1)
            } else {
                None
            },
            is_epoch_change: true,
        })
    }

    /// Helper: build an EpochInfo for a non-epoch-change block in a given epoch.
    fn mid_epoch(epoch_index: u16) -> EpochInfo {
        EpochInfo::V0(EpochInfoV0 {
            current_epoch_index: epoch_index,
            previous_epoch_index: None,
            is_epoch_change: false,
        })
    }

    // -----------------------------------------------------------------------
    // Tests for the top-level version dispatch
    // -----------------------------------------------------------------------

    mod version_dispatch {
        use super::*;

        #[test]
        fn dispatches_to_v0_when_version_is_0() {
            // PlatformVersion v1 has consensus_params_update = 0
            let platform_v1 = PlatformVersion::first();
            assert_eq!(
                platform_v1
                    .drive_abci
                    .methods
                    .engine
                    .consensus_params_update,
                0
            );
            let epoch_info = mid_epoch(5);
            // Same version for original and new => None
            let result =
                consensus_params_update(Network::Mainnet, platform_v1, platform_v1, &epoch_info);
            assert!(result.is_ok());
            assert!(result.unwrap().is_none());
        }

        #[test]
        fn dispatches_to_v1_when_version_is_1() {
            // PlatformVersion v3+ has consensus_params_update = 1
            let platform_v3 = PlatformVersion::get(3).unwrap();
            assert_eq!(
                platform_v3
                    .drive_abci
                    .methods
                    .engine
                    .consensus_params_update,
                1
            );
            let epoch_info = mid_epoch(5);
            // Same version for original and new => None
            let result =
                consensus_params_update(Network::Mainnet, platform_v3, platform_v3, &epoch_info);
            assert!(result.is_ok());
            assert!(result.unwrap().is_none());
        }

        #[test]
        fn returns_error_for_unknown_version() {
            // Clone a real PlatformVersion and set consensus_params_update to an
            // invalid value so we exercise the actual dispatch error path.
            let mut bad_version = PlatformVersion::first().clone();
            bad_version
                .drive_abci
                .methods
                .engine
                .consensus_params_update = 99;

            let epoch_info = mid_epoch(5);
            let result = consensus_params_update(
                Network::Mainnet,
                PlatformVersion::first(),
                &bad_version,
                &epoch_info,
            );

            match result {
                Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                    method,
                    known_versions,
                    received,
                })) => {
                    assert_eq!(method, "consensus_params_update");
                    assert_eq!(known_versions, vec![0, 1, 2]);
                    assert_eq!(received, 99);
                }
                other => panic!("expected UnknownVersionMismatch error, got: {:?}", other),
            }
        }
    }

    // -----------------------------------------------------------------------
    // Tests for consensus_params_update_v0
    // -----------------------------------------------------------------------

    mod v0_tests {
        use super::*;
        use crate::execution::engine::consensus_params_update::v0::consensus_params_update_v0;

        #[test]
        fn dash_mainnet_epoch_3_returns_emergency_update() {
            let platform_v1 = PlatformVersion::first();
            let epoch_info = epoch_change_to(3);

            let result =
                consensus_params_update_v0(Network::Mainnet, platform_v1, platform_v1, &epoch_info);

            let params = result.expect("should return Some for Mainnet epoch 3");
            let version = params.version.expect("should have version params");
            assert_eq!(version.app_version, platform_v1.protocol_version as u64);
            assert_eq!(version.consensus_version, 1);
            // All other fields should be None
            assert!(params.block.is_none());
            assert!(params.evidence.is_none());
            assert!(params.validator.is_none());
            assert!(params.synchrony.is_none());
            assert!(params.timeout.is_none());
            assert!(params.abci.is_none());
        }

        #[test]
        fn dash_mainnet_epoch_3_uses_new_version_app_version() {
            let platform_v1 = PlatformVersion::first();
            let platform_v3 = PlatformVersion::get(3).unwrap();
            let epoch_info = epoch_change_to(3);

            let result =
                consensus_params_update_v0(Network::Mainnet, platform_v1, platform_v3, &epoch_info);

            let params = result.expect("should return Some for Mainnet epoch 3");
            let version = params.version.unwrap();
            // The app_version should come from new_platform_version, not original
            assert_eq!(version.app_version, platform_v3.protocol_version as u64);
        }

        #[test]
        fn dash_mainnet_not_epoch_3_falls_through_to_normal_logic() {
            let platform_v1 = PlatformVersion::first();
            let epoch_info = epoch_change_to(4); // Not epoch 3

            // Same versions => None
            let result =
                consensus_params_update_v0(Network::Mainnet, platform_v1, platform_v1, &epoch_info);
            assert!(result.is_none());
        }

        #[test]
        fn dash_mainnet_mid_epoch_3_does_not_trigger_emergency() {
            let platform_v1 = PlatformVersion::first();
            // Not the first block of epoch 3 (is_epoch_change = false)
            let epoch_info = mid_epoch(3);

            let result =
                consensus_params_update_v0(Network::Mainnet, platform_v1, platform_v1, &epoch_info);
            assert!(result.is_none());
        }

        #[test]
        fn testnet_epoch_1480_returns_emergency_update() {
            let platform_v1 = PlatformVersion::first();
            let epoch_info = epoch_change_to(1480);

            let result =
                consensus_params_update_v0(Network::Testnet, platform_v1, platform_v1, &epoch_info);

            let params = result.expect("should return Some for Testnet epoch 1480");
            let version = params.version.expect("should have version params");
            assert_eq!(version.app_version, platform_v1.protocol_version as u64);
            assert_eq!(version.consensus_version, 1);
        }

        #[test]
        fn testnet_not_epoch_1480_falls_through_to_normal_logic() {
            let platform_v1 = PlatformVersion::first();
            let epoch_info = epoch_change_to(1479);

            let result =
                consensus_params_update_v0(Network::Testnet, platform_v1, platform_v1, &epoch_info);
            assert!(result.is_none());
        }

        #[test]
        fn testnet_mid_epoch_1480_does_not_trigger_emergency() {
            let platform_v1 = PlatformVersion::first();
            let epoch_info = mid_epoch(1480);

            let result =
                consensus_params_update_v0(Network::Testnet, platform_v1, platform_v1, &epoch_info);
            assert!(result.is_none());
        }

        #[test]
        fn regtest_never_triggers_emergency_update() {
            let platform_v1 = PlatformVersion::first();
            // Even on epoch 3, Regtest should not trigger emergency
            let epoch_info = epoch_change_to(3);

            let result =
                consensus_params_update_v0(Network::Regtest, platform_v1, platform_v1, &epoch_info);
            // Same tenderdash_consensus_version => None
            assert!(result.is_none());
        }

        #[test]
        fn devnet_never_triggers_emergency_update() {
            let platform_v1 = PlatformVersion::first();
            let epoch_info = epoch_change_to(3);

            let result =
                consensus_params_update_v0(Network::Devnet, platform_v1, platform_v1, &epoch_info);
            assert!(result.is_none());
        }

        #[test]
        fn same_consensus_version_returns_none() {
            // v1 and v2 both have tenderdash_consensus_version = 0
            let platform_v1 = PlatformVersion::first();
            let platform_v2 = PlatformVersion::get(2).unwrap();
            let epoch_info = mid_epoch(10);

            let result =
                consensus_params_update_v0(Network::Regtest, platform_v1, platform_v2, &epoch_info);
            assert!(result.is_none());
        }

        #[test]
        fn different_consensus_version_returns_update() {
            // v2 has tenderdash_consensus_version = 0, v3 has tenderdash_consensus_version = 1
            let platform_v2 = PlatformVersion::get(2).unwrap();
            let platform_v3 = PlatformVersion::get(3).unwrap();
            let epoch_info = mid_epoch(10);

            let result =
                consensus_params_update_v0(Network::Regtest, platform_v2, platform_v3, &epoch_info);

            let params = result.expect("should return Some when consensus versions differ");
            let version = params.version.expect("should have version params");
            assert_eq!(version.app_version, platform_v3.protocol_version as u64);
            assert_eq!(
                version.consensus_version,
                platform_v3.consensus.tenderdash_consensus_version as i32
            );
        }

        #[test]
        fn different_consensus_version_on_devnet_returns_update() {
            let platform_v2 = PlatformVersion::get(2).unwrap();
            let platform_v3 = PlatformVersion::get(3).unwrap();
            let epoch_info = epoch_change_to(5);

            let result =
                consensus_params_update_v0(Network::Devnet, platform_v2, platform_v3, &epoch_info);

            let params = result.expect("should return Some when consensus versions differ");
            let version = params.version.unwrap();
            assert_eq!(version.app_version, platform_v3.protocol_version as u64);
            assert_eq!(
                version.consensus_version,
                platform_v3.consensus.tenderdash_consensus_version as i32
            );
        }

        #[test]
        fn emergency_update_takes_priority_over_normal_version_change() {
            // When on Dash mainnet epoch 3, emergency update fires even if
            // consensus versions also differ
            let platform_v2 = PlatformVersion::get(2).unwrap();
            let platform_v3 = PlatformVersion::get(3).unwrap();
            let epoch_info = epoch_change_to(3);

            let result =
                consensus_params_update_v0(Network::Mainnet, platform_v2, platform_v3, &epoch_info);

            let params = result.expect("should return Some for emergency update");
            let version = params.version.unwrap();
            // Emergency update always sets consensus_version to 1
            assert_eq!(version.consensus_version, 1);
            assert_eq!(version.app_version, platform_v3.protocol_version as u64);
        }
    }

    // -----------------------------------------------------------------------
    // Tests for consensus_params_update_v1
    // -----------------------------------------------------------------------

    mod v1_tests {
        use super::*;
        use crate::execution::engine::consensus_params_update::v1::consensus_params_update_v1;

        #[test]
        fn dash_mainnet_epoch_3_returns_emergency_update() {
            let platform_v3 = PlatformVersion::get(3).unwrap();
            let epoch_info = epoch_change_to(3);

            let result =
                consensus_params_update_v1(Network::Mainnet, platform_v3, platform_v3, &epoch_info);

            let params = result.expect("should return Some for Mainnet epoch 3");
            let version = params.version.expect("should have version params");
            assert_eq!(version.app_version, platform_v3.protocol_version as u64);
            assert_eq!(version.consensus_version, 1);
        }

        #[test]
        fn testnet_epoch_1480_returns_emergency_update() {
            let platform_v3 = PlatformVersion::get(3).unwrap();
            let epoch_info = epoch_change_to(1480);

            let result =
                consensus_params_update_v1(Network::Testnet, platform_v3, platform_v3, &epoch_info);

            let params = result.expect("should return Some for Testnet epoch 1480");
            let version = params.version.unwrap();
            assert_eq!(version.consensus_version, 1);
        }

        #[test]
        fn testnet_not_epoch_1480_falls_through() {
            let platform_v3 = PlatformVersion::get(3).unwrap();
            let epoch_info = epoch_change_to(100);

            let result =
                consensus_params_update_v1(Network::Testnet, platform_v3, platform_v3, &epoch_info);
            assert!(result.is_none());
        }

        #[test]
        fn regtest_skips_emergency_update() {
            let platform_v3 = PlatformVersion::get(3).unwrap();
            let epoch_info = epoch_change_to(3);

            let result =
                consensus_params_update_v1(Network::Regtest, platform_v3, platform_v3, &epoch_info);
            assert!(result.is_none());
        }

        #[test]
        fn same_consensus_and_protocol_version_returns_none() {
            // v1 differs from v0 here: both consensus version AND protocol version
            // must be the same to return None
            let platform_v3 = PlatformVersion::get(3).unwrap();
            let epoch_info = mid_epoch(10);

            let result =
                consensus_params_update_v1(Network::Regtest, platform_v3, platform_v3, &epoch_info);
            assert!(result.is_none());
        }

        #[test]
        fn different_consensus_version_returns_update() {
            // v2 has tenderdash_consensus_version=0, v3 has tenderdash_consensus_version=1
            let platform_v2 = PlatformVersion::get(2).unwrap();
            let platform_v3 = PlatformVersion::get(3).unwrap();
            let epoch_info = mid_epoch(10);

            let result =
                consensus_params_update_v1(Network::Regtest, platform_v2, platform_v3, &epoch_info);

            let params = result.expect("should return Some when consensus versions differ");
            let version = params.version.unwrap();
            assert_eq!(version.app_version, platform_v3.protocol_version as u64);
            assert_eq!(
                version.consensus_version,
                platform_v3.consensus.tenderdash_consensus_version as i32
            );
        }

        #[test]
        fn different_protocol_version_same_consensus_version_returns_update() {
            // This is the KEY difference between v0 and v1:
            // v1 also returns an update when protocol_version changes even if
            // tenderdash_consensus_version stays the same.
            // v3 and v4 both have tenderdash_consensus_version=1 but protocol_versions 3 and 4.
            let platform_v3 = PlatformVersion::get(3).unwrap();
            let platform_v4 = PlatformVersion::get(4).unwrap();
            let epoch_info = mid_epoch(10);

            // Confirm they have the same tenderdash_consensus_version
            assert_eq!(
                platform_v3.consensus.tenderdash_consensus_version,
                platform_v4.consensus.tenderdash_consensus_version
            );
            // But different protocol versions
            assert_ne!(platform_v3.protocol_version, platform_v4.protocol_version);

            let result =
                consensus_params_update_v1(Network::Regtest, platform_v3, platform_v4, &epoch_info);

            let params = result
                .expect("v1 should return Some when protocol versions differ even if consensus version is same");
            let version = params.version.unwrap();
            assert_eq!(version.app_version, platform_v4.protocol_version as u64);
        }

        #[test]
        fn v0_would_return_none_where_v1_returns_some_for_protocol_version_change() {
            // This test demonstrates the behavioral difference between v0 and v1.
            // When only protocol_version changes (not tenderdash_consensus_version),
            // v0 returns None but v1 returns Some.
            let platform_v3 = PlatformVersion::get(3).unwrap();
            let platform_v4 = PlatformVersion::get(4).unwrap();
            let epoch_info = mid_epoch(10);

            let v0_result =
                consensus_params_update_v0(Network::Regtest, platform_v3, platform_v4, &epoch_info);
            let v1_result =
                consensus_params_update_v1(Network::Regtest, platform_v3, platform_v4, &epoch_info);

            assert!(
                v0_result.is_none(),
                "v0 should return None when only protocol version changes"
            );
            assert!(
                v1_result.is_some(),
                "v1 should return Some when protocol version changes"
            );
        }

        #[test]
        fn emergency_update_takes_priority_over_normal_check() {
            let platform_v2 = PlatformVersion::get(2).unwrap();
            let platform_v3 = PlatformVersion::get(3).unwrap();
            let epoch_info = epoch_change_to(3);

            let result =
                consensus_params_update_v1(Network::Mainnet, platform_v2, platform_v3, &epoch_info);

            let params = result.expect("emergency update should fire");
            let version = params.version.unwrap();
            assert_eq!(version.consensus_version, 1);
        }

        #[test]
        fn dash_mid_epoch_3_does_not_trigger_emergency() {
            let platform_v3 = PlatformVersion::get(3).unwrap();
            let epoch_info = mid_epoch(3);

            let result =
                consensus_params_update_v1(Network::Mainnet, platform_v3, platform_v3, &epoch_info);
            assert!(result.is_none());
        }

        #[test]
        fn testnet_mid_epoch_1480_does_not_trigger_emergency() {
            let platform_v3 = PlatformVersion::get(3).unwrap();
            let epoch_info = mid_epoch(1480);

            let result =
                consensus_params_update_v1(Network::Testnet, platform_v3, platform_v3, &epoch_info);
            assert!(result.is_none());
        }
    }

    // -----------------------------------------------------------------------
    // Integration-style tests through the dispatch function
    // -----------------------------------------------------------------------

    mod integration {
        use super::*;

        #[test]
        fn v0_dispatch_dash_emergency_epoch_3() {
            let platform_v1 = PlatformVersion::first();
            let epoch_info = epoch_change_to(3);

            let result =
                consensus_params_update(Network::Mainnet, platform_v1, platform_v1, &epoch_info)
                    .expect("should not error");

            assert!(result.is_some());
            let version = result.unwrap().version.unwrap();
            assert_eq!(version.consensus_version, 1);
        }

        #[test]
        fn v1_dispatch_protocol_version_change_triggers_update() {
            // Use v3 as original and v4 as new (both have consensus_params_update=1)
            // They have same tenderdash_consensus_version but different protocol_version
            let platform_v3 = PlatformVersion::get(3).unwrap();
            let platform_v4 = PlatformVersion::get(4).unwrap();
            let epoch_info = mid_epoch(10);

            let result =
                consensus_params_update(Network::Regtest, platform_v3, platform_v4, &epoch_info)
                    .expect("should not error");

            assert!(
                result.is_some(),
                "v1 dispatch should detect protocol version change"
            );
        }

        #[test]
        fn v0_dispatch_no_change_returns_none() {
            let platform_v1 = PlatformVersion::first();
            let epoch_info = mid_epoch(50);

            let result =
                consensus_params_update(Network::Regtest, platform_v1, platform_v1, &epoch_info)
                    .expect("should not error");

            assert!(result.is_none());
        }

        #[test]
        fn v1_dispatch_no_change_returns_none() {
            let platform_v3 = PlatformVersion::get(3).unwrap();
            let epoch_info = mid_epoch(50);

            let result =
                consensus_params_update(Network::Regtest, platform_v3, platform_v3, &epoch_info)
                    .expect("should not error");

            assert!(result.is_none());
        }

        #[test]
        fn v0_dispatch_same_version_returns_none() {
            let platform_v1 = PlatformVersion::first();
            let epoch_info = mid_epoch(10);

            let result =
                consensus_params_update(Network::Devnet, platform_v1, platform_v1, &epoch_info)
                    .expect("should not error");
            assert!(result.is_none());
        }
    }
}

#[cfg(test)]
mod evidence_policy_tests {
    use super::*;
    use crate::platform_types::epoch_info::v0::EpochInfoV0;
    use dpp::version::consensus_versions::TENDERDASH_CONSENSUS_VERSION_WITH_BLOCK_SEEDS;
    use dpp::version::PLATFORM_VERSIONS;
    use prost::Message;

    fn epoch_info(is_epoch_change: bool, current_epoch_index: u16) -> EpochInfo {
        EpochInfo::V0(EpochInfoV0 {
            current_epoch_index,
            previous_epoch_index: current_epoch_index.checked_sub(1),
            is_epoch_change,
        })
    }

    /// Protocol version 15 installs the zero evidence byte budget: an upgrade into it, or one
    /// that skips from below it to any later version, carries the full policy.
    #[test]
    fn should_install_zero_evidence_bytes_on_activation_and_skipped_upgrades() {
        let latest = PlatformVersion::latest();
        for target in [PlatformVersion::get(15).unwrap(), latest] {
            for original in 1..15 {
                for network in [
                    Network::Mainnet,
                    Network::Testnet,
                    Network::Regtest,
                    Network::Devnet,
                ] {
                    let response = consensus_params_update(
                        network,
                        PlatformVersion::get(original).unwrap(),
                        target,
                        &epoch_info(true, 20),
                    )
                    .unwrap()
                    .expect("activation update");
                    let evidence = response
                        .evidence
                        .expect("explicit evidence policy on activation");
                    assert_eq!(evidence.max_bytes, 0);
                    assert_eq!(evidence.max_age_num_blocks, 100_000);
                    let duration = evidence.max_age_duration.expect("positive evidence age");
                    assert_eq!((duration.seconds, duration.nanos), (172_800, 0));
                    let version = response.version.unwrap();
                    assert_eq!(version.app_version, target.protocol_version as u64);
                    assert_eq!(
                        version.consensus_version,
                        target.consensus.tenderdash_consensus_version as i32
                    );
                }
            }
        }
    }

    /// Protocol version 16 keeps protocol version 15's evidence policy and Tenderdash
    /// consensus version: the direct upgrade moves the app version alone.
    #[test]
    fn should_move_only_the_app_version_from_protocol_version_15_to_16() {
        let v15 = PlatformVersion::get(15).unwrap();
        let v16 = PlatformVersion::get(16).unwrap();
        for network in [
            Network::Mainnet,
            Network::Testnet,
            Network::Regtest,
            Network::Devnet,
        ] {
            let response = consensus_params_update(network, v15, v16, &epoch_info(true, 20))
                .unwrap()
                .expect("upgrade update");
            assert!(response.evidence.is_none(), "{network:?}: {response:?}");
            let version = response.version.expect("version update");
            assert_eq!(version.app_version, 16);
            assert_eq!(version.consensus_version, 2);
        }
    }

    #[test]
    fn should_activate_tenderdash_consensus_version_2_with_protocol_version_15() {
        let v14 = PlatformVersion::get(14).unwrap();
        let v15 = PlatformVersion::get(15).unwrap();
        assert_eq!(v14.consensus.tenderdash_consensus_version, 1);
        assert_eq!(v15.consensus.tenderdash_consensus_version, 2);
        for network in [
            Network::Mainnet,
            Network::Testnet,
            Network::Regtest,
            Network::Devnet,
        ] {
            for is_epoch_change in [false, true] {
                let version =
                    consensus_params_update(network, v14, v15, &epoch_info(is_epoch_change, 20))
                        .unwrap()
                        .expect("activation update")
                        .version
                        .expect("version params on activation");
                assert_eq!(version.app_version, 15);
                assert_eq!(version.consensus_version, 2);
            }
        }
    }

    /// The block activating protocol version 17 has Tenderdash carry seeds from the next height
    /// on, which that block still does not.
    #[test]
    fn should_activate_block_seeds_with_protocol_version_17() {
        let v16 = PlatformVersion::get(16).unwrap();
        let v17 = PlatformVersion::get(17).unwrap();
        assert!(
            v16.consensus.tenderdash_consensus_version
                < TENDERDASH_CONSENSUS_VERSION_WITH_BLOCK_SEEDS
        );
        for network in [
            Network::Mainnet,
            Network::Testnet,
            Network::Regtest,
            Network::Devnet,
        ] {
            let response = consensus_params_update(network, v16, v17, &epoch_info(true, 20))
                .unwrap()
                .expect("activation update");
            assert!(response.evidence.is_none(), "{network:?}: {response:?}");
            let version = response.version.expect("version update");
            assert_eq!(version.app_version, 17);
            assert_eq!(
                version.consensus_version,
                i32::from(TENDERDASH_CONSENSUS_VERSION_WITH_BLOCK_SEEDS)
            );
        }
    }

    #[test]
    fn should_preserve_historical_consensus_responses() {
        for new in 1..=14 {
            let new_version = PlatformVersion::get(new).unwrap();
            assert!(consensus_params_update(
                Network::Regtest,
                new_version,
                new_version,
                &epoch_info(false, 20)
            )
            .unwrap()
            .is_none());
            let response = consensus_params_update(
                Network::Regtest,
                PlatformVersion::first(),
                new_version,
                &epoch_info(true, 20),
            )
            .unwrap();
            if new <= 2 {
                assert!(response.is_none());
            } else {
                let params = response.expect("historical app version update");
                assert!(params.evidence.is_none());
                let version = params.version.unwrap();
                assert_eq!(version.app_version, new as u64);
                assert_eq!(version.consensus_version, 1);
                assert!(
                    params.block.is_none()
                        && params.validator.is_none()
                        && params.synchrony.is_none()
                        && params.timeout.is_none()
                        && params.abci.is_none()
                );
            }
        }
    }

    /// Tenderdash refuses consensus parameters that break the evidence rules of its
    /// `ValidateConsensusParams` (`types/params.go`): ages in blocks and in time above zero and
    /// a byte budget that is not negative. A refused update fails the activation block on every
    /// node, and again after each restart, so the chain halts. The age in time must also fit the
    /// Go `time.Duration` Tenderdash decodes it into.
    #[test]
    fn should_have_an_evidence_policy_tenderdash_accepts_in_every_platform_version() {
        assert!(
            PLATFORM_VERSIONS
                .iter()
                .any(|platform_version| platform_version.consensus.evidence.is_some()),
            "some protocol version sets an evidence policy"
        );
        for platform_version in PLATFORM_VERSIONS {
            let Some(evidence) = platform_version.consensus.evidence else {
                continue;
            };
            let case = format!(
                "protocol version {}: {evidence:?}",
                platform_version.protocol_version
            );
            assert!(evidence.max_age_num_blocks > 0, "{case}");
            assert!(evidence.max_age_duration_seconds > 0, "{case}");
            assert!(
                evidence.max_age_duration_seconds <= i64::MAX / 1_000_000_000,
                "{case}: the age in time overflows a Go time.Duration"
            );
            assert!(evidence.max_bytes >= 0, "{case}");
        }
    }

    #[test]
    fn should_not_repeat_evidence_update_after_activation() {
        let latest = PlatformVersion::latest();
        for is_epoch_change in [false, true] {
            assert!(consensus_params_update(
                Network::Regtest,
                latest,
                latest,
                &epoch_info(is_epoch_change, 20)
            )
            .unwrap()
            .is_none());
        }
    }

    #[test]
    fn should_encode_present_zero_evidence_submessage() {
        let response = consensus_params_update(
            Network::Regtest,
            PlatformVersion::get(14).unwrap(),
            PlatformVersion::latest(),
            &epoch_info(true, 20),
        )
        .unwrap()
        .unwrap();
        let decoded = ConsensusParams::decode(response.encode_to_vec().as_slice()).unwrap();
        assert_eq!(decoded, response);
        assert_eq!(
            decoded
                .evidence
                .expect("zero is an explicit update")
                .max_bytes,
            0
        );
    }

    #[test]
    fn should_include_evidence_policy_alongside_emergency_version_updates() {
        for (network, epoch) in [(Network::Mainnet, 3), (Network::Testnet, 1480)] {
            let params = consensus_params_update(
                network,
                PlatformVersion::get(14).unwrap(),
                PlatformVersion::latest(),
                &epoch_info(true, epoch),
            )
            .unwrap()
            .unwrap();
            assert_eq!(
                params
                    .evidence
                    .expect("emergency must not omit evidence policy")
                    .max_bytes,
                0
            );
            assert_eq!(
                params.version.unwrap().consensus_version,
                PlatformVersion::latest()
                    .consensus
                    .tenderdash_consensus_version as i32,
                "an emergency update must not lower the consensus version"
            );
            let params = consensus_params_update(
                network,
                PlatformVersion::latest(),
                PlatformVersion::latest(),
                &epoch_info(true, epoch),
            )
            .unwrap()
            .unwrap();
            assert!(params.evidence.is_none());
            assert_eq!(
                params.version.unwrap().consensus_version,
                PlatformVersion::latest()
                    .consensus
                    .tenderdash_consensus_version as i32
            );
        }
    }

    #[test]
    fn should_compare_the_complete_evidence_policy_without_repeating_unchanged_policy() {
        let latest = PlatformVersion::latest();
        let mut original = latest.clone();
        original
            .consensus
            .evidence
            .as_mut()
            .unwrap()
            .max_age_num_blocks += 1;
        let params =
            consensus_params_update(Network::Regtest, &original, latest, &epoch_info(false, 20))
                .unwrap()
                .expect("age policy change needs update");
        assert_eq!(params.evidence.unwrap().max_age_num_blocks, 100_000);

        original = latest.clone();
        original.protocol_version -= 1;
        let params =
            consensus_params_update(Network::Regtest, &original, latest, &epoch_info(true, 20))
                .unwrap()
                .expect("version change needs update");
        assert!(
            params.evidence.is_none(),
            "unchanged policy must not be repeated"
        );
    }
}
