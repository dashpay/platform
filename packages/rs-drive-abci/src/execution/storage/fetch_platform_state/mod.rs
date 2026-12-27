//! Fetches execution state from grovedb storage

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::EmergencySwitch;
use drive::drive::Drive;
use drive::query::TransactionArg;

mod v0;
mod v1;

impl<C> Platform<C> {
    /// Fetches execution state from grovedb storage
    pub fn fetch_platform_state(
        drive: &Drive,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<PlatformState>, Error> {
        let maybe_state = match platform_version
            .drive_abci
            .methods
            .platform_state_storage
            .fetch_platform_state
        {
            0 => Platform::<C>::fetch_platform_state_v0(drive, transaction, platform_version),
            1 => Platform::<C>::fetch_platform_state_v1(drive, transaction, platform_version),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "fetch_platform_state".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }?;
        maybe_state
            .map(|mut state| {
                Self::load_emergency_switch_statuses(drive, &mut state, transaction)?;
                Ok(state)
            })
            .transpose()
    }

    /// Reads where each emergency switch stands from Drive into a state that was just
    /// loaded: the statuses are not part of the saved record, whatever its structure. Nothing
    /// is read at a protocol version of the state at which no switch exists.
    pub(crate) fn load_emergency_switch_statuses(
        drive: &Drive,
        state: &mut PlatformState,
        transaction: TransactionArg,
    ) -> Result<(), Error> {
        let state_platform_version = state.current_platform_version()?;
        if EmergencySwitch::existing(state_platform_version)?.is_empty() {
            return Ok(());
        }
        let statuses = drive
            .fetch_emergency_switch_statuses(transaction, state_platform_version)
            .map_err(Error::Drive)?;
        state.set_emergency_switch_statuses(statuses);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::error::Error;
    use crate::platform_types::platform::Platform;
    use crate::platform_types::platform_state::platform_state_for_saving::PlatformStateForSaving;
    use crate::platform_types::platform_state::PlatformStateV0Methods;
    use crate::platform_types::signature_verification_quorum_set::SignatureVerificationQuorumSetV0Methods;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::fixture::platform_state::{
        PLATFORM_STATE_V3_TESTNET, PLATFORM_STATE_V3_TESTNET_SUPPORTED, PLATFORM_STATE_V8_DEVNET,
        PLATFORM_STATE_V8_DEVNET_SUPPORTED,
    };
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::dashcore_rpc::json::QuorumType;
    use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
    use dpp::version::PlatformVersion;
    use dpp::ProtocolError;
    use std::ops::Deref;

    /// A saved quorum config: its type, active signers, rotation and window
    type SavedQuorumConfig = (QuorumType, u16, bool, u32);

    /// A testnet and a devnet state in the supported saved format, each with the chain lock
    /// quorum config it was saved with
    fn fixtures() -> [(&'static str, SavedQuorumConfig); 2] {
        [
            (
                PLATFORM_STATE_V3_TESTNET_SUPPORTED.deref(),
                (QuorumType::Llmq50_60, 24, false, 24),
            ),
            (
                PLATFORM_STATE_V8_DEVNET_SUPPORTED.deref(),
                (QuorumType::LlmqDevnet, 4, false, 24),
            ),
        ]
    }

    #[test]
    fn should_refuse_to_restore_saved_state_in_a_retired_legacy_bls_format() {
        let platform = TestPlatformBuilder::new().build_with_mock_rpc();

        // Protocol version 13 reads the saved state with fetch_platform_state v0, 14 with v1
        for platform_version in [PlatformVersion::get(13).unwrap(), PlatformVersion::latest()] {
            for fixture in [
                PLATFORM_STATE_V3_TESTNET.deref(),
                PLATFORM_STATE_V8_DEVNET.deref(),
            ] {
                let transaction = platform.drive.grove.start_transaction();
                platform
                    .drive
                    .store_platform_state_bytes(
                        &hex::decode(fixture).unwrap(),
                        Some(&transaction),
                        platform_version,
                    )
                    .unwrap();
                let result = Platform::<MockCoreRPCLike>::fetch_platform_state(
                    &platform.drive,
                    Some(&transaction),
                    platform_version,
                );
                assert!(
                    matches!(
                        &result,
                        Err(Error::Protocol(ProtocolError::PlatformDeserializationError(message)))
                            if message.contains("Unsupported legacy BLS state format")
                    ),
                    "protocol version {}: got {result:?}",
                    platform_version.protocol_version
                );
            }
        }
    }

    /// The bytes of `fixture` with its chain lock quorum config, saved as `saved`, holding
    /// `active_signers` and `window`, encoded the way a `u16` and a `u32` were
    fn with_chain_lock_quorum_config(
        fixture: &str,
        saved: SavedQuorumConfig,
        active_signers: u16,
        window: u32,
    ) -> Vec<u8> {
        let encode = |config: SavedQuorumConfig| {
            bincode::encode_to_vec(config, PLATFORM_BINCODE_CONFIG).unwrap()
        };
        let saved_bytes = encode(saved);
        let mut bytes = hex::decode(fixture).unwrap();
        let positions: Vec<usize> = bytes
            .windows(saved_bytes.len())
            .enumerate()
            .filter_map(|(position, window)| (window == saved_bytes).then_some(position))
            .collect();
        assert_eq!(
            positions.len(),
            1,
            "the chain lock quorum config is saved once"
        );
        let (quorum_type, _, rotation, _) = saved;
        bytes.splice(
            positions[0]..positions[0] + saved_bytes.len(),
            encode((quorum_type, active_signers, rotation, window)),
        );
        bytes
    }

    #[test]
    fn should_save_historical_platform_states_with_unchanged_bytes() {
        for (fixture, _) in fixtures() {
            let bytes = hex::decode(fixture).unwrap();
            let (saved, read): (PlatformStateForSaving, _) =
                bincode::decode_from_slice(&bytes, PLATFORM_BINCODE_CONFIG).unwrap();
            assert_eq!(read, bytes.len());
            assert_eq!(
                bincode::encode_to_vec(&saved, PLATFORM_BINCODE_CONFIG).unwrap(),
                bytes
            );
        }
    }

    #[test]
    fn should_refuse_to_restore_saved_state_holding_zero_chain_lock_active_signers_or_window() {
        // A restarted node reads its chain lock quorum config from its saved state rather than from
        // its config. Choosing a rotated quorum takes the logarithm of the active signers and chain
        // lock verification divides by the window, so a saved 0 in either must stop the node from
        // loading that state instead of reaching them.
        let platform = TestPlatformBuilder::new().build_with_mock_rpc();
        let restore = |bytes: &[u8], platform_version: &PlatformVersion| {
            let transaction = platform.drive.grove.start_transaction();
            platform
                .drive
                .store_platform_state_bytes(bytes, Some(&transaction), platform_version)
                .unwrap();
            Platform::<MockCoreRPCLike>::fetch_platform_state(
                &platform.drive,
                Some(&transaction),
                platform_version,
            )
        };

        // Protocol version 13 reads the saved state with fetch_platform_state v0, 14 with v1
        for platform_version in [PlatformVersion::get(13).unwrap(), PlatformVersion::latest()] {
            for (fixture, saved) in fixtures() {
                let state = restore(
                    &with_chain_lock_quorum_config(fixture, saved, 1, 1),
                    platform_version,
                )
                .unwrap()
                .unwrap();
                let restored = state.chain_lock_validating_quorums().config();
                assert_eq!(
                    (restored.active_signers.get(), restored.window.get()),
                    (1, 1)
                );

                for (active_signers, window) in [(0, saved.3), (saved.1, 0)] {
                    let result = restore(
                        &with_chain_lock_quorum_config(fixture, saved, active_signers, window),
                        platform_version,
                    );
                    assert!(
                        matches!(
                            &result,
                            Err(Error::Protocol(ProtocolError::PlatformDeserializationError(message)))
                                if message.contains("NonZeroTypeIsZero")
                        ),
                        "protocol version {}, {:?}, active signers {active_signers}, window {window}: got {result:?}",
                        platform_version.protocol_version,
                        saved.0
                    );
                }
            }
        }
    }
}
