mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Whether revisions are kept under a document's id, which reserves the id: a new document
    /// cannot take it. That holds for a current document of a type that keeps history and for a
    /// deleted one that still retains revisions.
    ///
    /// It asks only whether the id's tree of revisions exists, whatever the document's current
    /// pointer and lifecycle record say. The read is not billed.
    ///
    /// # Parameters
    /// - `contract`: The data contract of the document.
    /// - `document_type`: The document's type.
    /// - `document_id`: The document's id.
    /// - `transaction`: The transaction to read in.
    /// - `platform_version`: The platform version.
    ///
    /// # Returns
    /// `true` when the id has a tree of revisions. A type that keeps no history has none.
    pub fn has_document_history(
        &self,
        contract: &DataContract,
        document_type: DocumentTypeRef,
        document_id: Identifier,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        match platform_version
            .drive
            .methods
            .document
            .query
            .has_document_history
        {
            Some(0) => self.has_document_history_v0(
                contract,
                document_type,
                document_id,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "has_document_history".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "has_document_history".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
