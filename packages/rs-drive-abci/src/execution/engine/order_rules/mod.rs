mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::dashcore::ChainLock;
use dpp::version::{PlatformVersion, ProtocolVersion};

/// The order of a block that nobody ran yet.
#[derive(Debug, Clone, Copy)]
pub struct BlockOrder<'a> {
    /// The protocol version that is settled for the block.
    pub protocol_version: ProtocolVersion,
    /// The height of Dash Core that the order before this one named.
    pub core_height: u32,
    /// The transactions, or those that wait for the next order.
    pub transactions: &'a [Vec<u8>],
    /// Their witnesses, or nothing when none has any.
    pub witnesses: &'a [Vec<u8>],
}

/// What a proposer knows of the orders before its own.
#[derive(Debug, Clone, Copy, Default)]
pub struct EarlierOrders<'a> {
    /// The transactions that are ordered and may not have run yet.
    pub open: &'a [Vec<u8>],
    /// Those that the last blocks left out, as nobody paid for them.
    pub left_out: &'a [Vec<u8>],
}

/// What goes into a new order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OrderPick {
    /// Whether to take each of the transactions that wait.
    pub is_taken: Vec<bool>,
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
    /// * `order`: What waits, and what comes before.
    /// * `earlier`: The orders before this one.
    pub fn pick_for_order(
        &self,
        core_rpc: &C,
        order: BlockOrder<'_>,
        earlier: EarlierOrders<'_>,
    ) -> Result<OrderPick, Error> {
        let platform_version = PlatformVersion::get(order.protocol_version)?;
        match platform_version.drive_abci.methods.engine.order_rules {
            Some(0) => self.pick_for_order_v0(core_rpc, order, earlier, platform_version),
            version => Err(unknown_version("pick_for_order", version)),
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
