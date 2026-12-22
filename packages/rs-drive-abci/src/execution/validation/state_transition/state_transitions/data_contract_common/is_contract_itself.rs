use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;

/// Whether a token configuration of `contract_id` names the contract itself where it names an
/// identity: as who may change a rule or as who receives what is minted. The code of a contract
/// acts under the contract's own id, so these need no identity from protocol version 17, which
/// lets contracts have code. The recipient of a distribution does: it claims it, which code
/// cannot.
pub(in crate::execution) fn is_contract_itself(
    named: &Identifier,
    contract_id: Identifier,
    platform_version: &PlatformVersion,
) -> bool {
    platform_version.system_limits.smart_contracts.is_some() && *named == contract_id
}
