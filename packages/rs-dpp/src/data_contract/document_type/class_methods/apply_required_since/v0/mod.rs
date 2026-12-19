use super::DeclaredRequiredSince;
use crate::data_contract::errors::DataContractError;

/// Generation 0 parse rules: the keyword is admitted only on a top-level
/// property listed in `required`, and its value is a contract version of at
/// least 1 fitting in a u32.
pub(super) fn apply_required_since_v0(
    declared: Option<DeclaredRequiredSince<'_>>,
    is_required: bool,
    is_top_level: bool,
) -> Result<Option<u32>, DataContractError> {
    let Some(declared) = declared else {
        return Ok(None);
    };

    if !is_top_level {
        return Err(DataContractError::InvalidContractStructure(
            "requiredSince is only allowed on top-level properties".to_string(),
        ));
    }

    if !is_required {
        return Err(DataContractError::InvalidContractStructure(
            "requiredSince is only allowed on properties listed in required".to_string(),
        ));
    }

    let required_since: u32 = declared.version()?;

    if required_since == 0 {
        return Err(DataContractError::InvalidContractStructure(
            "requiredSince must be a contract version of at least 1".to_string(),
        ));
    }

    Ok(Some(required_since))
}
