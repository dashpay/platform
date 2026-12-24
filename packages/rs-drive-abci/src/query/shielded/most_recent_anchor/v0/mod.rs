use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::response_metadata::CheckpointUsed;
use crate::query::shielded::ShieldedPoolSelector;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_most_recent_shielded_anchor_request::GetMostRecentShieldedAnchorRequestV0;
use dapi_grpc::platform::v0::get_most_recent_shielded_anchor_response::{
    get_most_recent_shielded_anchor_response_v0, GetMostRecentShieldedAnchorResponseV0,
};
use dpp::check_validation_result_with_data;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use drive::util::grove_operations::GroveDBToUse;

impl<C> Platform<C> {
    /// Answer `getMostRecentShieldedAnchor` by reading the latest
    /// entry from the anchors-by-height index
    /// (`[..., "s", [96]]`) — a `limit 1` reverse query. The anchor
    /// is the value at the highest block-height key.
    ///
    /// Returns `[0; 32]` (mapped to `None` by the response decoder
    /// downstream) when the index is empty — the pool has never
    /// recorded an anchor yet on this chain.
    pub(super) fn query_most_recent_shielded_anchor_v0(
        &self,
        GetMostRecentShieldedAnchorRequestV0 { prove, token_id }: GetMostRecentShieldedAnchorRequestV0,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetMostRecentShieldedAnchorResponseV0>, Error> {
        // Protocol versions 1 through 13 select this generation as well, and the selector
        // leaves a request any of them can make untouched: `token_id` is absent there,
        // `from_request` maps that to the credit pool without consulting the version, the credit
        // pool's path is the same one this handler used to build inline, and
        // `validate_pool_exists` is a no-op for it. The query, the proof and the response
        // therefore all stay as they were. A `token_id` is refused outright below the version
        // that admits token pools.
        let pool = match ShieldedPoolSelector::from_request(token_id, platform_version) {
            Ok(pool) => pool,
            Err(error) => return Ok(QueryValidationResult::new_with_error(error)),
        };

        let response = if prove {
            let proof = check_validation_result_with_data!(self
                .drive
                .prove_latest_recorded_shielded_pool_anchor(
                    pool.anchors_by_height_path_vec(),
                    platform_version,
                ));

            let (grovedb_used, proof) = self.response_proof(
                platform_state,
                proof,
                GroveDBToUse::Current,
                platform_version,
            )?;

            GetMostRecentShieldedAnchorResponseV0 {
                result: Some(get_most_recent_shielded_anchor_response_v0::Result::Proof(
                    proof,
                )),
                metadata: Some(self.response_metadata(
                    platform_state,
                    grovedb_used,
                    platform_version,
                )?),
            }
        } else {
            check_validation_result_with_data!(
                pool.validate_pool_exists(&self.drive, platform_version)?
            );

            let anchor = self.drive.read_latest_recorded_shielded_pool_anchor(
                pool.anchors_by_height_path_vec(),
                None,
                platform_version,
            )?;

            // EMPTY-INDEX CONVENTION (see also
            // `Drive::verify_most_recent_shielded_anchor_v0`):
            //
            // The `Anchor`/`Proof` `oneof` in the gRPC response has
            // no third "absent" variant, so the proven and non-proven
            // branches encode "no anchor recorded yet" differently:
            //
            //   * Non-proven (this branch) — return
            //     `Anchor(vec![0u8; 32])`. Callers treat the all-zero
            //     anchor as "absent." Carries over from the
            //     pre-`[7]`-removal behaviour where the slot was
            //     initialised to `[0; 32]`; kept for wire-format
            //     compatibility.
            //   * Proven — return the GroveDB proof. The SDK runs
            //     `verify_most_recent_shielded_anchor_v0` against
            //     the same `limit 1` reverse `PathQuery`, which
            //     returns `Ok(None)` when the index is empty.
            //
            // If a future protocol revision extends the response
            // with an explicit absent variant, drop the
            // all-zero sentinel here in lock-step with both
            // the verifier and the SDK decoder.
            let anchor_bytes = anchor.unwrap_or_default().to_vec();

            GetMostRecentShieldedAnchorResponseV0 {
                result: Some(get_most_recent_shielded_anchor_response_v0::Result::Anchor(
                    anchor_bytes,
                )),
                metadata: Some(self.response_metadata(
                    platform_state,
                    CheckpointUsed::Current,
                    platform_version,
                )?),
            }
        };

        Ok(QueryValidationResult::new_with_data(response))
    }
}
