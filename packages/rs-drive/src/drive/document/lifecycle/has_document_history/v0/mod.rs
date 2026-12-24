use crate::drive::document::paths::document_history_path;
use crate::drive::Drive;
use crate::error::Error;
use crate::util::grove_operations::DirectQueryType;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    #[inline(always)]
    pub(super) fn has_document_history_v0(
        &self,
        contract: &DataContract,
        document_type: DocumentTypeRef,
        document_id: Identifier,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        // The revisions of a document are kept in a tree named by its id, the last segment of
        // its history path
        let mut history_trees_path = document_history_path(
            contract.id_ref().as_bytes(),
            document_type.name(),
            document_id.as_slice(),
        );
        history_trees_path.pop();
        self.grove_has_raw(
            history_trees_path.as_slice().into(),
            document_id.as_slice(),
            DirectQueryType::StatefulDirectQuery,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )
    }
}
