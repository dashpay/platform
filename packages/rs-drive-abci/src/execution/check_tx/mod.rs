use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::engine::order_rules::Bill;
use crate::execution::platform_events::state_transition_processing::process_batch::{
    enabled, within_batch_range,
};
use crate::platform_types::platform::{Platform, PlatformRef};

use crate::abci::AbciError;
use crate::execution::validation::state_transition::check_tx_verification::CheckTxExecutionEvent;
use crate::rpc::core::CoreRPCLike;
use dpp::consensus::{basic::UnsupportedFeatureError, ConsensusError};
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::StateTransition;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;

mod priority;
mod v0;
mod v1;

/// A raised cap alone cannot enable atomic execution. Keep out-of-range
/// batches on the ordinary count check, including every shipped generation.
fn inactive_batch_error(
    st: &StateTransition,
    platform_version: &PlatformVersion,
) -> Option<ConsensusError> {
    (!enabled(platform_version) && within_batch_range(st, platform_version)).then(|| {
        UnsupportedFeatureError::new(
            "multi-item batch execution".to_owned(),
            platform_version.protocol_version,
        )
        .into()
    })
}

/// A submitted CheckTx pair, or legacy transaction bytes from a caller without a sidecar.
pub enum CheckTxInput<'a> {
    /// Transaction and the witness supplied by Tenderdash.
    Pair(&'a RawStateTransition),
    /// A transaction with no witness.
    Transaction(&'a [u8]),
}

impl<'a, T: AsRef<[u8]> + ?Sized> From<&'a T> for CheckTxInput<'a> {
    fn from(tx: &'a T) -> Self {
        Self::Transaction(tx.as_ref())
    }
}

impl CheckTxInput<'_> {
    fn transaction(&self) -> &[u8] {
        match self {
            Self::Pair(raw) => &raw.transaction,
            Self::Transaction(bytes) => bytes,
        }
    }
}

// @append_only
#[repr(u8)]
#[derive(Copy, Clone, Debug)]
pub enum CheckTxLevel {
    FirstTimeCheck = 0,
    Recheck = 1,
}

impl TryFrom<u8> for CheckTxLevel {
    type Error = Error;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(CheckTxLevel::FirstTimeCheck),
            1 => Ok(CheckTxLevel::Recheck),
            value => Err(Error::Abci(AbciError::BadRequest(format!(
                "Invalid value for CheckTxLevel {}",
                value
            )))),
        }
    }
}

impl TryFrom<i32> for CheckTxLevel {
    type Error = Error;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(CheckTxLevel::FirstTimeCheck),
            1 => Ok(CheckTxLevel::Recheck),
            value => Err(Error::Abci(AbciError::BadRequest(format!(
                "Invalid value for CheckTxLevel {}",
                value
            )))),
        }
    }
}

/// The result of a check tx
#[derive(Clone, Debug)]
pub struct CheckTxResult {
    /// Wire position of a refused batch item, absent for envelope errors.
    pub item_index: Option<u32>,
    /// The level used when checking the transaction
    pub level: CheckTxLevel,
    /// The fee_result if there was one
    /// There might not be one in the case of a very cheap recheck
    pub fee_result: Option<FeeResult>,
    /// The gas the transition wants, reported to Tenderdash, which fills a block's gas with it:
    /// `fee_result`'s total without the bounds check tx reserved on top of the estimate for
    /// state it did not validate (`CheckTxReservation::bounds`) and without the fixed
    /// contract registration charge included in the v2 estimate. 0 when there is no
    /// `fee_result`.
    pub gas_wanted: Credits,
    /// A set of unique identifiers, if any are found already in the mempool then tenderdash should
    /// reject the transition. All transitions return only 1 unique identifier except the documents
    /// batch transition that returns 1 for each document transition
    pub unique_identifiers: Vec<String>,
    /// Priority to return to tenderdash. State Transitions with higher priority take precedence
    /// over state transitions with lower priority
    pub priority: i64,
    /// State transition type name. Using for logging
    pub state_transition_name: Option<String>,
    /// State transition ID. Using for logging
    pub state_transition_hash: Option<[u8; 32]>,
    /// What it can cost, and whom, where blocks are ordered before they run. There is none when the
    /// check worked out no fee, as for a recheck of an asset lock.
    pub bill: Option<Bill>,
}

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// What a transition that `check_tx` found valid can cost, where whoever orders blocks has to
    /// know it.
    fn bill(
        &self,
        transition: &StateTransition,
        checked: &CheckTxExecutionEvent,
        estimate: &FeeResult,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Bill>, Error> {
        if platform_version
            .drive_abci
            .methods
            .engine
            .order_rules
            .is_none()
        {
            return Ok(None);
        }
        Bill::new(
            &self.drive,
            transition,
            &checked.event,
            estimate,
            checked.state_reads,
            platform_version,
        )
        .map(Some)
    }

    /// Checks a state transition to determine if it should be added to the mempool.
    ///
    /// This function performs a few checks, including validating the state transition and ensuring that the
    /// user can pay for it. It may be inaccurate in rare cases, so the proposer needs to re-check transactions
    /// before proposing a block.
    ///
    /// # Arguments
    ///
    /// * `raw_tx` - Transaction bytes or the complete transaction and witness pair.
    ///
    /// # Returns
    ///
    /// * `Result<ValidationResult<CheckTxResult, ConsensusError>, Error>` - If the state transition passes all
    ///   checks, it returns a `ValidationResult` with fee information. If any check fails, it returns an `Error`.
    pub fn check_tx<'a>(
        &self,
        raw_tx: impl Into<CheckTxInput<'a>>,
        check_tx_level: CheckTxLevel,
        platform_ref: &PlatformRef<C>,
        platform_version: &PlatformVersion,
    ) -> Result<ValidationResult<CheckTxResult, ConsensusError>, Error> {
        // CheckTx runs OUTSIDE any block transaction, so it must NEVER mutate committed
        // GroveDB state: an eager write here commits straight to disk, diverging the on-disk
        // root from the signed app hash and deterministically halting the chain (devnet
        // paloma, height 788 — see test::helpers::state_mutation_guard). In tests, EVERY
        // check_tx call asserts the committed root hash is byte-identical around the call, so
        // any state-transition fixture exercised through check_tx picks up the invariant
        // automatically.
        #[cfg(test)]
        let committed_root_hash_before_check_tx =
            crate::test::helpers::state_mutation_guard::committed_root_hash(
                &self.drive,
                platform_version,
            );

        let raw_tx = raw_tx.into();
        let result = match platform_version.drive_abci.methods.engine.check_tx {
            0 => self.check_tx_v0(
                raw_tx.transaction(),
                check_tx_level,
                platform_ref,
                platform_version,
            ),
            1 => self.check_tx_v1(raw_tx, check_tx_level, platform_ref, platform_version),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "check_tx".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        };

        #[cfg(test)]
        assert_eq!(
            committed_root_hash_before_check_tx,
            crate::test::helpers::state_mutation_guard::committed_root_hash(
                &self.drive,
                platform_version,
            ),
            "check_tx mutated committed grovedb state: it runs with transaction = None, so an \
             eager write on this path commits straight to disk, diverging the root from the \
             signed app hash and halting the chain (devnet paloma, height 788)"
        );

        result
    }
}
