//! Verification of the authenticated masternode payout policy query.

use crate::error::MapGroveDbError;
use crate::types::masternode_payout_policy::MasternodePayoutPolicy;
use crate::verify::{supported_grovedb_proof_bytes, verify_tenderdash_proof};
use crate::{ContextProvider, Error, FromProof};
use dapi_grpc::platform::v0::{
    get_masternode_payout_policy_request, GetMasternodePayoutPolicyRequest,
    GetMasternodePayoutPolicyResponse, Proof, ResponseMetadata,
};
use dapi_grpc::platform::VersionedGrpcResponse;
use dpp::dashcore::Network;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use drive::drive::Drive;

impl FromProof<GetMasternodePayoutPolicyRequest> for MasternodePayoutPolicy {
    type Request = GetMasternodePayoutPolicyRequest;
    type Response = GetMasternodePayoutPolicyResponse;

    fn maybe_from_proof_with_metadata<'a, I: Into<Self::Request>, O: Into<Self::Response>>(
        request: I,
        response: O,
        _network: Network,
        platform_version: &PlatformVersion,
        provider: &'a dyn ContextProvider,
    ) -> Result<(Option<Self>, ResponseMetadata, Proof), Error>
    where
        Self: Sized + 'a,
    {
        let get_masternode_payout_policy_request::Version::V0(request) =
            request.into().version.ok_or(Error::EmptyVersion)?;
        let owner = Identifier::try_from(request.owner_id).map_err(|_| Error::RequestError {
            error: "owner_id must be a 32-byte identifier".to_string(),
        })?;
        let response = response.into();
        let metadata = response
            .metadata()
            .or(Err(Error::EmptyResponseMetadata))?
            .clone();
        let proof = response.proof_owned().or(Err(Error::NoProofInResult))?;
        let (root, policy) = Drive::verify_masternode_payout_policy(
            &owner,
            supported_grovedb_proof_bytes(&proof)?,
            platform_version,
        )
        .map_drive_error(&proof, &metadata)?;
        verify_tenderdash_proof(&proof, &metadata, &root, provider)?;
        Ok((Some(Self(policy)), metadata, proof))
    }
}
