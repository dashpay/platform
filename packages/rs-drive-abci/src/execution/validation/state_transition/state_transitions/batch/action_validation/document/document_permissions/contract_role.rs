use super::{ActedOnVersions, DocumentPermissionResolver};
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::platform_types::platform::PlatformStateRef;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::config::role::accessors::v0::ContractRoleV0Getters;
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::document_type::class_methods::compile_role;
use dpp::data_contract::document_type::permissions::{
    DocumentTypePermissionsGetters, SubjectResolver,
};
use dpp::data_contract::document_type::property_constraints::DocumentSystemValues;
use dpp::data_contract::group::accessors::v0::GroupV0Getters;
use dpp::data_contract::{DataContract, GroupContractPosition};
use dpp::fee::Credits;
use dpp::platform_value::Identifier;
use dpp::version::{DefaultForPlatformVersion, PlatformVersion};
use drive::grovedb::TransactionArg;
use drive_contracts::native::{Denied, Judged};
use std::collections::BTreeMap;

/// The owner of a contract, as `permissions` name it.
const CONTRACT_OWNER: &str = "$contractOwner";
/// What precedes the name of a shared role, as in `permissions`.
const SHARED_ROLE: char = '@';
/// What precedes the position of a group.
const GROUP: char = '#';

/// Whether an identity holds a role of a contract, asked about no document: a shared role is held
/// as `permissions` judge it, and one that depends on the document acted on is not. `None` for a
/// role the contract does not have. What reading it cost comes with the answer, and it reads no
/// further once that is more than `left`.
#[allow(clippy::too_many_arguments)]
pub(in crate::execution) fn holds_contract_role(
    contract: &DataContract,
    role: &str,
    identity_id: Identifier,
    left: Credits,
    platform: &PlatformStateRef,
    block_info: &BlockInfo,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<Judged<Option<bool>>, Error> {
    let mut execution_context =
        StateTransitionExecutionContext::default_for_platform_version(platform_version)?;
    execution_context.set_fee_limit(left);
    let held = is_role_held(
        contract,
        role,
        identity_id,
        platform,
        block_info,
        &mut execution_context,
        transaction,
        platform_version,
    );
    let result = match held {
        Err(Error::Execution(ExecutionError::TooExpensive)) => Err(Denied::TooExpensive),
        held => Ok(held?),
    };
    Ok(Judged {
        result,
        fee: execution_context.fee_cost(platform_version)?,
    })
}

#[allow(clippy::too_many_arguments)]
fn is_role_held(
    contract: &DataContract,
    role: &str,
    identity_id: Identifier,
    platform: &PlatformStateRef,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<Option<bool>, Error> {
    if role == CONTRACT_OWNER {
        return Ok(Some(contract.owner_id() == identity_id));
    }
    if let Some(position) = role.strip_prefix(GROUP) {
        return Ok(position
            .parse::<GroupContractPosition>()
            .ok()
            .and_then(|position| contract.groups().get(&position))
            .map(|group| group.members().contains_key(&identity_id)));
    }
    let Some(name) = role.strip_prefix(SHARED_ROLE) else {
        return Ok(None);
    };
    let Some(declared) = contract.config().roles().and_then(|roles| roles.get(name)) else {
        return Ok(None);
    };
    // A role is compiled with the types that name it, and alike for all of them.
    let named_by = contract
        .document_types()
        .values()
        .find_map(|document_type| {
            let role = document_type.permissions()?.roles.get(name)?;
            Some((document_type, role.clone()))
        });
    let (document_type, role) = match named_by {
        Some(named_by) => named_by,
        None => {
            let Some(document_type) = contract.document_types().values().next() else {
                return Ok(None);
            };
            let Ok(role) = compile_role(declared.declaration(), platform_version)? else {
                return Ok(None);
            };
            (document_type, role)
        }
    };
    let system_values = DocumentSystemValues::default();
    let mut resolver = DocumentPermissionResolver::new(
        platform,
        block_info,
        contract,
        document_type.as_ref(),
        &system_values,
        ActedOnVersions {
            written: None,
            stored: None,
        },
        execution_context,
        transaction,
        platform_version,
    );
    let held = resolver.holds_role(
        name,
        &role,
        &BTreeMap::new(),
        identity_id,
        contract.owner_id(),
    )?;
    Ok(Some(held))
}
