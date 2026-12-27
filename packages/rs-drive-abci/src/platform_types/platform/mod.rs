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
use drive::drive::Drive;
use std::fmt::{Debug, Formatter};

use crate::platform_types::check_tx_proof_verifier::CheckTxProofVerifier;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::platform_types::quorum_key_share_cache::QuorumKeyShareCache;
use crate::platform_types::snapshot::{
    clear_restore_sentinel, restore_sentinel_exists, wipe_drive_for_restore,
    wipe_marked_database_before_open, RestoreFence,
};
use crate::platform_types::state_transition_execution_proofs::StateTransitionExecutionProofs;
use arc_swap::ArcSwap;
use dpp::prelude::BlockHeight;
use dpp::serialization::PlatformDeserializableFromVersionedStructureTrusted;
use dpp::version::ProtocolVersion;
use dpp::version::INITIAL_PROTOCOL_VERSION;
use dpp::version::{PlatformVersion, PlatformVersionCurrentVersion};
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
    /// Keeps queries and check tx off the database while a state sync restore replaces it
    pub restore_fence: RestoreFence,
    /// The height of the snapshot this node's state was restored from by state sync, until
    /// the node finalizes a block of its own; 0 otherwise. The state at that height has no
    /// block signature, so no proof can be made of it.
    pub(crate) restored_snapshot_height: AtomicU64,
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
    /// Drop the in-memory state that was derived from a database before a failed
    /// state-sync restore. The database wipe leaves an empty chain, so retaining the
    /// old state would make the next `info` call compare unrelated roots and panic.
    pub fn reset_state_after_wipe(&self) -> Result<(), Error> {
        let initial = INITIAL_PROTOCOL_VERSION;
        let state = PlatformState::default_with_protocol_versions(initial, initial, &self.config)?;
        self.state.store(Arc::new(state));
        self.committed_block_height_guard
            .store(0, std::sync::atomic::Ordering::Relaxed);
        self.restored_snapshot_height
            .store(0, std::sync::atomic::Ordering::Relaxed);
        self.checkpoint_platform_states
            .store(Arc::new(BTreeMap::new()));
        Ok(())
    }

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

        // Checkpoints are created under the operator-configured `CHECKPOINTS_PATH`
        // (defaulting to `<db_path>/checkpoints`); startup MUST read them back from the
        // same place, or a node with a custom path comes up with an empty registry:
        // it would stop advertising the snapshots it retained and could never prune the
        // directories it wrote.
        let checkpoints_path = config
            .abci
            .state_sync
            .resolved_checkpoints_path(&config.db_path);

        // An unfinished state sync restore is recovered before Drive reads any state from
        // the database: a restore interrupted during its wipe can leave a stored protocol
        // version over trees that are gone, and `Drive::open` would fail on it every time.
        wipe_marked_database_before_open(&config.db_path).map_err(Error::Drive)?;

        // The epoch length is the execution config's; Drive counts the epochs a document with a
        // time to live lives by it, so it gets the same value rather than a setting of its own.
        let mut drive_config = config.drive.clone();
        drive_config.epoch_time_length_s = config.execution.epoch_time_length_s;
        let (drive, current_platform_version) = Drive::open_with_checkpoints_path(
            &config.db_path,
            Some(drive_config),
            &checkpoints_path,
        )
        .map_err(Error::Drive)?;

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

        // A state sync restore that never finished leaves grovedb holding state the
        // platform state knows nothing about. That is not recoverable by restarting —
        // the `info` handler panics on the mismatch, so the node would crash-loop — and it
        // cannot be told apart from corruption without a marker. `offer_snapshot` writes
        // one before it wipes; if it is still here, the restore did not finish.
        //
        // Recovery is to become an empty node: wipe, drop the caches derived from what was
        // wiped, and come up as if freshly installed, so Tenderdash can offer another
        // snapshot or fall back to block sync. Clearing the marker afterwards is safe
        // precisely because an empty database with no saved state is self-consistent.
        let current_platform_version = if restore_sentinel_exists(&config.db_path) {
            tracing::warn!(
                db_path = ?config.db_path,
                "[state_sync] an unfinished state sync restore was found on startup; wiping \
                 and coming up empty so the node can sync again",
            );

            wipe_drive_for_restore(&drive).map_err(Error::Drive)?;
            drive
                .grove
                .flush()
                .map_err(|error| Error::Drive(error.into()))?;
            clear_restore_sentinel(&config.db_path).map_err(|e| {
                Error::Drive(drive::error::Error::IOErrorWithInfoString(
                    e.into(),
                    "trying to clear the state sync restore sentinel".to_owned(),
                ))
            })?;

            // The wipe removed the stored protocol version along with everything else, so
            // the saved-state branch below must not be taken.
            None
        } else {
            current_platform_version
        };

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
            for &block_height in checkpoints.keys() {
                let checkpoint_state_path = checkpoints_path
                    .join(block_height.to_string())
                    .join("platform_state.bin");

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
        // A node restored by state sync and restarted before it finalized a block: the
        // restore leaves the block id hash and the signature zero, which no finalized
        // block has.
        let restored_snapshot_height = if height > 0
            && platform_state.last_committed_block_signature() == [0u8; 96]
            && platform_state.last_committed_block_id_hash() == [0u8; 32]
        {
            height
        } else {
            0
        };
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
            restore_fence: RestoreFence::default(),
            restored_snapshot_height: AtomicU64::from(restored_snapshot_height),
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
        // A node without saved state was not restored from a snapshot.
        let restored_snapshot_height = 0;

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
            restore_fence: RestoreFence::default(),
            restored_snapshot_height: AtomicU64::from(restored_snapshot_height),
        })
    }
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

    #[test]
    fn committed_block_height_guard_initialized_to_zero_on_fresh_db() {
        let tp = TestPlatformBuilder::new().build_with_mock_rpc();
        use std::sync::atomic::Ordering;
        assert_eq!(tp.committed_block_height_guard.load(Ordering::Relaxed), 0);
    }
}
