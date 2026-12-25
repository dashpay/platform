mod v0;
mod v1;

use crate::drive::tokens::distribution::queries::QueryPreProgrammedDistributionStartAt;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use dpp::balances::credits::TokenAmount;
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;
use std::collections::BTreeMap;

impl Drive {
    /// Fetches the pre‑programmed distributions for a token, using the appropriate versioned method.
    ///
    /// This method queries the pre‑programmed distributions tree at the path
    /// `token_pre_programmed_distributions_path_vec(token_id)`. It constructs a nested mapping where:
    ///
    /// - **Outer keys:** Timestamps (`TimestampMillis`) representing each distribution time.
    /// - **Inner keys:** Recipient identifiers (`Identifier`).
    /// - **Values:** Token amounts (`TokenAmount`).
    ///
    /// The method dispatches to the correct versioned implementation based on the `platform_version`.
    ///
    /// # Parameters
    ///
    /// - `token_id`: The 32‑byte identifier for the token.
    /// - `transaction`: The current GroveDB transaction.
    /// - `platform_version`: The platform version to determine the method variant.
    ///
    /// # Returns
    ///
    /// A `Result` containing a nested `BTreeMap` on success or an `Error` on failure.
    pub fn fetch_token_pre_programmed_distributions(
        &self,
        token_id: [u8; 32],
        start_at: Option<QueryPreProgrammedDistributionStartAt>,
        limit: Option<u16>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<dpp::prelude::TimestampMillis, BTreeMap<Identifier, TokenAmount>>, Error>
    {
        self.fetch_token_pre_programmed_distributions_operations(
            token_id,
            start_at,
            limit,
            &mut vec![],
            transaction,
            platform_version,
        )
    }
    /// Fetches the pre‑programmed distributions for a token, using the appropriate versioned method.
    ///
    /// This method queries the pre‑programmed distributions tree at the path
    /// `token_pre_programmed_distributions_path_vec(token_id)`. It constructs a nested mapping where:
    ///
    /// - **Outer keys:** Timestamps (`TimestampMillis`) representing each distribution time.
    /// - **Inner keys:** Recipient identifiers (`Identifier`).
    /// - **Values:** Token amounts (`TokenAmount`).
    ///
    /// The method dispatches to the correct versioned implementation based on the `platform_version`.
    ///
    /// # Parameters
    ///
    /// - `token_id`: The 32‑byte identifier for the token.
    /// - `drive_operations`: A mutable vector to accumulate low-level drive operations.
    /// - `transaction`: The current GroveDB transaction.
    /// - `platform_version`: The platform version to determine the method variant.
    ///
    /// # Returns
    ///
    /// A `Result` containing a nested `BTreeMap` on success or an `Error` on failure.
    ///
    /// # Versions
    ///
    /// - 0: refuses a token one of whose recipients has claimed, as the query also reads the
    ///   token's last-claim tree, whose key is not a release time.
    /// - 1: runs the same query and leaves the last-claim tree's items out of the result.
    pub(crate) fn fetch_token_pre_programmed_distributions_operations(
        &self,
        token_id: [u8; 32],
        start_at: Option<QueryPreProgrammedDistributionStartAt>,
        limit: Option<u16>,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<dpp::prelude::TimestampMillis, BTreeMap<Identifier, TokenAmount>>, Error>
    {
        match platform_version
            .drive
            .methods
            .token
            .fetch
            .pre_programmed_distributions
        {
            0 => self.fetch_token_pre_programmed_distributions_operations_v0(
                token_id,
                start_at,
                limit,
                drive_operations,
                transaction,
                platform_version,
            ),
            1 => self.fetch_token_pre_programmed_distributions_operations_v1(
                token_id,
                start_at,
                limit,
                drive_operations,
                transaction,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_token_pre_programmed_distributions_operations".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
