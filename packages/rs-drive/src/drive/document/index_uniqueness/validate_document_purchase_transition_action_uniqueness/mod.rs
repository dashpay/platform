mod v0;
mod v1;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;

use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;

use dpp::identifier::Identifier;

use dpp::validation::SimpleConsensusValidationResult;

use grovedb::TransactionArg;

use crate::state_transition_action::batch::batched_transition::document_transition::document_purchase_transition_action::DocumentPurchaseTransitionAction;
use dpp::version::PlatformVersion;

impl Drive {
    /// Validate that a document purchase transition action would be unique in the state.
    ///
    /// # Arguments
    ///
    /// * `contract` - A `DataContract` object representing the contract.
    /// * `document_type` - A `DocumentType` object representing the type of the document.
    /// * `document_purchase_transition` - A `DocumentPurchaseTransitionAction` object representing the document purchase transition action.
    /// * `owner_id` - An `Identifier` object representing the owner's ID.
    /// * `transaction` - A `TransactionArg` object representing the transaction.
    /// * `drive_operations` - Reads to charge to the writer, including on a duplicate.
    /// * `platform_version` - The active platform version.
    ///
    /// # Returns
    ///
    /// * `Result<SimpleConsensusValidationResult, Error>` - If successful, returns a `SimpleConsensusValidationResult` object representing the result of the validation.
    ///   If an error occurs during the operation, returns an `Error`.
    ///
    /// # Errors
    ///
    /// This function will return an error if the version of the Drive is unknown.
    #[allow(clippy::too_many_arguments)]
    pub fn validate_document_purchase_transition_action_uniqueness(
        &self,
        contract: &DataContract,
        document_type: DocumentTypeRef,
        document_purchase_transition: &DocumentPurchaseTransitionAction,
        owner_id: Identifier,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive
            .methods
            .document
            .index_uniqueness
            .validate_document_purchase_transition_action_uniqueness
        {
            0 => self.validate_document_purchase_transition_action_uniqueness_v0(
                contract,
                document_type,
                document_purchase_transition,
                owner_id,
                transaction,
                platform_version,
            ),
            1 => self.validate_document_purchase_transition_action_uniqueness_v1(
                contract,
                document_type,
                document_purchase_transition,
                transaction,
                drive_operations,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "validate_document_purchase_transition_action_uniqueness".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
