//! Proof verification of the contract fee share queries.

use crate::error::MapGroveDbError;
use crate::types::contract_fee_shares::{
    holders_from_page, holders_query_from_request, offers_from_page, offers_query_from_request,
    ContractFeeShareHolders, ContractFeeShareHoldingState, ContractFeeShareOffers,
};
use crate::types::contract_moderation::identifier_from_request;
use crate::verify::{supported_grovedb_proof_bytes, verify_tenderdash_proof};
use crate::{ContextProvider, Error, FromProof};
use dapi_grpc::platform::v0::{
    get_contract_fee_share_holders_request, get_contract_fee_share_holding_request,
    get_contract_fee_share_offers_request, GetContractFeeShareHoldersRequest,
    GetContractFeeShareHoldersResponse, GetContractFeeShareHoldingRequest,
    GetContractFeeShareHoldingResponse, GetContractFeeShareOffersRequest,
    GetContractFeeShareOffersResponse, Proof, ResponseMetadata,
};
use dapi_grpc::platform::VersionedGrpcResponse;
use dpp::dashcore::Network;
use dpp::version::PlatformVersion;
use drive::drive::Drive;

impl FromProof<GetContractFeeShareHoldingRequest> for ContractFeeShareHoldingState {
    type Request = GetContractFeeShareHoldingRequest;
    type Response = GetContractFeeShareHoldingResponse;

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
        let request: Self::Request = request.into();
        let response: Self::Response = response.into();

        let get_contract_fee_share_holding_request::Version::V0(v0) =
            request.version.ok_or(Error::EmptyVersion)?;
        let contract_id = identifier_from_request(&v0.contract_id, "contract_id")?;
        let identity_id = identifier_from_request(&v0.identity_id, "identity_id")?;

        let metadata = response
            .metadata()
            .or(Err(Error::EmptyResponseMetadata))?
            .clone();
        let proof = response.proof_owned().or(Err(Error::NoProofInResult))?;

        let (root_hash, state) = Drive::verify_contract_fee_share_holding_state(
            supported_grovedb_proof_bytes(&proof)?,
            contract_id,
            identity_id,
            platform_version,
        )
        .map_drive_error(&proof, &metadata)?;

        verify_tenderdash_proof(&proof, &metadata, &root_hash, provider)?;

        // The state says by itself that the identity holds none, and that the contract declares
        // no fee shares, so it is always the answer. The proof does not tell the second from a
        // contract that does not exist: a node refuses the query for one before it proves
        // anything.
        Ok((Some(state), metadata, proof))
    }
}

impl FromProof<GetContractFeeShareHoldersRequest> for ContractFeeShareHolders {
    type Request = GetContractFeeShareHoldersRequest;
    type Response = GetContractFeeShareHoldersResponse;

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
        let request: Self::Request = request.into();
        let response: Self::Response = response.into();

        let get_contract_fee_share_holders_request::Version::V0(v0) =
            request.version.ok_or(Error::EmptyVersion)?;
        let contract_id = identifier_from_request(&v0.contract_id, "contract_id")?;
        let query =
            holders_query_from_request(v0.start_after.as_deref(), v0.limit, platform_version)?;

        let metadata = response
            .metadata()
            .or(Err(Error::EmptyResponseMetadata))?
            .clone();
        let proof = response.proof_owned().or(Err(Error::NoProofInResult))?;

        let (root_hash, page) = Drive::verify_contract_fee_share_holders(
            supported_grovedb_proof_bytes(&proof)?,
            contract_id,
            &query,
            platform_version,
        )
        .map_drive_error(&proof, &metadata)?;

        verify_tenderdash_proof(&proof, &metadata, &root_hash, provider)?;

        // A contract without fee shares, and a page past the last holder, prove as an empty
        // page, so the page itself is always the answer.
        Ok((Some(holders_from_page(page)), metadata, proof))
    }
}

impl FromProof<GetContractFeeShareOffersRequest> for ContractFeeShareOffers {
    type Request = GetContractFeeShareOffersRequest;
    type Response = GetContractFeeShareOffersResponse;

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
        let request: Self::Request = request.into();
        let response: Self::Response = response.into();

        let get_contract_fee_share_offers_request::Version::V0(v0) =
            request.version.ok_or(Error::EmptyVersion)?;
        let contract_id = identifier_from_request(&v0.contract_id, "contract_id")?;
        let query =
            offers_query_from_request(v0.start_after.as_deref(), v0.limit, platform_version)?;

        let metadata = response
            .metadata()
            .or(Err(Error::EmptyResponseMetadata))?
            .clone();
        let proof = response.proof_owned().or(Err(Error::NoProofInResult))?;

        let (root_hash, page) = Drive::verify_contract_fee_share_offers(
            supported_grovedb_proof_bytes(&proof)?,
            contract_id,
            &query,
            platform_version,
        )
        .map_drive_error(&proof, &metadata)?;

        verify_tenderdash_proof(&proof, &metadata, &root_hash, provider)?;

        // A contract without fee shares, one nobody sells shares of, and a page past the last
        // seller prove as an empty page, so the page itself is always the answer.
        Ok((Some(offers_from_page(page)), metadata, proof))
    }
}
