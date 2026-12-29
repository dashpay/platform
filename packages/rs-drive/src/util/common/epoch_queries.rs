#[cfg(feature = "server")]
use crate::drive::credit_pools::epochs::epoch_key_constants::{
    KEY_FEE_MULTIPLIER, KEY_PROTOCOL_VERSION, KEY_START_BLOCK_CORE_HEIGHT, KEY_START_BLOCK_HEIGHT,
    KEY_START_TIME,
};
use crate::drive::credit_pools::epochs::paths::encode_epoch_index_key;
#[cfg(feature = "server")]
use crate::drive::credit_pools::pools_vec_path;
use crate::drive::Drive;
use crate::error::query::QuerySyntaxError;
use crate::error::Error;
#[cfg(feature = "server")]
use crate::query::Query;
use crate::query::QueryItem;
use dpp::block::epoch::EpochIndex;
#[cfg(feature = "server")]
use dpp::block::epoch::EPOCH_KEY_OFFSET;
#[cfg(feature = "server")]
use dpp::ProtocolError;
use grovedb::PathQuery;
#[cfg(feature = "server")]
use grovedb::SizedQuery;

pub(crate) fn epoch_info_limit(count: u16) -> Result<u16, Error> {
    count.checked_mul(5).ok_or_else(|| {
        Error::Query(QuerySyntaxError::InvalidLimit(format!(
            "epoch info count too high {count}"
        )))
    })
}

// A one-byte key sorts immediately before the two-byte keys with that prefix.
// Keep it out of the query so it cannot consume a row of the storage limit.
#[cfg(feature = "server")]
pub(crate) fn epoch_range_query(first: u16, last: u16, ascending: bool) -> Query {
    let mut query = Query::new_with_direction(ascending);
    let [first_prefix, _] = first.to_be_bytes();
    let [last_prefix, _] = last.to_be_bytes();
    for prefix in first_prefix..=last_prefix {
        let low = first.max(u16::from_be_bytes([prefix, 0]));
        let high = last.min(u16::from_be_bytes([prefix, u8::MAX]));
        query.items.push(QueryItem::RangeInclusive(
            low.to_be_bytes().to_vec()..=high.to_be_bytes().to_vec(),
        ));
    }
    query
}

#[cfg(feature = "server")]
pub(crate) fn epochs_from(start: EpochIndex, ascending: bool) -> Result<Query, Error> {
    let index_with_offset = start
        .checked_add(EPOCH_KEY_OFFSET)
        .ok_or(ProtocolError::Overflow("stored epoch index too high"))?;
    Ok(if ascending {
        epoch_range_query(index_with_offset, u16::MAX, true)
    } else {
        epoch_range_query(EPOCH_KEY_OFFSET, index_with_offset, false)
    })
}

#[cfg(feature = "server")]
pub(crate) fn epoch_infos_query(
    start: EpochIndex,
    count: u16,
    ascending: bool,
) -> Result<PathQuery, Error> {
    let limit = epoch_info_limit(count)?;
    let mut query = epochs_from(start, ascending)?;
    let mut fields = Query::new();
    fields.insert_keys(vec![
        KEY_START_TIME.to_vec(),
        KEY_START_BLOCK_HEIGHT.to_vec(),
        KEY_START_BLOCK_CORE_HEIGHT.to_vec(),
        KEY_FEE_MULTIPLIER.to_vec(),
        KEY_PROTOCOL_VERSION.to_vec(),
    ]);
    query.set_subquery(fields);
    Ok(PathQuery::new(
        pools_vec_path(),
        SizedQuery::new(query, Some(limit), None),
    ))
}

/// Preserve the requested endpoints and exclude the one-byte keys between them.
pub(crate) fn finalized_epoch_infos_query(
    start: EpochIndex,
    include_start: bool,
    end: EpochIndex,
    include_end: bool,
    limit: u16,
) -> Result<Option<PathQuery>, Error> {
    // Keep each inclusion flag with its endpoint when ordering the keys for GroveDB.
    let ascending = start <= end;
    let (low, include_low, high, include_high) = if ascending {
        (start, include_start, end, include_end)
    } else {
        (end, include_end, start, include_start)
    };
    let Some(mut path_query) =
        Drive::finalized_epoch_infos_query(low, include_low, high, include_high, limit)?
    else {
        return Ok(None);
    };
    path_query.query.query.left_to_right = ascending;
    let [first_prefix, _] = encode_epoch_index_key(low)?;
    let [last_prefix, _] = encode_epoch_index_key(high)?;
    if first_prefix < last_prefix {
        let root_keys = (first_prefix + 1..=last_prefix)
            .map(|prefix| QueryItem::Key(vec![prefix]))
            .collect();
        let items = &mut path_query.query.query.items;
        *items = QueryItem::intersect_many_ordered(items, root_keys)
            .ours
            .unwrap_or_default();
    }
    Ok(Some(path_query))
}
