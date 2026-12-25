mod checkpoint_attempt;
mod consensus_params;
#[cfg(any(feature = "mocks", test))]
mod mock;

pub(crate) use self::consensus_params::{
    validate_activation_params, validate_consensus_params_record,
};

use crate::config::PlatformConfig;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::rpc::core::{CoreRPCLike, DefaultCoreRPC};
use drive::drive::{CheckpointInfo, Drive};
use std::fmt::{Debug, Formatter};

use crate::platform_types::check_tx_proof_verifier::CheckTxProofVerifier;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::platform_types::quorum_key_share_cache::QuorumKeyShareCache;
use crate::platform_types::state_transition_execution_proofs::StateTransitionExecutionProofs;
use arc_swap::ArcSwap;
use dpp::prelude::BlockHeight;
use dpp::serialization::PlatformDeserializableFromVersionedStructureTrusted;
use dpp::version::ProtocolVersion;
use dpp::version::INITIAL_PROTOCOL_VERSION;
use dpp::version::{PlatformVersion, PlatformVersionCurrentVersion, PLATFORM_VERSIONS};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

// @append_only
/// Platform is not versioned as it holds the main logic, we could not switch from one structure
/// configuration of the Platform struct to another without a software upgrade
pub struct Platform<C> {
    /// Drive
    pub drive: Drive,
    /// State
    // We use ArcSwap that provide very fast and consistent reads
    // and atomic write (swap). This is important as we want read state
    // for query and check tx and we don't want to block affect the
    // state update on finalize block, and vise versa.
    pub state: ArcSwap<PlatformState>,
    /// Platform states corresponding to each checkpoint, keyed by block height.
    /// This allows queries against checkpoints to return the correct platform state.
    pub checkpoint_platform_states: ArcSwap<BTreeMap<BlockHeight, Arc<PlatformState>>>,
    /// block height guard
    pub committed_block_height_guard: AtomicU64,
    /// Block time of the last GroveDB checkpoint attempt, successful or not; 0 before
    /// the first attempt.
    ///
    /// Every node checkpoints at the first block after a checkpoint interval boundary,
    /// so a failed attempt is skipped for the rest of its interval instead of being
    /// retried at a later block, which would give this node a checkpoint height the
    /// rest of the network does not have. `should_checkpoint` reads it, every attempt
    /// records it, and it is persisted beside the checkpoints so a restart keeps it.
    pub last_checkpoint_attempt_block_time_ms: AtomicU64,
    /// Configuration
    pub config: PlatformConfig,
    /// Core RPC Client
    pub core_rpc: C,
    /// CheckTx-only proof-verification admission control
    pub(crate) check_tx_proof_verifier: CheckTxProofVerifier,
    /// The state transitions this node was asked to prove the state before and after, and
    /// the proofs it has made of them
    pub(crate) state_transition_execution_proofs: StateTransitionExecutionProofs,
    /// Validator quorum member key shares Core has given, sent to Tenderdash for sets Drive
    /// first saw without them
    pub(crate) quorum_key_shares: QuorumKeyShareCache,
}

// @append_only
/// Platform Ref
pub struct PlatformRef<'a, C> {
    /// Drive
    pub drive: &'a Drive,
    /// State
    pub state: &'a PlatformState,
    /// Configuration
    pub config: &'a PlatformConfig,
    /// Core RPC Client
    pub core_rpc: &'a C,
}

// @append_only
/// Platform State Ref
pub struct PlatformStateRef<'a> {
    /// Drive
    pub drive: &'a Drive,
    /// State
    pub state: &'a PlatformState,
    /// Configuration
    pub config: &'a PlatformConfig,
}

impl Debug for PlatformStateRef<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("platform_state_ref")
            .field("state", self.state)
            .field("config", self.config)
            .finish()
    }
}

impl<'a, C> From<&PlatformRef<'a, C>> for PlatformStateRef<'a> {
    fn from(value: &PlatformRef<'a, C>) -> Self {
        let PlatformRef {
            drive,
            state,
            config,
            ..
        } = value;

        PlatformStateRef {
            drive,
            state,
            config,
        }
    }
}

impl<C> Debug for Platform<C> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Platform").finish()
    }
}

impl Platform<DefaultCoreRPC> {
    /// Open Platform with Drive and block execution context and default core rpc.
    pub fn open<P: AsRef<Path>>(
        path: P,
        config: Option<PlatformConfig>,
    ) -> Result<Platform<DefaultCoreRPC>, Error> {
        let config = config.unwrap_or(PlatformConfig::default_testnet());
        let core_rpc = DefaultCoreRPC::open(
            config.core.consensus_rpc.url().as_str(),
            config.core.consensus_rpc.username.clone(),
            config.core.consensus_rpc.password.clone(),
        )
        .map_err(|_e| {
            Error::Execution(ExecutionError::CorruptedCodeExecution(
                "Could not setup Dash Core RPC client",
            ))
        })?;
        Self::open_with_client(path, Some(config), core_rpc, None)
    }
}

impl<C> Platform<C> {
    /// Open Platform with Drive and block execution context.
    pub fn open_with_client<P: AsRef<Path>>(
        path: P,
        config: Option<PlatformConfig>,
        core_rpc: C,
        initial_protocol_version: Option<ProtocolVersion>,
    ) -> Result<Platform<C>, Error>
    where
        C: CoreRPCLike,
    {
        let config = match config {
            Some(config) => config,
            None => {
                // When using default config, set db_path to the provided path
                let mut config = PlatformConfig::default_testnet();
                config.db_path = path.as_ref().to_path_buf();
                config
            }
        };

        // The epoch length is the execution config's; Drive counts the epochs a document with a
        // time to live lives by it, so it gets the same value rather than a setting of its own.
        let mut drive_config = config.drive.clone();
        drive_config.epoch_time_length_s = config.execution.epoch_time_length_s;
        // On LigninDB every open database has a cache of its own, and Drive sizes them inside
        // one memory budget: for the checkpoints a node keeps, and for the one that is open
        // beside them while the oldest is replaced.
        drive_config.open_checkpoints = PLATFORM_VERSIONS
            .iter()
            .map(|version| version.drive_abci.checkpoints.num_checkpoints)
            .max()
            .unwrap_or_default()
            .saturating_add(1);
        let (drive, current_platform_version) =
            Drive::open(&config.db_path, Some(drive_config)).map_err(Error::Drive)?;

        // Finish any TTL bucket-drop reclamation a crash interrupted
        // (grovedb#848 / PR #849): committed redo records survive restarts,
        // and draining them is idempotent and outside consensus. A no-op
        // when no records exist; a failure leaves the records for the
        // per-block flush to retry.
        if let Some(platform_version) = current_platform_version {
            match drive
                .grove
                .flush_pending_prefix_drops(&platform_version.drive.grove_version)
            {
                Ok(report) => {
                    if report.unresolved_records > 0 {
                        tracing::warn!(
                            unresolved_records = report.unresolved_records,
                            first_unresolved_error = report.first_unresolved_error.as_deref(),
                            "pending prefix drops left unresolved at startup; records persist \
                             and will be retried after the next block"
                        );
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        ?error,
                        "failed to flush pending prefix drops at startup; records persist and \
                         will be retried after the next block"
                    );
                }
            }
        }

        if let Some(platform_version) = current_platform_version {
            let Some(execution_state) =
                Platform::<C>::fetch_platform_state(&drive, None, platform_version)?
            else {
                return Err(Error::Execution(ExecutionError::CorruptedCachedState(
                    "execution state should be stored as well as protocol version".to_string(),
                )));
            };

            // Load checkpoint platform states from disk
            let mut checkpoint_platform_states = BTreeMap::new();
            let checkpoints = drive.checkpoints.load();
            for (&block_height, loaded) in checkpoints.iter() {
                // The state saved with a checkpoint is in the directory it was loaded
                // from, however that directory spells its height.
                let checkpoint_state_path = loaded.checkpoint.path().join("platform_state.bin");

                if checkpoint_state_path.exists() {
                    match std::fs::read(&checkpoint_state_path) {
                        Ok(state_bytes) => {
                            match PlatformState::versioned_deserialize_trusted(
                                &state_bytes,
                                platform_version,
                            ) {
                                Ok(state) => {
                                    checkpoint_platform_states
                                        .insert(block_height, Arc::new(state));
                                }
                                Err(e) => {
                                    tracing::warn!(
                                        "Failed to deserialize checkpoint platform state at height {}: {:?}",
                                        block_height,
                                        e
                                    );
                                }
                            }
                        }
                        Err(e) => {
                            tracing::warn!(
                                "Failed to read checkpoint platform state file at {:?}: {:?}",
                                checkpoint_state_path,
                                e
                            );
                        }
                    }
                }
            }

            // A loaded checkpoint is timed by its block, as one that this run makes is,
            // where the state saved with it was read above and names a block. The scan
            // times it by the modification time of its directory, which is no record of
            // the block.
            let timed_by_block: BTreeMap<_, _> = checkpoints
                .iter()
                .map(|(height, loaded)| {
                    let timestamp_ms = time_of_a_loaded_checkpoint(
                        checkpoint_platform_states.get(height).map(Arc::as_ref),
                        loaded.timestamp_ms,
                    );
                    let timed = CheckpointInfo::new(timestamp_ms, Arc::clone(&loaded.checkpoint));
                    (*height, timed)
                })
                .collect();
            drive.checkpoints.store(Arc::new(timed_by_block));

            return Platform::open_with_client_saved_state::<P>(
                drive,
                core_rpc,
                config,
                execution_state,
                checkpoint_platform_states,
            );
        }

        Platform::open_with_client_no_saved_state::<P>(
            drive,
            core_rpc,
            config,
            initial_protocol_version.unwrap_or(INITIAL_PROTOCOL_VERSION),
            initial_protocol_version.unwrap_or(INITIAL_PROTOCOL_VERSION),
        )
    }

    /// Open Platform with Drive and block execution context from saved state.
    pub fn open_with_client_saved_state<P: AsRef<Path>>(
        drive: Drive,
        core_rpc: C,
        config: PlatformConfig,
        platform_state: PlatformState,
        checkpoint_platform_states: BTreeMap<BlockHeight, Arc<PlatformState>>,
    ) -> Result<Platform<C>, Error>
    where
        C: CoreRPCLike,
    {
        let height = platform_state.last_committed_block_height();
        let platform_version =
            PlatformVersion::get(platform_state.current_protocol_version_in_consensus())
                .map_err(Error::from)?;

        PlatformVersion::set_current(platform_version);

        let last_checkpoint_attempt =
            checkpoint_attempt::load_last_checkpoint_attempt(&config.db_path);

        let platform: Platform<C> = Platform {
            drive,
            checkpoint_platform_states: ArcSwap::from_pointee(checkpoint_platform_states),
            state: ArcSwap::new(Arc::new(platform_state)),
            committed_block_height_guard: AtomicU64::from(height),
            last_checkpoint_attempt_block_time_ms: AtomicU64::new(last_checkpoint_attempt),
            config,
            core_rpc,
            check_tx_proof_verifier: CheckTxProofVerifier::default(),
            state_transition_execution_proofs: StateTransitionExecutionProofs::new(height),
            quorum_key_shares: QuorumKeyShareCache::default(),
        };

        Ok(platform)
    }

    /// Open Platform with Drive and block execution context without saved state.
    pub fn open_with_client_no_saved_state<P: AsRef<Path>>(
        drive: Drive,
        core_rpc: C,
        config: PlatformConfig,
        current_protocol_version_in_consensus: u32,
        next_epoch_protocol_version: u32,
    ) -> Result<Platform<C>, Error>
    where
        C: CoreRPCLike,
    {
        let platform_state = PlatformState::default_with_protocol_versions(
            current_protocol_version_in_consensus,
            next_epoch_protocol_version,
            &config,
        )?;

        let height = platform_state.last_committed_block_height();

        PlatformVersion::set_current(PlatformVersion::get(current_protocol_version_in_consensus)?);

        let last_checkpoint_attempt =
            checkpoint_attempt::load_last_checkpoint_attempt(&config.db_path);

        Ok(Platform {
            drive,
            checkpoint_platform_states: ArcSwap::from_pointee(BTreeMap::new()),
            state: ArcSwap::new(Arc::new(platform_state)),
            committed_block_height_guard: AtomicU64::from(height),
            last_checkpoint_attempt_block_time_ms: AtomicU64::new(last_checkpoint_attempt),
            config,
            core_rpc,
            check_tx_proof_verifier: CheckTxProofVerifier::default(),
            state_transition_execution_proofs: StateTransitionExecutionProofs::new(height),
            quorum_key_shares: QuorumKeyShareCache::default(),
        })
    }
}

/// The time of a checkpoint that a start loaded: its block's, where the state saved with it
/// was read and names a block, and else the time the scan gave it, which is the
/// modification time of its directory, or 0 where the scan could read none.
fn time_of_a_loaded_checkpoint(saved_state: Option<&PlatformState>, scanned_time_ms: u64) -> u64 {
    saved_state
        .and_then(|state| state.last_committed_block_time_ms())
        .unwrap_or(scanned_time_ms)
}

impl<C> Drop for Platform<C> {
    fn drop(&mut self) {
        tracing::trace!("platform is shutting down");

        if let Err(error) = self.drive.grove.flush() {
            tracing::error!(?error, "grovedb flush failed");
        }
        tracing::debug!("platform shutdown complete");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test::helpers::setup::TestPlatformBuilder;

    #[test]
    fn debug_platform_state_ref_contains_state_and_config() {
        let platform = TestPlatformBuilder::new().build_with_mock_rpc();
        let state = platform.state.load();
        let psr = PlatformStateRef {
            drive: &platform.drive,
            state: &state,
            config: &platform.config,
        };
        let s = format!("{:?}", psr);
        assert!(s.contains("state"));
        assert!(s.contains("config"));
    }

    #[test]
    fn debug_platform_is_minimal() {
        let platform = TestPlatformBuilder::new().build_with_mock_rpc();
        let s = format!("{:?}", platform.platform);
        // The Debug impl intentionally outputs just "Platform"
        assert_eq!(s, "Platform");
    }

    #[test]
    fn platform_state_ref_from_platform_ref_forwards_fields() {
        let platform = TestPlatformBuilder::new().build_with_mock_rpc();
        let state = platform.state.load();
        let pref = PlatformRef {
            drive: &platform.drive,
            state: &state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };
        let psr: PlatformStateRef = (&pref).into();
        // Both references should point at the same config and state
        assert!(std::ptr::eq(psr.config, pref.config));
        assert!(std::ptr::eq(psr.state, pref.state));
        assert!(std::ptr::eq(psr.drive, pref.drive));
    }

    #[test]
    fn open_with_latest_protocol_version_succeeds() {
        let tp = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc();
        // Protocol version set correctly
        let state = tp.state.load();
        assert_eq!(
            state.current_protocol_version_in_consensus(),
            PlatformVersion::latest().protocol_version
        );
        // No checkpoint states on fresh DB
        assert!(tp.checkpoint_platform_states.load().is_empty());
    }

    #[test]
    fn open_with_initial_protocol_version_first_succeeds() {
        let first = PlatformVersion::first().protocol_version;
        let tp = TestPlatformBuilder::new()
            .with_initial_protocol_version(first)
            .build_with_mock_rpc();
        let state = tp.state.load();
        assert_eq!(state.current_protocol_version_in_consensus(), first);
    }

    /// A checkpoint that a start loaded has its block's time where the state saved with it
    /// names a block, and exactly the time the scan gave it where the state names none or
    /// no state was read.
    #[test]
    fn a_loaded_checkpoint_has_its_blocks_time_and_else_the_time_the_scan_gave_it() {
        use dpp::block::block_info::BlockInfo;
        use dpp::block::extended_block_info::v0::ExtendedBlockInfoV0;
        use dpp::block::extended_block_info::ExtendedBlockInfo;

        let block_time = 1_700_000_000_123;
        let latest = PlatformVersion::latest().protocol_version;
        let no_block = PlatformState::default_with_protocol_versions(
            latest,
            latest,
            &PlatformConfig::default_testnet(),
        )
        .expect("a state with no block");
        let mut at_a_block = no_block.clone();
        at_a_block.set_last_committed_block_info(Some(ExtendedBlockInfo::V0(
            ExtendedBlockInfoV0 {
                basic_info: BlockInfo {
                    time_ms: block_time,
                    height: 7,
                    core_height: 100,
                    epoch: Default::default(),
                },
                app_hash: [0; 32],
                quorum_hash: [0; 32],
                block_id_hash: [0; 32],
                proposer_pro_tx_hash: [0; 32],
                signature: [0; 96],
                round: 0,
            },
        )));

        for scanned_time in [0, 946_684_800_000, block_time + 1, u64::MAX] {
            assert_eq!(
                time_of_a_loaded_checkpoint(Some(&at_a_block), scanned_time),
                block_time
            );
            assert_eq!(
                time_of_a_loaded_checkpoint(Some(&no_block), scanned_time),
                scanned_time
            );
            assert_eq!(
                time_of_a_loaded_checkpoint(None, scanned_time),
                scanned_time
            );
        }
    }

    #[test]
    fn committed_block_height_guard_initialized_to_zero_on_fresh_db() {
        let tp = TestPlatformBuilder::new().build_with_mock_rpc();
        use std::sync::atomic::Ordering;
        assert_eq!(tp.committed_block_height_guard.load(Ordering::Relaxed), 0);
    }
}
