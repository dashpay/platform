use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::platform_types::withdrawal::unsigned_withdrawal_txs::v0::UnsignedWithdrawalTxs;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::EmergencySwitch;
use drive::grovedb::TransactionArg;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Version 1 (protocol version 16) dequeues no withdrawal transaction in a block where the
    /// `StopTransfersToCore` emergency switch is paused or off: the block has no withdrawal
    /// transaction to sign, and what is queued stays queued until the pause has ended. In
    /// every other block it does what version 0 does.
    pub(super) fn dequeue_and_build_unsigned_withdrawal_transactions_v1(
        &self,
        validator_set_quorum_hash: [u8; 32],
        block_info: &BlockInfo,
        block_platform_state: &PlatformState,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<UnsignedWithdrawalTxs, Error> {
        if block_platform_state
            .emergency_switch_blocks_at(EmergencySwitch::StopTransfersToCore, block_info.time_ms)
        {
            return Ok(UnsignedWithdrawalTxs::default());
        }
        self.dequeue_and_build_unsigned_withdrawal_transactions_v0(
            validator_set_quorum_hash,
            block_info,
            transaction,
            platform_version,
        )
    }
}
