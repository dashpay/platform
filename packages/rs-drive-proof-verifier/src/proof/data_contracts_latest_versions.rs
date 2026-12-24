use crate::error::MapGroveDbError;
use crate::types::data_contracts_latest_versions::{
    DataContractLatestVersion, DataContractsLatestVersions,
};
use crate::verify::{supported_grovedb_proof_bytes, verify_tenderdash_proof};
use crate::{ContextProvider, Error, FromProof};
use dapi_grpc::platform::v0::{
    get_data_contracts_latest_versions_request, GetDataContractsLatestVersionsRequest,
    GetDataContractsLatestVersionsResponse, Proof, ResponseMetadata,
};
use dapi_grpc::platform::VersionedGrpcResponse;
use dpp::dashcore::Network;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use drive::drive::Drive;

impl FromProof<GetDataContractsLatestVersionsRequest> for DataContractsLatestVersions {
    type Request = GetDataContractsLatestVersionsRequest;
    type Response = GetDataContractsLatestVersionsResponse;

    fn maybe_from_proof_with_metadata<'a, I: Into<Self::Request>, O: Into<Self::Response>>(
        request: I,
        response: O,
        network: Network,
        platform_version: &PlatformVersion,
        provider: &'a dyn ContextProvider,
    ) -> Result<(Option<Self>, ResponseMetadata, Proof), Error>
    where
        Self: Sized + 'a,
    {
        let request: Self::Request = request.into();
        let response: Self::Response = response.into();

        let proof = response.proof().or(Err(Error::NoProofInResult))?;
        let mtd = response.metadata().or(Err(Error::EmptyResponseMetadata))?;

        let get_data_contracts_latest_versions_request::Version::V0(v0) =
            request.version.ok_or(Error::EmptyVersion)?;
        let include_contracts = v0.include_contracts;
        let ids = v0
            .ids
            .into_iter()
            .map(|id| {
                let len = id.len();
                id.try_into().map_err(|_| Error::RequestError {
                    error: format!("wrong id size: expected: 32, got: {len}"),
                })
            })
            .collect::<Result<Vec<[u8; 32]>, Error>>()?;

        // From protocol version 14 (helper version 1) every contract carries a version item,
        // and a request without the contracts is answered by a proof of those items. Before
        // that, and whenever the contracts were asked for, the proof is the multi-contract
        // proof, which carries the contracts: each version is read off the verified contract,
        // and the contract is kept only when it was asked for.
        //
        // The shape follows the protocol version the responding node ran at, which the
        // metadata carries and the quorum signature covers, not the version this client is
        // seeded with: a client still at 13 must accept the version item proof of an upgraded
        // network (its version only ratchets after a proof verifies), and a client already at
        // 14 must accept the multi-contract proof of a network that has not activated yet. A
        // wrong shape can only fail verification, never pass a bad proof.
        let response_platform_version =
            PlatformVersion::get(mtd.protocol_version).unwrap_or(platform_version);
        let from_version_items = match response_platform_version
            .drive_abci
            .query
            .data_contract_query_helpers
            .latest_versions_read
        {
            0 => false,
            1 => !include_contracts,
            version => {
                return Err(Error::DriveError {
                    error: format!(
                        "unknown data contract latest versions helper version {version}"
                    ),
                })
            }
        };

        let proof_bytes = supported_grovedb_proof_bytes(proof)?;

        let versions = if from_version_items {
            let (root_hash, versions) = Drive::verify_contracts_versions(
                proof_bytes,
                ids.as_slice(),
                response_platform_version,
            )
            .map_drive_error(proof, mtd)?;

            verify_tenderdash_proof(proof, mtd, &root_hash, network, provider)?;

            versions
                .into_iter()
                .map(|(id, maybe_version)| {
                    let id = identifier_from_bytes(&id)?;
                    let entry = maybe_version.map(|version| DataContractLatestVersion {
                        version,
                        data_contract: None,
                    });
                    Ok((id, entry))
                })
                .collect::<Result<DataContractsLatestVersions, Error>>()?
        } else {
            // Verify the Drive/GroveDB proof, which gives each contract's bytes, not read
            let (root_hash, contracts_bytes) = Drive::verify_contracts_bytes(
                proof_bytes,
                ids.as_slice(),
                response_platform_version,
            )
            .map_drive_error(proof, mtd)?;

            verify_tenderdash_proof(proof, mtd, &root_hash, network, provider)?;

            // The root is the signed one: each contract is built from bytes a node stored,
            // also where it is built only for its version
            contracts_bytes
                .into_iter()
                .map(|(id, maybe_bytes)| {
                    let id = identifier_from_bytes(&id)?;
                    let maybe_contract = maybe_bytes
                        .map(|bytes| bytes.into_contract(response_platform_version))
                        .transpose()
                        .map_drive_error(proof, mtd)?;
                    let entry = maybe_contract.map(|contract| DataContractLatestVersion {
                        version: contract.version(),
                        data_contract: include_contracts.then_some(contract),
                    });
                    Ok((id, entry))
                })
                .collect::<Result<DataContractsLatestVersions, Error>>()?
        };

        // Every requested id has an entry, so the result is never absent.
        Ok((Some(versions), mtd.clone(), proof.clone()))
    }
}

fn identifier_from_bytes(bytes: &[u8; 32]) -> Result<Identifier, Error> {
    Identifier::from_bytes(bytes).map_err(|e| Error::ResultEncodingError {
        error: e.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::platform::v0::get_data_contracts_latest_versions_request::{
        GetDataContractsLatestVersionsRequestV0, Version as ReqVersion,
    };
    use dapi_grpc::platform::v0::get_data_contracts_latest_versions_response::{
        get_data_contracts_latest_versions_response_v0::Result as RespResult,
        GetDataContractsLatestVersionsResponseV0, Version as RespVersion,
    };
    use dash_context_provider::ContextProviderError;
    use dpp::data_contract::TokenConfiguration;
    use dpp::prelude::{CoreBlockHeight, DataContract};
    use std::sync::Arc;

    /// Context provider that panics if called: every test here fails on the request before
    /// proof verification, so the provider must stay unreachable.
    struct UnreachableProvider;

    impl ContextProvider for UnreachableProvider {
        fn get_data_contract(
            &self,
            _id: &Identifier,
            _pv: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            panic!("context provider should not be called")
        }

        fn get_token_configuration(
            &self,
            _id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            panic!("context provider should not be called")
        }

        fn get_quorum_public_key(
            &self,
            _qt: u32,
            _qh: [u8; 32],
            _h: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            panic!("context provider should not be called")
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            panic!("context provider should not be called")
        }
    }

    fn response_with_proof_and_metadata() -> GetDataContractsLatestVersionsResponse {
        GetDataContractsLatestVersionsResponse {
            version: Some(RespVersion::V0(GetDataContractsLatestVersionsResponseV0 {
                result: Some(RespResult::Proof(Proof::default())),
                metadata: Some(ResponseMetadata::default()),
            })),
        }
    }

    fn request(ids: Vec<Vec<u8>>) -> GetDataContractsLatestVersionsRequest {
        GetDataContractsLatestVersionsRequest {
            version: Some(ReqVersion::V0(GetDataContractsLatestVersionsRequestV0 {
                ids,
                include_contracts: false,
                prove: true,
            })),
        }
    }

    fn from_proof_error(
        request: GetDataContractsLatestVersionsRequest,
        response: GetDataContractsLatestVersionsResponse,
    ) -> Error {
        <DataContractsLatestVersions as FromProof<_>>::maybe_from_proof(
            request,
            response,
            Network::Testnet,
            PlatformVersion::latest(),
            &UnreachableProvider,
        )
        .unwrap_err()
    }

    #[test]
    fn should_fail_with_empty_version_when_request_has_no_version() {
        let err = from_proof_error(
            GetDataContractsLatestVersionsRequest { version: None },
            response_with_proof_and_metadata(),
        );
        assert!(matches!(err, Error::EmptyVersion), "got: {err:?}");
    }

    #[test]
    fn should_reject_id_that_is_not_32_bytes() {
        let err = from_proof_error(
            request(vec![vec![1u8; 32], vec![0u8; 5]]),
            response_with_proof_and_metadata(),
        );
        assert!(matches!(err, Error::RequestError { .. }), "got: {err:?}");
    }

    #[test]
    fn should_fail_without_proof_when_response_is_empty() {
        let err = from_proof_error(
            request(vec![vec![0u8; 32]]),
            GetDataContractsLatestVersionsResponse::default(),
        );
        assert!(matches!(err, Error::NoProofInResult), "got: {err:?}");
    }
}
