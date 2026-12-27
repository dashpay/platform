pub use validation_result::{
    ConsensusValidationResult, SimpleConsensusValidationResult, SimpleValidationResult,
    ValidationResult,
};

#[cfg(feature = "validation")]
use crate::version::PlatformVersion;
#[cfg(feature = "validation")]
use crate::ProtocolError;
#[cfg(all(test, feature = "legacy-schema-validation"))]
pub(crate) mod crate_reference;
pub mod operations;
mod validation_result;

#[cfg(feature = "validation")]
/// Validator validates data of given type
pub trait DataValidator {
    // TODO We should remove it
    // TODO, when GAT is available remove the reference in method and use: `type Item<'a>`
    type Item;
    fn validate(
        &self,
        data: &Self::Item,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>;
}
