use crate::drive::identity::update::apply_balance_change_outcome::{
    ApplyBalanceChangeOutcome, ApplyBalanceChangeOutcomeV0,
};
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use dpp::block::block_info::BlockInfo;
use dpp::dashvm_abi::MAIN_BUCKET;
use dpp::fee::fee_result::refunds::FeeRefunds;
use dpp::fee::fee_result::{BalanceChangeForIdentity, FeeResult};
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use grovedb::TransactionArg;

impl Drive {
    /// Generation 2 (protocol version 17) is generation 1, and a refund owed to a contract with
    /// code goes to its main bucket.
    pub(super) fn apply_balance_change_from_fee_to_identity_v2(
        &self,
        balance_change: BalanceChangeForIdentity,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ApplyBalanceChangeOutcome, Error> {
        let (operations, actual_fee_paid) = self
            .apply_balance_change_from_fee_to_identity_operations_v2(
                balance_change,
                transaction,
                platform_version,
            )?;
        self.apply_balance_change_operations(
            operations,
            block_info,
            transaction,
            platform_version,
        )?;
        Ok(ApplyBalanceChangeOutcomeV0 { actual_fee_paid }.into())
    }

    /// The operations of generation 2.
    pub(super) fn apply_balance_change_from_fee_to_identity_operations_v2(
        &self,
        balance_change: BalanceChangeForIdentity,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(Vec<LowLevelDriveOperation>, FeeResult), Error> {
        self.balance_change_operations(
            balance_change,
            |drive, balance_change, operations, transaction, platform_version| {
                for (owner_id, credits) in balance_change.other_refunds() {
                    drive.add_refund_operations_v2(
                        owner_id,
                        credits,
                        operations,
                        transaction,
                        platform_version,
                    )?;
                }
                Ok(())
            },
            transaction,
            platform_version,
        )
    }

    /// Credits every storage refund of a fee that no identity paid.
    pub(super) fn apply_fee_refunds_v2(
        &self,
        refunds: &FeeRefunds,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let mut operations = vec![];
        for (owner_id, credits_per_epoch) in refunds.iter() {
            let credits = credits_per_epoch
                .values()
                .try_fold(0 as Credits, |sum, credits| sum.checked_add(*credits))
                .ok_or(ProtocolError::Overflow("the storage refund of an owner"))?;
            self.add_refund_operations_v2(
                Identifier::new(*owner_id),
                credits,
                &mut operations,
                transaction,
                platform_version,
            )?;
        }
        if operations.is_empty() {
            return Ok(());
        }
        self.apply_balance_change_operations(operations, block_info, transaction, platform_version)
    }

    fn add_refund_operations_v2(
        &self,
        owner_id: Identifier,
        credits: Credits,
        operations: &mut Vec<LowLevelDriveOperation>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let has_code = self
            .fetch_contract_execution_state(owner_id, transaction, &mut vec![], platform_version)?
            .is_some();
        operations.extend(if has_code {
            self.add_to_contract_bucket_operations(
                owner_id,
                MAIN_BUCKET,
                credits,
                &mut None,
                transaction,
                platform_version,
            )?
        } else {
            self.add_to_identity_balance_operations(
                owner_id.to_buffer(),
                credits,
                &mut None,
                transaction,
                platform_version,
            )?
        });
        Ok(())
    }

    pub(super) fn contract_can_receive_fee_refund_v2(
        &self,
        contract_id: Identifier,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        let state = self.fetch_contract_execution_state(
            contract_id,
            transaction,
            &mut vec![],
            platform_version,
        )?;
        Ok(state.is_some_and(|state| !state.v0().wiped))
    }
}
