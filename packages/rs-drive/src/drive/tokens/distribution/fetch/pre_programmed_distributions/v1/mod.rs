use crate::drive::tokens::distribution::queries::QueryPreProgrammedDistributionStartAt;
use crate::drive::tokens::paths::token_pre_programmed_distributions_identity_last_claimed_time_path_vec;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use dpp::balances::credits::TokenAmount;
use dpp::identifier::Identifier;
use dpp::identity::TimestampMillis;
use grovedb::query_result_type::{QueryResultElement, QueryResultType};
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

impl Drive {
    /// Fetches the pre‑programmed distributions for a token, leaving out the token's last
    /// claims.
    ///
    /// Version 0 read every item of the query and refused the items of the token's last-claim
    /// tree, which sits beside the release times under the 1-byte key
    /// `TOKEN_PRE_PROGRAMMED_DISTRIBUTIONS_FOR_IDENTITIES_LAST_CLAIM_KEY`, as a time key that is
    /// not 8 bytes. This version runs the same query and leaves out the items whose path is
    /// exactly that tree; any other key that is not 8 bytes is still refused.
    ///
    /// The result maps each release time (`TimestampMillis`, read from the item's parent key as
    /// 8 big-endian bytes) to the amount (`TokenAmount`) each recipient (`Identifier`) receives
    /// then.
    ///
    /// # Parameters
    ///
    /// - `token_id`: The 32‑byte identifier for the token.
    /// - `start_at`: Where the page starts.
    /// - `limit`: The page's limit. The last-claim items count toward it, as they do in the
    ///   proof of the same query; they sort after every release time before `0xC0` followed by
    ///   7 zero bytes (about 438 million years in milliseconds). Release times are not bounded,
    ///   so a release at or after that point sorts after the last-claim items, and a page that
    ///   reaches it can hold fewer release entries than its limit while later ones remain.
    /// - `drive_operations`: A mutable vector to accumulate low-level drive operations.
    /// - `transaction`: The current GroveDB transaction.
    /// - `platform_version`: The platform version to use.
    ///
    /// # Returns
    ///
    /// A `Result` containing a nested `BTreeMap` on success or an `Error` on failure.
    pub(super) fn fetch_token_pre_programmed_distributions_operations_v1(
        &self,
        token_id: [u8; 32],
        start_at: Option<QueryPreProgrammedDistributionStartAt>,
        limit: Option<u16>,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<TimestampMillis, BTreeMap<Identifier, TokenAmount>>, Error> {
        let path_query = Drive::pre_programmed_distributions_query(token_id, start_at, limit);

        let results = self
            .grove_get_raw_path_query(
                &path_query,
                transaction,
                QueryResultType::QueryPathKeyElementTrioResultType,
                drive_operations,
                &platform_version.drive,
            )?
            .0;

        let last_claim_path =
            token_pre_programmed_distributions_identity_last_claimed_time_path_vec(token_id);

        let mut map: BTreeMap<TimestampMillis, BTreeMap<Identifier, TokenAmount>> = BTreeMap::new();

        for result_item in results.elements.into_iter() {
            if let QueryResultElement::PathKeyElementTrioResultItem((mut path, key, element)) =
                result_item
            {
                if path == last_claim_path {
                    continue;
                }
                if let Some(last) = path.pop() {
                    if last.len() != 8 {
                        return Err(Error::Drive(DriveError::CorruptedDriveState(
                            format!("time key in pre-programmed distributions is not 8 bytes, got {} bytes instead", last.len()),
                        )));
                    }
                    let mut time_bytes = [0u8; 8];
                    time_bytes.copy_from_slice(last.as_slice());
                    let time = TimestampMillis::from_be_bytes(time_bytes);
                    let recipient = Identifier::from_bytes(key.as_slice())?;
                    let sum_item = element.as_sum_item_value()?;
                    if sum_item < 0 {
                        return Err(Error::Drive(DriveError::CorruptedDriveState(
                            "negative token amount in pre-programmed distribution".to_string(),
                        )));
                    }
                    let token_amount: TokenAmount = sum_item as TokenAmount;
                    map.entry(time).or_default().insert(recipient, token_amount);
                }
            }
        }

        Ok(map)
    }
}
