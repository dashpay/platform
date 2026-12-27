use crate::drive::credit_pools::epochs::paths::{decode_epoch_index_key, epoch_key_from_path};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::block::epoch::EpochIndex;
use dpp::util::deserializer::ProtocolVersion;
use grovedb::query_result_type::QueryResultType;
use grovedb::{Element, PathQuery, SizedQuery, TransactionArg};
use std::collections::BTreeMap;

use crate::drive::credit_pools::epochs::epoch_key_constants::KEY_PROTOCOL_VERSION;
use crate::drive::credit_pools::pools_vec_path;
use crate::error::query::QuerySyntaxError;
use crate::util::common::epoch_queries::epochs_from;
use dpp::version::PlatformVersion;

impl Drive {
    pub(super) fn get_epochs_protocol_versions_v1(
        &self,
        start_epoch_index: u16,
        count: Option<u16>,
        ascending: bool,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<EpochIndex, ProtocolVersion>, Error> {
        if let Some(count) = count {
            if count > 16383 {
                return Err(Error::Query(QuerySyntaxError::InvalidLimit(format!(
                    "get_epochs_protocol_versions_v1 count too high {}",
                    count
                ))));
            }
        }
        let mut query = epochs_from(start_epoch_index, ascending)?;
        query.set_subquery_path(vec![KEY_PROTOCOL_VERSION.to_vec()]);
        let path_query = PathQuery::new(pools_vec_path(), SizedQuery::new(query, count, None));

        let results = self
            .grove_get_path_query(
                &path_query,
                transaction,
                QueryResultType::QueryPathKeyElementTrioResultType,
                &mut vec![],
                &platform_version.drive,
            )?
            .0;

        let mut map: BTreeMap<EpochIndex, ProtocolVersion> = BTreeMap::default();

        for (path, _, protocol_version_element) in results.to_path_key_elements() {
            let Some(epoch_key) = epoch_key_from_path(&path) else {
                continue;
            };
            let epoch_index = decode_epoch_index_key(epoch_key)?;
            let Element::Item(encoded_protocol_version, _) = protocol_version_element else {
                return Err(Error::Drive(DriveError::UnexpectedElementType(
                    "protocol version must be an item",
                )));
            };

            let protocol_version_bytes: [u8; 4] = encoded_protocol_version
                .as_slice()
                .try_into()
                .map_err(|_| {
                    Error::Drive(DriveError::CorruptedSerialization(
                        "protocol version must be 4 bytes for a u32".to_string(),
                    ))
                })?;

            let protocol_version = u32::from_be_bytes(protocol_version_bytes);

            map.insert(epoch_index, protocol_version);
        }
        Ok(map)
    }
}
