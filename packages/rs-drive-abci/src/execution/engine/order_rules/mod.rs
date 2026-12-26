mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::dashcore::ChainLock;
use dpp::fee::Credits;
use dpp::prelude::TimestampMillis;
use dpp::version::{PlatformVersion, ProtocolVersion};

/// The order of a block that nobody ran yet.
#[derive(Debug, Clone, Copy)]
pub struct BlockOrder<'a> {
    /// The protocol version that is settled for the block.
    pub protocol_version: ProtocolVersion,
    /// The height of Dash Core that the order before this one named.
    pub core_height: u32,
    /// The transactions.
    pub transactions: &'a [Vec<u8>],
    /// Their witnesses, or nothing when none has any.
    pub witnesses: &'a [Vec<u8>],
}

/// What a proposer makes a new order of.
#[derive(Debug, Clone, Copy)]
pub struct OrderDraft<'a> {
    /// The protocol version that is settled for the block.
    pub protocol_version: ProtocolVersion,
    /// The time of the new order, at which its block runs.
    pub time_ms: TimestampMillis,
    /// The height of Dash Core that the order before this one named.
    pub core_height: u32,
    /// The transactions that wait.
    pub waiting: &'a [WaitingTransaction<'a>],
    /// What the proposer knows of the orders before its own.
    pub earlier: EarlierOrders<'a>,
}

/// A transaction that waits for its order.
#[derive(Debug, Clone, Copy)]
pub struct WaitingTransaction<'a> {
    /// The transaction.
    pub transaction: &'a [u8],
    /// Its witness, or nothing.
    pub witness: &'a [u8],
    /// What `check_tx` found that it costs, or zero if this node did not check it.
    pub estimate: Credits,
}

/// A transaction that is ordered and may not have run yet.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpenTransaction {
    /// The transaction.
    pub transaction: Vec<u8>,
    /// What `check_tx` found that it costs, or zero if this node did not check it.
    pub estimate: Credits,
}

/// The room in a new order.
pub trait OrderSpace {
    /// Takes the room for one of the transactions that wait, if there is enough.
    fn take(&mut self, index: usize) -> bool;

    /// Whether to look at no more transactions.
    fn is_over(&self) -> bool;
}

/// What a proposer knows of the orders before its own.
#[derive(Debug, Clone, Copy, Default)]
pub struct EarlierOrders<'a> {
    /// The transactions that are ordered and may not have run yet.
    pub open: &'a [OpenTransaction],
    /// Those that the last blocks left out, as nobody paid for them.
    pub left_out: &'a [Vec<u8>],
}

/// What becomes of a transaction that waits when a new order is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderChoice {
    /// It goes into the order.
    Taken,
    /// It could not run after those before it, or nobody might pay for it.
    Refused,
    /// There was no room for it, or no time to look at it.
    Later,
}

/// What goes into a new order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OrderPick {
    /// What becomes of each of the transactions that wait.
    pub choices: Vec<OrderChoice>,
    /// The newest chain lock of Dash Core, if it is newer than the last one.
    pub chain_lock: Option<ChainLock>,
}

impl<C: CoreRPCLike> Platform<C> {
    /// Whether to vote for an order. It is judged by its bytes and by Dash Core alone, and never by
    /// the state, on which two validators could differ: whatever nobody can pay for is left out when
    /// the block runs.
    ///
    /// Without a chain lock that Dash Core takes, nobody could ever complete the block.
    ///
    /// # Arguments
    ///
    /// * `core_rpc`: A connection to Dash Core.
    /// * `order`: The order.
    /// * `chain_lock`: The chain lock in it.
    pub fn check_order(
        &self,
        core_rpc: &C,
        order: BlockOrder<'_>,
        chain_lock: Option<&ChainLock>,
    ) -> Result<bool, Error> {
        let platform_version = PlatformVersion::get(order.protocol_version)?;
        match platform_version.drive_abci.methods.engine.order_rules {
            Some(0) => self.check_order_v0(core_rpc, order, chain_lock, platform_version),
            version => Err(unknown_version("check_order", version)),
        }
    }

    /// Picks from the transactions that wait those of a new order.
    ///
    /// # Arguments
    ///
    /// * `core_rpc`: A connection to Dash Core.
    /// * `draft`: What waits, and what comes before.
    /// * `space`: The room in the order.
    pub fn pick_for_order(
        &self,
        core_rpc: &C,
        draft: OrderDraft<'_>,
        space: &mut dyn OrderSpace,
    ) -> Result<OrderPick, Error> {
        let platform_version = PlatformVersion::get(draft.protocol_version)?;
        match platform_version.drive_abci.methods.engine.order_rules {
            Some(0) => self.pick_for_order_v0(core_rpc, draft, space, platform_version),
            version => Err(unknown_version("pick_for_order", version)),
        }
    }

    /// Whether nobody might pay for a transaction that passed `check_tx`: a sponsor does as long as
    /// nothing goes wrong, and its signer could not pay for a refusal. Such transactions make way
    /// for all others. There are none of them before blocks are ordered ahead.
    pub fn is_unfunded(&self, transaction: &[u8], witness: &[u8]) -> Result<bool, Error> {
        let state = self.state.load();
        let platform_version = state.current_platform_version()?;
        match platform_version.drive_abci.methods.engine.order_rules {
            None => Ok(false),
            Some(0) => self.is_unfunded_v0(transaction, witness, platform_version),
            version => Err(unknown_version("is_unfunded", version)),
        }
    }
}

fn unknown_version(method: &str, version: Option<u16>) -> Error {
    let method = method.to_string();
    Error::Execution(match version {
        None => ExecutionError::VersionNotActive {
            method,
            known_versions: vec![0],
        },
        Some(received) => ExecutionError::UnknownVersionMismatch {
            method,
            known_versions: vec![0],
            received,
        },
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::execution::check_tx::CheckTxLevel;
    use crate::platform_types::platform::PlatformRef;
    use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
    use dpp::block::block_info::BlockInfo;

    /// An order of any size.
    struct Endless;

    impl OrderSpace for Endless {
        fn take(&mut self, _: usize) -> bool {
            true
        }

        fn is_over(&self) -> bool {
            false
        }
    }

    /// What goes into an order of the latest version that comes after one with this height of Dash
    /// Core.
    pub(crate) fn pick<C: CoreRPCLike>(
        platform: &Platform<C>,
        core_height: u32,
        offered: &[Vec<u8>],
        earlier: EarlierOrders<'_>,
    ) -> OrderPick {
        let offered = offered.iter().map(|one| (one.clone(), 0));
        pick_priced(platform, core_height, &offered.collect::<Vec<_>>(), earlier)
    }

    /// The same for transactions with the estimates of their costs.
    pub(crate) fn pick_priced<C: CoreRPCLike>(
        platform: &Platform<C>,
        core_height: u32,
        offered: &[(Vec<u8>, Credits)],
        earlier: EarlierOrders<'_>,
    ) -> OrderPick {
        pick_at(platform, 0, core_height, offered, earlier)
    }

    /// The same for an order of this time.
    pub(crate) fn pick_at<C: CoreRPCLike>(
        platform: &Platform<C>,
        time_ms: TimestampMillis,
        core_height: u32,
        offered: &[(Vec<u8>, Credits)],
        earlier: EarlierOrders<'_>,
    ) -> OrderPick {
        let waiting = offered
            .iter()
            .map(|(transaction, estimate)| WaitingTransaction {
                transaction,
                witness: &[],
                estimate: *estimate,
            });
        let draft = OrderDraft {
            protocol_version: PlatformVersion::latest().protocol_version,
            time_ms,
            core_height,
            waiting: &waiting.collect::<Vec<_>>(),
            earlier,
        };
        let pick = platform.pick_for_order(&platform.core_rpc, draft, &mut Endless);
        pick.unwrap()
    }

    /// Orders transitions that all pass `check_tx`, and runs the order at this time. Gives how many
    /// it takes, and how many of these nobody pays for.
    pub(crate) fn order_and_run<C: CoreRPCLike>(
        platform: &Platform<C>,
        offered: &[Vec<u8>],
        time_ms: TimestampMillis,
    ) -> (usize, usize) {
        let priced = checked(platform, offered);
        assert_eq!(priced.len(), offered.len(), "all pass");
        run_priced(platform, &priced, time_ms)
    }

    /// What `check_tx` lets pass, with its estimates.
    pub(crate) fn checked<C: CoreRPCLike>(
        platform: &Platform<C>,
        offered: &[Vec<u8>],
    ) -> Vec<(Vec<u8>, Credits)> {
        let state = platform.state.load();
        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };
        let version = PlatformVersion::latest();
        let check = |one: &Vec<u8>| {
            let level = CheckTxLevel::FirstTimeCheck;
            let checked = platform.check_tx(one, level, &platform_ref, version);
            let checked = checked.unwrap();
            let is_valid = checked.is_valid();
            is_valid.then(|| (one.clone(), checked.data.unwrap().gas_wanted))
        };
        offered.iter().filter_map(check).collect()
    }

    /// Orders these and runs the order, as [`order_and_run`] does.
    pub(crate) fn run_priced<C: CoreRPCLike>(
        platform: &Platform<C>,
        priced: &[(Vec<u8>, Credits)],
        time_ms: TimestampMillis,
    ) -> (usize, usize) {
        let pick = pick_at(platform, time_ms, 1, priced, EarlierOrders::default());
        let taken = priced.iter().zip(&pick.choices);
        let taken = taken.filter(|(_, choice)| **choice == OrderChoice::Taken);
        let taken: Vec<_> = taken.map(|((one, _), _)| one.clone()).collect();
        let transaction = platform.drive.grove.start_transaction();
        let state = platform.state.load();
        let block = BlockInfo {
            time_ms,
            ..*state.last_block_info()
        };
        let ran = platform
            .process_raw_state_transitions(
                &taken,
                &state,
                &block,
                &transaction,
                PlatformVersion::latest(),
                true,
                None,
            )
            .unwrap();
        let is_paid = |one: &&StateTransitionExecutionResult| {
            matches!(
                one,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
                    | StateTransitionExecutionResult::PaidConsensusError { .. }
            )
        };
        let paid = ran.execution_results().iter().filter(is_paid).count();
        (taken.len(), taken.len() - paid)
    }

    /// Which transactions go into such an order.
    pub(crate) fn picks<C: CoreRPCLike>(
        platform: &Platform<C>,
        offered: &[Vec<u8>],
        open: &[Vec<u8>],
        left_out: &[Vec<u8>],
    ) -> Vec<bool> {
        let open: Vec<_> = open
            .iter()
            .map(|one| OpenTransaction {
                transaction: one.clone(),
                estimate: 0,
            })
            .collect();
        let earlier = EarlierOrders {
            open: &open,
            left_out,
        };
        let picked = pick(platform, 1, offered, earlier);
        let choices = picked.choices.into_iter();
        choices.map(|one| one == OrderChoice::Taken).collect()
    }
}
