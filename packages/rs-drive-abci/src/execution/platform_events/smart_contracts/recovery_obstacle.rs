use crate::error::Error;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::prelude::Identifier;
use dpp::smart_contract::holder::token_holder_id;
use dpp::smart_contract::network_action::{ContractActionObstacle, ContractTokenRecovery};
use dpp::tokens::contract_info::v0::TokenContractInfoV0Accessors;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;

/// What about its tokens keeps the network from recovering some of a contract, if anything does,
/// and what finding out costs.
pub(in crate::execution) fn recovery_obstacle(
    drive: &Drive,
    contract_id: Identifier,
    recovery: &ContractTokenRecovery,
    block_info: &BlockInfo,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<(Option<ContractActionObstacle>, FeeResult), Error> {
    let token_id = recovery.token_id.to_buffer();
    let (held, mut fee) = drive.fetch_identity_token_balance_with_costs(
        token_id,
        token_holder_id(contract_id, &recovery.bucket).to_buffer(),
        block_info,
        true,
        transaction,
        platform_version,
    )?;
    if held.unwrap_or_default() < recovery.amount {
        return Ok((Some(ContractActionObstacle::BalanceTooLow), fee));
    }

    // What a wiped contract issued is gone, though its holders may still be listed.
    let (issued, issuer_fee) = drive.fetch_token_contract_info_with_costs(
        token_id,
        block_info,
        true,
        transaction,
        platform_version,
    )?;
    fee.checked_add_assign(issuer_fee)?;
    let mut operations = vec![];
    let issuer = match issued {
        Some(issued) => drive.fetch_contract_execution_state(
            issued.contract_id(),
            transaction,
            &mut operations,
            platform_version,
        )?,
        None => None,
    };
    fee.checked_add_assign(drive.calculate_fee(
        None,
        Some(operations),
        &block_info.epoch,
        platform_version,
    )?)?;
    if issuer.is_some_and(|state| state.v0().wiped) {
        return Ok((Some(ContractActionObstacle::BalanceTooLow), fee));
    }

    let (recipient, recipient_fee) = drive.fetch_identity_balance_with_costs(
        recovery.recipient_id.to_buffer(),
        block_info,
        true,
        transaction,
        platform_version,
    )?;
    fee.checked_add_assign(recipient_fee)?;
    let obstacle = recipient
        .is_none()
        .then_some(ContractActionObstacle::UnknownRecipient);
    Ok((obstacle, fee))
}
