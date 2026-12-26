use crate::drive::shielded::paths::{
    shielded_credit_pool_anchors_by_height_path_vec, shielded_credit_pool_anchors_path,
    token_shielded_pool_anchors_by_height_path_vec, token_shielded_pool_anchors_path,
};
use crate::drive::system::block_schedule::BlockMarks;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::util::grove_operations::DirectQueryType;
use dpp::version::PlatformVersion;
use grovedb::query_result_type::QueryResultType;
use grovedb::{PathQuery, Query, QueryItem, SizedQuery};

impl Drive {
    /// Whether a shielded pool has an anchor and no block up to a height can prune it, as far as
    /// the last committed state tells. Only for what a proposer puts into an order: it is no rule.
    ///
    /// # Parameters
    /// - `token_id`: The token of the pool, or nothing for the credit pool
    /// - `anchor`: The anchor
    /// - `until`: The height, and for how many blocks a pool keeps an anchor that was replaced
    /// - `marks`: The blocks whose first anchors stay for longer. The oldest may go any time.
    /// - `platform_version`: The platform version
    pub fn has_pool_anchor_until(
        &self,
        token_id: Option<&[u8; 32]>,
        anchor: &[u8; 32],
        (until, retained_blocks): (u64, u64),
        marks: Option<&BlockMarks>,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        let (credit_path, token_path);
        let anchors_path: &[&[u8]] = match token_id {
            None => {
                credit_path = shielded_credit_pool_anchors_path();
                &credit_path
            }
            Some(token_id) => {
                token_path = token_shielded_pool_anchors_path(token_id);
                &token_path
            }
        };
        let recorded_at = self.grove_get_raw_item(
            anchors_path.into(),
            anchor,
            DirectQueryType::StatefulDirectQuery,
            None,
            &mut vec![],
            &platform_version.drive,
        );
        let recorded_at = match recorded_at {
            Ok(recorded_at) => recorded_at,
            Err(Error::GroveDB(error)) if is_missing(&error) => return Ok(false),
            Err(error) => return Err(error),
        };
        let mut query = Query::new_single_query_item(QueryItem::RangeAfter(recorded_at.clone()..));
        query.left_to_right = true;
        let path = match token_id {
            None => shielded_credit_pool_anchors_by_height_path_vec(),
            Some(token_id) => token_shielded_pool_anchors_by_height_path_vec(*token_id),
        };
        let path_query = PathQuery::new(path, SizedQuery::new(query, Some(1), None));
        let (next, _) = self.grove_get_raw_path_query(
            &path_query,
            None,
            QueryResultType::QueryKeyElementPairResultType,
            &mut vec![],
            &platform_version.drive,
        )?;
        let Some((replaced_at, _)) = next.to_key_elements().into_iter().next() else {
            // The newest one always stays.
            return Ok(true);
        };
        let (recorded_at, replaced_at) = (height(&recorded_at)?, height(&replaced_at)?);
        Ok(replaced_at.saturating_add(retained_blocks) >= until
            || marks.is_some_and(|marks| {
                let first = marks.first_height().unwrap_or_default().max(recorded_at);
                marks.is_any_after_and_until(first, replaced_at)
            }))
    }
}

fn is_missing(error: &grovedb::Error) -> bool {
    matches!(
        error,
        grovedb::Error::PathKeyNotFound(_)
            | grovedb::Error::PathNotFound(_)
            | grovedb::Error::PathParentLayerNotFound(_)
    )
}

fn height(bytes: &[u8]) -> Result<u64, Error> {
    let bytes = bytes.try_into().map_err(|_| {
        Error::Drive(DriveError::CorruptedDriveState(
            "the height of an anchor is no height".to_string(),
        ))
    })?;
    Ok(u64::from_be_bytes(bytes))
}
