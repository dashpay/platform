use crate::error::execution::ExecutionError;
use crate::error::Error;
use dpp::fee::Credits;
use dpp::platform_value::Identifier;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;

/// A top-up retires outstanding processing debt before the identity can spend it.
/// Use the same snapshot as the operations whose fee is being estimated.
pub(in crate::execution) fn spendable_after_top_up(
    drive: &Drive,
    id: Identifier,
    added: Credits,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<Credits, Error> {
    let signed = drive
        .fetch_identity_balance_include_debt(id.to_buffer(), transaction, platform_version)?
        .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
            "the identity a top up funds must have a balance",
        )))?;
    Ok(
        Credits::try_from((i128::from(signed) + i128::from(added)).max(0))
            .map_err(|_| ProtocolError::Overflow("identity balance after top up"))?,
    )
}
