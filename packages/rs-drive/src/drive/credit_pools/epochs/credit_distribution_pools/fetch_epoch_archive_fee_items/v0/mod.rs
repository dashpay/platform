use crate::drive::credit_pools::decode_archive_fee_sum_item::decode_archive_fee_sum_item;
use crate::drive::credit_pools::epochs::epoch_key_constants::KEY_POOL_ARCHIVE_FEES;
use crate::drive::credit_pools::epochs::paths::{
    decode_epoch_index_key, encode_epoch_index_key, epoch_key_from_path,
};
use crate::drive::credit_pools::pools_vec_path;
use crate::drive::Drive;
use crate::error::Error;
use dpp::block::epoch::EpochIndex;
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use grovedb::query_result_type::QueryResultType;
use grovedb::{PathQuery, Query, TransactionArg};
use std::collections::BTreeMap;

impl Drive {
    #[inline(always)]
    pub(super) fn fetch_epoch_archive_fee_items_v0(
        &self,
        min_epoch: EpochIndex,
        max_epoch: EpochIndex,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<EpochIndex, Credits>, Error> {
        if min_epoch > max_epoch {
            return Ok(BTreeMap::new());
        }
        let mut shares = Query::new();
        shares.insert_key(KEY_POOL_ARCHIVE_FEES.to_vec());
        let mut epochs = Query::new();
        epochs.insert_range_inclusive(
            encode_epoch_index_key(min_epoch)?.to_vec()
                ..=encode_epoch_index_key(max_epoch)?.to_vec(),
        );
        epochs.set_subquery(shares);
        let (rows, _) = self.grove_get_raw_path_query(
            &PathQuery::new_unsized(pools_vec_path(), epochs),
            transaction,
            QueryResultType::QueryPathKeyElementTrioResultType,
            &mut vec![],
            &platform_version.drive,
        )?;

        let mut balances = BTreeMap::new();
        for (path, key, element) in rows.to_path_key_elements() {
            let Some(epoch_key) = epoch_key_from_path(&path) else {
                continue;
            };
            if key != KEY_POOL_ARCHIVE_FEES {
                continue;
            }
            let credits = decode_archive_fee_sum_item(element)?;
            balances.insert(decode_epoch_index_key(epoch_key)?, credits);
        }
        Ok(balances)
    }
}
