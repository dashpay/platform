use crate::drive::contract::serialize_contract_for_storage;
use crate::drive::{contract_documents_path, Drive};
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;
use dpp::version::PlatformVersion;
use grovedb::operations::delete::DeleteOptions;
use grovedb::{BackwardsReferences, Element, Transaction};

/// Whether a contract update lays `document_type` out as a registration does, with nothing of
/// it outside its own subtree: an `indexOnly` type has no primary key tree when registered, a
/// contested index keeps vote polls and moderator deletions keep removal records, none of
/// which a rebuild deletes or lays out.
fn rebuilds_like_a_registration(document_type: DocumentTypeRef) -> bool {
    !document_type.index_only()
        && document_type.find_contested_index().is_none()
        && !document_type.documents_can_be_deleted_by_moderators()
}

/// Whether deleting the subtree of `document_type`, as stored, deletes everything of it: it
/// rebuilds like a registration, and keeps no expiration entries either, which a ttl keeps
/// beside the subtree for every document. A rebuilt type may declare a ttl: it holds no
/// document, so no entry, until one is written.
fn deleting_its_subtree_deletes_everything(document_type: DocumentTypeRef) -> bool {
    rebuilds_like_a_registration(document_type) && document_type.documents_ttl_seconds().is_none()
}

impl Drive {
    /// Re-stores `contract` over the stored version of the same contract, as `apply_contract`
    /// does, and rebuilds each document type `rebuilt_document_types` names from nothing:
    /// its whole subtree, every document and index entry under it, is deleted, and the update
    /// then creates the type as it creates a type a contract update adds, which is how a
    /// contract registration creates it too. The rebuilt types end up holding no documents,
    /// laid out exactly as on a chain that registered `contract` directly. A type already
    /// stored as `contract` declares it is left as it is, so running the rebuild again over
    /// its own result changes nothing. A type with trees outside its own subtree is refused
    /// ([`rebuilds_like_a_registration`], and for the stored type
    /// [`deleting_its_subtree_deletes_everything`]).
    ///
    /// For a protocol upgrade that changes a system contract's document type in a way a
    /// contract update cannot follow, such as replacing a unique index; the documents deleted
    /// are not refunded. Runs once, on the first block of the protocol version that ships the
    /// new contract (DPNS v3's `preorder` at protocol version 15). Like an update, it leaves
    /// the rewritten contract in the block cache.
    pub fn apply_contract_rebuilding_document_types(
        &self,
        contract: &DataContract,
        rebuilt_document_types: &[&str],
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let contract_id = contract.id().to_buffer();
        let stored_contract = self
            .fetch_contract_and_add_operations(
                contract_id,
                None,
                Some(transaction),
                &mut vec![],
                platform_version,
            )?
            .ok_or_else(|| {
                Error::Drive(DriveError::CorruptedCodeExecution(
                    "a contract is rebuilt over its stored version, which must exist",
                ))
            })?
            .contract
            .clone();

        // The update compares against the stored contract without the rebuilt types, so it
        // creates each of them as a type the update adds
        let mut original_contract = stored_contract;
        for document_type_name in rebuilt_document_types {
            let (Some(stored_type), Some(new_type)) = (
                original_contract.document_types().get(*document_type_name),
                contract.document_types().get(*document_type_name),
            ) else {
                return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                    "a rebuilt document type must be in both the stored and the new contract",
                )));
            };
            // A type already stored as `contract` declares it, as when the upgrade runs
            // again over its own result, is left as it is: there is nothing to rebuild. A
            // type stored as its typed definition, as state holds it from protocol version
            // 16, is told from one built from a schema by that schema's definition; two types
            // held in the same form are compared as they are, as before
            if stored_type.declares_the_same_as(new_type, platform_version) {
                continue;
            }
            if !deleting_its_subtree_deletes_everything(stored_type.as_ref())
                || !rebuilds_like_a_registration(new_type.as_ref())
            {
                return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                    "a rebuilt document type may keep no trees outside its own subtree",
                )));
            }
            original_contract
                .document_types_mut()
                .remove(*document_type_name);
            self.grove
                .delete(
                    contract_documents_path(&contract_id).as_ref(),
                    document_type_name.as_bytes(),
                    Some(DeleteOptions {
                        allow_deleting_non_empty_trees: true,
                        deleting_non_empty_trees_returns_error: false,
                        // Drive stores no backward-reference participants
                        backwards_references: BackwardsReferences::DontCheck,
                        ..Default::default()
                    }),
                    Some(transaction),
                    &platform_version.drive.grove_version,
                )
                .unwrap()
                .map_err(Error::from)?;
        }

        // A system contract, stored without storage flags
        let contract_element = Element::Item(
            serialize_contract_for_storage(contract, platform_version)?,
            None,
        );
        let mut drive_operations = vec![];
        self.update_contract_add_operations(
            contract_element,
            contract,
            &original_contract,
            block_info,
            &mut None,
            Some(transaction),
            &mut drive_operations,
            platform_version,
        )?;
        self.apply_batch_low_level_drive_operations(
            None,
            Some(transaction),
            drive_operations,
            &mut vec![],
            &platform_version.drive,
        )?;

        // As an update does, the block cache gets the rewritten contract, so no read in this
        // block falls back to the copy the global cache may hold
        let rebuilt_contract_fetch_info = self
            .fetch_contract_and_add_operations(
                contract_id,
                Some(&block_info.epoch),
                Some(transaction),
                &mut vec![],
                platform_version,
            )?
            .ok_or_else(|| {
                Error::Drive(DriveError::CorruptedCodeExecution(
                    "the rebuilt contract was just stored",
                ))
            })?;
        self.cache
            .data_contracts
            .insert_rewritten(rebuilt_contract_fetch_info, true);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::block_info::BlockInfo;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::document_type::accessors::{
        DocumentTypeV0Getters, DocumentTypeV2Getters,
    };
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;

    #[test]
    fn should_serve_the_rebuilt_contract_to_reads_in_the_block() {
        let platform_version_14 = PlatformVersion::get(14).expect("protocol version 14");
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(Some(platform_version_14));
        let dpns_v2 = load_system_data_contract(SystemDataContract::DPNS, platform_version_14)
            .expect("DPNS v2 loads");
        drive
            .apply_contract(
                &dpns_v2,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version_14,
            )
            .expect("DPNS v2 is stored");
        let dpns_id = dpns_v2.id().to_buffer();
        // A committed-state read at the block's protocol version puts DPNS v2 in the global
        // cache, where a read in the block would find it unless the rebuild keeps it from
        // falling back there
        drive
            .get_contract_with_fetch_info(dpns_id, true, None, platform_version)
            .expect("DPNS is read")
            .expect("DPNS is stored");
        let cached = drive
            .cache
            .data_contracts
            .get_parsed_under(dpns_id, true, platform_version)
            .expect("a read in the block would be served the cached DPNS v2");
        assert!(cached
            .contract
            .document_type_for_name("preorder")
            .expect("DPNS has a preorder type")
            .indexes()
            .contains_key("saltedHash"));

        let dpns_v3 = load_system_data_contract(SystemDataContract::DPNS, platform_version)
            .expect("DPNS v3 loads");
        let transaction = drive.grove.start_transaction();
        drive
            .apply_contract_rebuilding_document_types(
                &dpns_v3,
                &["preorder"],
                &BlockInfo::default(),
                &transaction,
                platform_version,
            )
            .expect("the preorder type is rebuilt");

        let read_in_block = drive
            .get_contract_with_fetch_info(dpns_id, false, Some(&transaction), platform_version)
            .expect("DPNS is read")
            .expect("DPNS is stored");
        let preorder = read_in_block
            .contract
            .document_type_for_name("preorder")
            .expect("DPNS has a preorder type");
        assert!(preorder.indexes().contains_key("ownerAndNameHash"));
        assert!(!preorder.indexes().contains_key("saltedHash"));
        assert_eq!(preorder.documents_ttl_seconds(), Some(3600));
    }

    /// A type already stored as the contract declares it is left as it is, so running the
    /// rebuild again over its own result changes nothing, a ttl type included
    #[test]
    fn should_leave_a_type_already_stored_as_declared() {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let dpns_v3 = load_system_data_contract(SystemDataContract::DPNS, platform_version)
            .expect("DPNS v3 loads");
        drive
            .apply_contract(
                &dpns_v3,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version,
            )
            .expect("DPNS v3 is stored");

        let transaction = drive.grove.start_transaction();
        drive
            .apply_contract_rebuilding_document_types(
                &dpns_v3,
                &["preorder"],
                &BlockInfo::default(),
                &transaction,
                platform_version,
            )
            .expect("a type stored as declared is left alone");
    }

    /// A stored type with a ttl keeps expiration entries beside its subtree, which deleting
    /// the subtree would leave behind, so it is not rebuilt into another declaration
    #[test]
    fn should_refuse_to_rebuild_a_stored_type_with_a_ttl() {
        use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
        use dpp::data_contract::DataContract;
        use dpp::platform_value::Value;

        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let dpns_v3 = load_system_data_contract(SystemDataContract::DPNS, platform_version)
            .expect("DPNS v3 loads");
        drive
            .apply_contract(
                &dpns_v3,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version,
            )
            .expect("DPNS v3 is stored");

        // The same contract with another preorder ttl
        let mut value = dpns_v3
            .to_value(platform_version)
            .expect("DPNS converts to a value");
        value
            .set_value_at_full_path("documentSchemas.preorder.ttl", Value::U32(7200))
            .expect("the preorder ttl is set");
        let other_ttl = DataContract::from_value(value, true, platform_version)
            .expect("the changed contract parses");

        let transaction = drive.grove.start_transaction();
        let error = drive
            .apply_contract_rebuilding_document_types(
                &other_ttl,
                &["preorder"],
                &BlockInfo::default(),
                &transaction,
                platform_version,
            )
            .expect_err("a stored type with a ttl is not rebuilt");
        assert!(
            error
                .to_string()
                .contains("a rebuilt document type may keep no trees outside its own subtree"),
            "got {error}"
        );
    }
}
