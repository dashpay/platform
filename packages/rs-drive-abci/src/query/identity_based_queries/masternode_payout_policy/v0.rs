use crate::error::{query::QueryError, Error};
use crate::platform_types::{platform::Platform, platform_state::PlatformState};
use crate::query::{response_metadata::CheckpointUsed, QueryValidationResult};
use dapi_grpc::platform::v0::get_masternode_payout_policy_request::GetMasternodePayoutPolicyRequestV0;
use dapi_grpc::platform::v0::get_masternode_payout_policy_response::{
    get_masternode_payout_policy_response_v0::{Enrollment, Entry, Result as ResponseResult},
    GetMasternodePayoutPolicyResponseV0,
};
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use drive::util::grove_operations::GroveDBToUse;

impl<C> Platform<C> {
    pub(super) fn query_masternode_payout_policy_v0(
        &self,
        request: GetMasternodePayoutPolicyRequestV0,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetMasternodePayoutPolicyResponseV0>, Error> {
        let Ok(owner) = Identifier::try_from(request.owner_id) else {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::InvalidArgument("owner_id must be a 32-byte identifier".to_string()),
            ));
        };
        let result = if request.prove {
            let proof = self
                .drive
                .prove_masternode_payout_policy(&owner, platform_version)?;
            ResponseResult::Proof(
                self.response_proof_v0(platform_state, proof, GroveDBToUse::Current)?
                    .1,
            )
        } else {
            let policy =
                self.drive
                    .fetch_masternode_payout_policy(&owner, None, platform_version)?;
            let entries = policy
                .map(|policy| {
                    policy
                        .entries()
                        .iter()
                        .map(|entry| Entry {
                            script: entry.script.to_bytes(),
                            share_bps: u32::from(entry.share_bps),
                        })
                        .collect()
                })
                .unwrap_or_default();
            ResponseResult::Enrollment(Enrollment { entries })
        };
        Ok(QueryValidationResult::new_with_data(
            GetMasternodePayoutPolicyResponseV0 {
                result: Some(result),
                metadata: Some(self.response_metadata_v0(platform_state, CheckpointUsed::Current)),
            },
        ))
    }
}
