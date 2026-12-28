mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Removes the expired windows of `timeRange` indexes that declare a `ttl`, after the
    /// block's state transitions: at most `max_time_range_ttl_drops_per_block` trees and
    /// entries of the queue of windows, oldest first, the rest in later blocks. No query can
    /// address an expired window, so nothing a transition or a client reads changes. Nobody
    /// pays: each tree prepaid its removal when a write created it.
    ///
    /// # Parameters
    /// - `block_info`: the block being processed; its time decides what has expired.
    /// - `transaction`: the block's transaction.
    /// - `platform_version`: selects the method version; `None` before protocol version 16,
    ///   where the writes that follow remove expired windows.
    ///
    /// # Returns
    /// `Ok(())` once the expired windows this block removes are gone.
    pub(in crate::execution) fn drain_expired_time_range_windows(
        &self,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive_abci
            .methods
            .block_end
            .drain_expired_time_range_windows
        {
            None => Ok(()),
            Some(0) => {
                self.drain_expired_time_range_windows_v0(block_info, transaction, platform_version)
            }
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "drain_expired_time_range_windows".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::block::block_info::BlockInfo;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::document_type::DocumentPropertyType;
    use dpp::data_contract::DataContractFactory;
    use dpp::document::{Document, DocumentV0};
    use dpp::platform_value::{platform_value, Identifier, Value};
    use dpp::version::PlatformVersion;
    use drive::drive::document::time_range_ttl_windows::paths::time_range_ttl_windows_path;
    use drive::util::object_size_info::DocumentInfo::DocumentRefInfo;
    use drive::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
    use std::collections::BTreeMap;

    const HOUR_MS: u64 = 3_600_000;
    const CREATED_AT: u64 = 500_000 * HOUR_MS;

    /// Runs the block end two hours after a document was written under a grid of one-hour
    /// windows that live one hour, on a chain at `protocol_version`. Returns whether the
    /// document's window still stands, and whether the queue of windows is empty.
    fn runs_at(protocol_version: u32) -> (bool, bool) {
        let platform_version =
            PlatformVersion::get(protocol_version).expect("expected the platform version");
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(protocol_version)
            .build_with_mock_rpc()
            .set_genesis_state();
        let contract = DataContractFactory::new(protocol_version)
            .expect("expected a contract factory")
            .create_with_value_config(
                Identifier::from([61; 32]),
                0,
                platform_value!({ "post": {
                    "type": "object",
                    "properties": {
                        "tag": { "type": "string", "maxLength": 50, "position": 0 },
                    },
                    "indices": [{
                        "name": "trending",
                        "properties": [{ "$createdAt": "asc" }, { "tag": "asc" }],
                        "timeRange": {
                            "on": "$createdAt", "range": 3600, "step": 3600, "ttl": 3600,
                        },
                    }],
                    "required": ["$createdAt", "tag"],
                    "additionalProperties": false,
                }}),
                None,
                None,
            )
            .expect("expected the contract")
            .data_contract_owned();
        platform
            .drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version,
            )
            .expect("expected to apply the contract");
        let document = Document::V0(DocumentV0 {
            id: Identifier::from([1; 32]),
            owner_id: Identifier::from([62; 32]),
            properties: BTreeMap::from([("tag".to_string(), Value::Text("dash".to_string()))]),
            revision: Some(1),
            created_at: Some(CREATED_AT),
            ..Default::default()
        });
        platform
            .drive
            .add_document_for_contract(
                DocumentAndContractInfo {
                    owned_document_info: OwnedDocumentInfo {
                        document_info: DocumentRefInfo((&document, None)),
                        owner_id: None,
                    },
                    contract: &contract,
                    document_type: contract
                        .document_type_for_name("post")
                        .expect("expected the post type"),
                },
                false,
                BlockInfo::default_with_time(CREATED_AT),
                true,
                None,
                platform_version,
            )
            .expect("expected to add the document");

        // The window of the document, under the level of its grid.
        let window_stands = |transaction: &drive::grovedb::Transaction| {
            let contract_id = contract.id().to_buffer();
            let path: [&[u8]; 5] = [
                &[drive::drive::RootTree::DataContractDocuments as u8],
                &contract_id,
                &[1],
                b"post",
                b"$createdAt#3600#3600",
            ];
            platform
                .drive
                .grove
                .has_raw(
                    path.as_slice(),
                    &DocumentPropertyType::encode_date_timestamp(CREATED_AT),
                    Some(transaction),
                    &platform_version.drive.grove_version,
                )
                .unwrap()
                .expect("expected to look for the window")
        };

        let transaction = platform.drive.grove.start_transaction();
        assert!(window_stands(&transaction));
        // Two hours later the window, which lives one hour from its start, has expired.
        platform
            .drain_expired_time_range_windows(
                &BlockInfo::default_with_time(CREATED_AT + 2 * HOUR_MS),
                &transaction,
                platform_version,
            )
            .expect("expected the block end to run");
        let queue_is_empty = platform
            .drive
            .grove
            .is_empty_tree(
                time_range_ttl_windows_path().as_slice(),
                Some(&transaction),
                &platform_version.drive.grove_version,
            )
            .unwrap()
            .unwrap_or(true);
        (window_stands(&transaction), queue_is_empty)
    }

    #[test]
    fn should_remove_an_expired_window_at_the_end_of_a_block() {
        let (window_stands, queue_is_empty) = runs_at(PlatformVersion::latest().protocol_version);
        assert!(!window_stands, "the block end dropped the expired window");
        assert!(queue_is_empty, "and removed its entry from the queue");
    }

    #[test]
    fn should_leave_expired_windows_to_the_writes_at_protocol_version_15() {
        let (window_stands, _) = runs_at(15);
        assert!(
            window_stands,
            "the block end removes nothing: the next write of a document of the type does"
        );
    }
}
