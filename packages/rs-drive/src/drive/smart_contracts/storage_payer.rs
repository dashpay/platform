//! Who is refunded when a document changes hands that somebody else paid for.

use crate::drive::document::paths::contract_documents_primary_key_path;
use crate::drive::Drive;
use crate::error::Error;
use crate::util::grove_operations::{DirectQueryType, QueryType};
use crate::util::object_size_info::{DocumentInfo, DocumentInfoV0Methods};
use crate::util::storage_flags::StorageFlags;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;
use dpp::document::serialization_traits::DocumentPlatformConversionMethodsV0;
use dpp::document::{Document, DocumentV0Getters};
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};
use grovedb_path::SubtreePath;

impl Drive {
    /// Who paid for a stored document that an update has somebody else pay for, unless it was the
    /// document's own owner (protocol version 17).
    ///
    /// Whoever calls a contract pays for the documents it writes, unless its code has the contract
    /// pay, and may not own them. They are refunded in full when somebody else takes over the
    /// storage, or that somebody would get their refund later. Whoever owns a document gives its
    /// storage away with it, as ever.
    ///
    /// Nobody is billed for the read: the update reads and bills the document itself.
    pub(crate) fn storage_payer_to_refund(
        &self,
        update: &DocumentInfo,
        contract: &DataContract,
        document_type: DocumentTypeRef,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<[u8; 32]>, Error> {
        if platform_version
            .drive
            .methods
            .smart_contract
            .state
            .is_none()
        {
            return Ok(None);
        }
        let next_payer = update
            .get_storage_flags_ref()
            .and_then(|flags| flags.owner_id());
        let (Some(document_id), Some(next_payer)) = (update.get_document_id_as_slice(), next_payer)
        else {
            return Ok(None);
        };
        let contract_id = contract.id_ref();
        let path =
            contract_documents_primary_key_path(contract_id.as_slice(), document_type.name());
        let mut stored = self.grove_get_raw_optional(
            SubtreePath::from(&path),
            document_id,
            DirectQueryType::StatefulDirectQuery,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )?;
        // A type that keeps history has a reference to the current revision here. Both name who
        // paid, and so do the entries of the indexes, which the update hands over.
        if let Some(Element::Reference(..) | Element::ReferenceWithSumItem(..)) = stored {
            stored = self.grove_get(
                SubtreePath::from(&path),
                document_id,
                QueryType::StatefulQuery,
                transaction,
                &mut vec![],
                &platform_version.drive,
            )?;
        }
        let Some(Element::Item(bytes, flags) | Element::ItemWithSumItem(bytes, _, flags)) = stored
        else {
            return Ok(None);
        };
        let Some(payer) = StorageFlags::map_some_element_flags_ref(&flags)?
            .and_then(|flags| flags.owner_id().copied())
            .filter(|payer| payer != next_payer)
        else {
            return Ok(None);
        };
        let owner_id = Document::from_bytes(&bytes, document_type, platform_version)?.owner_id();
        if owner_id == *contract_id {
            return Ok(Some(payer));
        }
        // Up to protocol version 14 a document that changed hands kept naming who paid first, so
        // only of a contract with code does another payer mean that a call paid.
        let is_paid_by_call = owner_id.to_buffer() != payer
            && self
                .fetch_contract_execution_state(
                    *contract_id,
                    transaction,
                    &mut vec![],
                    platform_version,
                )?
                .is_some();
        Ok(is_paid_by_call.then_some(payer))
    }
}
