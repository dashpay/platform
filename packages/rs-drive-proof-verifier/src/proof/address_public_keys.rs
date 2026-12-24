//! Proof verification of `getAddressesPublicKeys`: the public key each of some platform
//! addresses has stored, or that it has none.

use crate::error::MapGroveDbError;
use crate::types::AddressPublicKeys;
use crate::verify::{supported_grovedb_proof_bytes, verify_tenderdash_proof};
use crate::{ContextProvider, Error, FromProof};
use dapi_grpc::platform::v0::{
    get_addresses_public_keys_request, GetAddressesPublicKeysRequest,
    GetAddressesPublicKeysResponse, Proof, ResponseMetadata,
};
use dapi_grpc::platform::VersionedGrpcResponse;
use dpp::address_funds::PlatformAddress;
use dpp::dashcore::Network;
use dpp::version::PlatformVersion;
use drive::drive::Drive;

/// The addresses a request names. Each must be the storage bytes of one address and nothing
/// more, as a node reads them: the proof is verified against the addresses read here.
fn requested_addresses(
    request: GetAddressesPublicKeysRequest,
) -> Result<Vec<PlatformAddress>, Error> {
    let get_addresses_public_keys_request::Version::V0(v0) =
        request.version.ok_or(Error::EmptyVersion)?;
    v0.addresses
        .iter()
        .map(|bytes| {
            PlatformAddress::from_bytes_exact(bytes).map_err(|e| Error::RequestError {
                error: format!("invalid address: {}", e),
            })
        })
        .collect()
}

impl FromProof<GetAddressesPublicKeysRequest> for AddressPublicKeys {
    type Request = GetAddressesPublicKeysRequest;
    type Response = GetAddressesPublicKeysResponse;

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
        let addresses = requested_addresses(request.into())?;
        let response: Self::Response = response.into();

        let metadata = response
            .metadata()
            .or(Err(Error::EmptyResponseMetadata))?
            .clone();
        let proof = response.proof_owned().or(Err(Error::NoProofInResult))?;

        // Every address named is in the answer: with its stored key, or with `None` where the
        // proof shows it has none. A stored key that does not hash to its address is refused.
        let (root_hash, public_keys) = Drive::verify_address_public_keys::<_, AddressPublicKeys>(
            supported_grovedb_proof_bytes(&proof)?,
            addresses.iter(),
            false,
            platform_version,
        )
        .map_drive_error(&proof, &metadata)?;

        verify_tenderdash_proof(&proof, &metadata, &root_hash, network, provider)?;

        Ok((Some(public_keys), metadata, proof))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::platform::v0::get_addresses_public_keys_request::GetAddressesPublicKeysRequestV0;

    const ADDRESS: PlatformAddress = PlatformAddress::P2pqkh([3; 32]);

    fn request(addresses: Vec<Vec<u8>>) -> GetAddressesPublicKeysRequest {
        GetAddressesPublicKeysRequestV0 {
            addresses,
            prove: true,
        }
        .into()
    }

    #[test]
    fn should_read_the_addresses_of_every_type_a_request_names() {
        let addresses = vec![
            ADDRESS,
            PlatformAddress::P2pkh([1; 20]),
            PlatformAddress::P2sh([2; 20]),
            PlatformAddress::P2pqsh([4; 32]),
        ];
        let read = requested_addresses(request(
            addresses.iter().map(PlatformAddress::to_bytes).collect(),
        ))
        .expect("expected the addresses");
        assert_eq!(read, addresses);
    }

    #[test]
    fn should_refuse_bytes_that_are_not_exactly_one_address() {
        let mut too_long = ADDRESS.to_bytes();
        too_long.push(0);
        for bytes in [
            vec![],
            vec![0xFF, 0xFF],
            too_long,
            ADDRESS.to_bytes()[..20].to_vec(),
        ] {
            let error = requested_addresses(request(vec![ADDRESS.to_bytes(), bytes.clone()]))
                .expect_err("expected a refusal");
            assert!(
                matches!(&error, Error::RequestError { error } if error.contains("invalid address")),
                "{bytes:?}: {error:?}"
            );
        }
    }

    #[test]
    fn should_refuse_a_request_without_a_version() {
        assert!(matches!(
            requested_addresses(GetAddressesPublicKeysRequest { version: None }),
            Err(Error::EmptyVersion)
        ));
    }
}
