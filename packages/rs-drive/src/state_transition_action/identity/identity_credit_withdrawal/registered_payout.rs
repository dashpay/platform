use super::v0::IdentityCreditWithdrawalTransitionActionV0;
use crate::drive::masternode_payout_policies::withdrawal::registered_withdrawal_document_id;
use crate::drive::Drive;
use crate::error::{drive::DriveError, Error};
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::identity::registered_payout_withdrawal_error::{
    RegisteredPayoutWithdrawalError, RegisteredPayoutWithdrawalRefusal,
};
use dpp::data_contracts::withdrawals_contract::{
    v3::document_types::withdrawal::{properties, REGISTERED_PAYOUT_KIND},
    WithdrawalStatus,
};
use dpp::document::DocumentV0;
use dpp::state_transition::identity_credit_withdrawal_transition::v2::IdentityCreditWithdrawalTransitionV2;
use dpp::validation::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use dpp::withdrawal::payout_policy::{encode_outputs, PayoutError};
use dpp::withdrawal::Pooling;
use grovedb::TransactionArg;

impl IdentityCreditWithdrawalTransitionActionV0 {
    pub(super) fn try_from_registered_payout_withdrawal(
        drive: &Drive,
        tx: TransactionArg,
        transition: &IdentityCreditWithdrawalTransitionV2,
        block_info: &BlockInfo,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<Self>, Error> {
        let identity_id = transition.identity_id;
        let refuse = |reason| {
            Ok(ConsensusValidationResult::new_with_error(
                RegisteredPayoutWithdrawalError::new(identity_id, reason).into(),
            ))
        };
        let Some(policy) =
            drive.fetch_masternode_payout_policy(&identity_id, tx, platform_version)?
        else {
            return refuse(RegisteredPayoutWithdrawalRefusal::NotEnrolled);
        };
        if policy.commitment(&identity_id) != transition.policy_commitment {
            return refuse(RegisteredPayoutWithdrawalRefusal::StalePolicy);
        }

        let payout = match policy.calculate_withdrawal(
            transition.amount,
            transition.core_fee_per_byte,
            platform_version,
        ) {
            Ok(payout) => payout,
            Err(PayoutError::FeeConsumesGross { fee_duffs }) => {
                return refuse(RegisteredPayoutWithdrawalRefusal::FeeConsumesGross { fee_duffs })
            }
            Err(PayoutError::OutputBelowMinimum { index, min_duffs }) => {
                return refuse(RegisteredPayoutWithdrawalRefusal::OutputBelowMinimum {
                    index: u8::try_from(index).map_err(|_| {
                        DriveError::CorruptedCodeExecution("payout index exceeds u8")
                    })?,
                    min_duffs,
                })
            }
            Err(error) => return Err(DriveError::CorruptedSerialization(error.to_string()).into()),
        };
        let core_fee = payout.core_fee_duffs;
        let net = (transition.amount / CREDITS_PER_DUFF)
            .checked_sub(u64::from(core_fee))
            .ok_or(DriveError::CorruptedCodeExecution(
                "accepted payout fee exceeds its gross amount",
            ))?;
        let outputs = encode_outputs(&payout.outputs, net)
            .map_err(|error| DriveError::CorruptedSerialization(error.to_string()))?;
        let primary = payout
            .outputs
            .first()
            .ok_or(DriveError::CorruptedCodeExecution(
                "an accepted payout has at least one output",
            ))?;
        let document = DocumentV0 {
            id: registered_withdrawal_document_id(transition),
            owner_id: identity_id,
            properties: [
                (properties::AMOUNT.to_string(), transition.amount.into()),
                (
                    properties::CORE_FEE_PER_BYTE.to_string(),
                    transition.core_fee_per_byte.into(),
                ),
                (
                    properties::POOLING.to_string(),
                    (Pooling::Never as u8).into(),
                ),
                (
                    properties::OUTPUT_SCRIPT.to_string(),
                    primary.script_pubkey.to_bytes().into(),
                ),
                (
                    properties::STATUS.to_string(),
                    (WithdrawalStatus::QUEUED as u8).into(),
                ),
                (properties::KIND.to_string(), REGISTERED_PAYOUT_KIND.into()),
                (
                    properties::POLICY_COMMITMENT.to_string(),
                    transition.policy_commitment.into(),
                ),
                (properties::CORE_FEE.to_string(), core_fee.into()),
                (properties::OUTPUTS.to_string(), outputs.into()),
            ]
            .into(),
            revision: Some(1),
            created_at: Some(block_info.time_ms),
            updated_at: Some(block_info.time_ms),
            ..Default::default()
        };

        Ok(ConsensusValidationResult::new_with_data(Self {
            identity_id,
            nonce: transition.nonce,
            prepared_withdrawal_document: document.into(),
            amount: transition.amount,
            user_fee_increase: transition.user_fee_increase,
        }))
    }
}
