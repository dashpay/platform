use crate::drive::credit_pools::epochs::epoch_key_constants::{
    KEY_FEE_MULTIPLIER, KEY_PROTOCOL_VERSION, KEY_START_BLOCK_CORE_HEIGHT, KEY_START_BLOCK_HEIGHT,
    KEY_START_TIME,
};
use crate::drive::credit_pools::epochs::paths::{decode_epoch_index_key, epoch_key_from_path};
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::block::extended_epoch_info::v0::ExtendedEpochInfoV0;
use dpp::block::extended_epoch_info::ExtendedEpochInfo;
use grovedb::query_result_type::PathKeyOptionalElementTrio;
use grovedb::Element;
use indexmap::IndexMap;
use std::collections::BTreeMap;

fn field_bytes<const N: usize>(
    field: &Option<Element>,
    name: &'static str,
) -> Result<[u8; N], Error> {
    let Some(Element::Item(bytes, _)) = field else {
        return Err(Error::Drive(DriveError::UnexpectedElementType(name)));
    };
    bytes.as_slice().try_into().map_err(|_| {
        Error::Drive(DriveError::CorruptedSerialization(format!(
            "epoch info field must contain {N} bytes ({name})"
        )))
    })
}

/// The epochs of `rows`, in the order the rows name them, which is the order the query walks.
/// Started epochs have all five fields. Preallocated trees may have only a subset.
pub(crate) fn decode_epoch_infos(
    rows: impl IntoIterator<Item = PathKeyOptionalElementTrio>,
) -> Result<Vec<ExtendedEpochInfo>, Error> {
    let mut epochs = IndexMap::new();
    for (path, key, element) in rows {
        let Some(epoch_key) = epoch_key_from_path(&path) else {
            continue;
        };
        epochs
            .entry(decode_epoch_index_key(epoch_key)?)
            .or_insert_with(BTreeMap::new)
            .insert(key, element);
    }
    let mut infos = Vec::with_capacity(epochs.len());
    for (index, fields) in epochs {
        let (Some(time), Some(height), Some(core_height), Some(multiplier), Some(version)) = (
            fields.get(KEY_START_TIME.as_slice()),
            fields.get(KEY_START_BLOCK_HEIGHT.as_slice()),
            fields.get(KEY_START_BLOCK_CORE_HEIGHT.as_slice()),
            fields.get(KEY_FEE_MULTIPLIER.as_slice()),
            fields.get(KEY_PROTOCOL_VERSION.as_slice()),
        ) else {
            continue;
        };
        infos.push(
            ExtendedEpochInfoV0 {
                index,
                first_block_time: u64::from_be_bytes(field_bytes(
                    time,
                    "start time must be an item",
                )?),
                first_block_height: u64::from_be_bytes(field_bytes(
                    height,
                    "start height must be an item",
                )?),
                first_core_block_height: u32::from_be_bytes(field_bytes(
                    core_height,
                    "start core height must be an item",
                )?),
                fee_multiplier_permille: u64::from_be_bytes(field_bytes(
                    multiplier,
                    "fee multiplier must be an item",
                )?),
                protocol_version: u32::from_be_bytes(field_bytes(
                    version,
                    "protocol version must be an item",
                )?),
            }
            .into(),
        );
    }
    Ok(infos)
}
