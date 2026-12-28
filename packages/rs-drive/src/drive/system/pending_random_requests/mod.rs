//! The random values the last block asked its seed for, kept in one item of `Misc` until the
//! next block draws them (protocol version 17).

mod delete_pending_random_requests;
mod fetch_pending_random_requests;
mod store_pending_random_requests;

use crate::drive::document::draw_random_document_properties::RandomDocumentRequest;
use crate::error::drive::DriveError;
use crate::error::Error;
use bincode::config::{BigEndian, Configuration};
use bincode::{config, Decode, Encode};
use dpp::block::block_info::BlockInfo;
use dpp::util::deserializer::ProtocolVersion;

/// The `Misc` key holding the random requests the next block draws
pub const PENDING_RANDOM_REQUESTS_KEY: &[u8; 15] = b"random_requests";

const ENCODING: Configuration<BigEndian> = config::standard().with_big_endian();

/// What a block asked its random seed for, with what the draw needs of that block. The next
/// block draws it before it changes anything else, as the block that asked would have: with its
/// block info and at its protocol version.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub enum PendingRandomRequests {
    /// Protocol version 17: document properties
    V0(PendingRandomRequestsV0),
}

/// The first form of [`PendingRandomRequests`].
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct PendingRandomRequestsV0 {
    /// The block that asked
    pub block_info: BlockInfo,
    /// The protocol version that block ran at
    pub protocol_version: ProtocolVersion,
    /// The documents it created with values to draw, in the order it created them
    pub documents: Vec<RandomDocumentRequest>,
}

impl PendingRandomRequests {
    fn to_bytes(&self) -> Result<Vec<u8>, Error> {
        bincode::encode_to_vec(self, ENCODING).map_err(|error| {
            Error::Drive(DriveError::CorruptedSerialization(format!(
                "pending random requests do not serialize: {error}"
            )))
        })
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let corrupted = |reason: String| {
            Error::Drive(DriveError::CorruptedSerialization(format!(
                "stored pending random requests do not deserialize: {reason}"
            )))
        };
        let (requests, read) = bincode::decode_from_slice(bytes, ENCODING)
            .map_err(|error| corrupted(error.to_string()))?;
        if read != bytes.len() {
            return Err(corrupted("bytes are left over".to_string()));
        }
        Ok(requests)
    }
}

#[cfg(test)]
mod tests {
    use super::{PendingRandomRequests, PendingRandomRequestsV0, PENDING_RANDOM_REQUESTS_KEY};
    use crate::drive::document::draw_random_document_properties::RandomDocumentRequest;
    use crate::drive::system::{misc_path, misc_path_vec};
    use crate::drive::Drive;
    use crate::error::drive::DriveError;
    use crate::error::Error;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::block_info::BlockInfo;
    use dpp::block::epoch::Epoch;
    use dpp::version::PlatformVersion;
    use grovedb::query_result_type::QueryResultType;
    use grovedb::{Element, PathQuery, Query};

    fn requests(documents: u8) -> PendingRandomRequests {
        PendingRandomRequests::V0(PendingRandomRequestsV0 {
            block_info: BlockInfo {
                time_ms: 1_700_000_000_000,
                height: 42,
                core_height: 1_000,
                epoch: Epoch::new(3).expect("an epoch"),
            },
            protocol_version: 17,
            documents: (0..documents)
                .map(|marker| RandomDocumentRequest {
                    contract_id: [9; 32].into(),
                    document_type_name: "card".to_string(),
                    document_id: [marker; 32].into(),
                })
                .collect(),
        })
    }

    fn misc(drive: &Drive, platform_version: &PlatformVersion) -> Vec<(Vec<u8>, Element)> {
        let query = PathQuery::new_unsized(misc_path_vec(), Query::new_range_full());
        let (found, _) = drive
            .grove_get_raw_path_query(
                &query,
                None,
                QueryResultType::QueryKeyElementPairResultType,
                &mut vec![],
                &platform_version.drive,
            )
            .expect("the items read");
        found.to_key_elements()
    }

    #[test]
    fn should_hold_one_blocks_requests_until_they_are_deleted() {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let fetch = |drive: &Drive| {
            drive
                .fetch_pending_random_requests(None, platform_version)
                .expect("the item reads")
        };
        let before = misc(&drive, platform_version);
        assert_eq!(fetch(&drive), None);

        drive
            .store_pending_random_requests(&requests(2), None, platform_version)
            .expect("the item is written");
        assert_eq!(fetch(&drive), Some(requests(2)));
        // Requests nobody drew cannot be replaced
        assert!(matches!(
            drive.store_pending_random_requests(&requests(1), None, platform_version),
            Err(Error::Drive(DriveError::CorruptedCodeExecution(_)))
        ));
        assert_eq!(fetch(&drive), Some(requests(2)));

        drive
            .delete_pending_random_requests(None, platform_version)
            .expect("the item is deleted");
        assert_eq!(fetch(&drive), None);
        assert_eq!(misc(&drive, platform_version), before);
    }

    /// The bytes are part of the state every node agrees on.
    #[test]
    fn should_keep_the_stored_form() {
        let mut expected = vec![0];
        expected.extend([253, 0, 0, 1, 139, 207, 229, 104, 0]);
        expected.push(42);
        expected.extend([251, 3, 232]);
        expected.push(3);
        expected.push(17);
        expected.push(1);
        expected.extend([9; 32]);
        expected.push(4);
        expected.extend(b"card");
        expected.extend([0; 32]);
        assert_eq!(requests(1).to_bytes().expect("serializes"), expected);
    }

    #[test]
    fn should_refuse_stored_bytes_that_are_not_requests() {
        let platform_version = PlatformVersion::latest();
        let mut longer = requests(1).to_bytes().expect("serializes");
        longer.push(0);
        for bytes in [vec![1], longer] {
            let drive = setup_drive_with_initial_state_structure(Some(platform_version));
            drive
                .grove_insert(
                    (&misc_path()).into(),
                    PENDING_RANDOM_REQUESTS_KEY,
                    Element::Item(bytes, None),
                    None,
                    None,
                    &mut vec![],
                    &platform_version.drive,
                )
                .expect("the malformed item is written");
            assert!(matches!(
                drive.fetch_pending_random_requests(None, platform_version),
                Err(Error::Drive(DriveError::CorruptedSerialization(_)))
            ));
        }
    }

    #[test]
    fn should_not_be_active_before_protocol_version_17() {
        let platform_version = PlatformVersion::get(16).expect("protocol version 16");
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        assert!(matches!(
            drive.store_pending_random_requests(&requests(1), None, platform_version),
            Err(Error::Drive(DriveError::VersionNotActive { .. }))
        ));
        assert!(matches!(
            drive.fetch_pending_random_requests(None, platform_version),
            Err(Error::Drive(DriveError::VersionNotActive { .. }))
        ));
        assert!(matches!(
            drive.delete_pending_random_requests(None, platform_version),
            Err(Error::Drive(DriveError::VersionNotActive { .. }))
        ));
    }
}
