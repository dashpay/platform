//! Proof verification of the emergency switch queries: where each switch stands, and the
//! evonodes' flips of one switch.

use crate::error::MapGroveDbError;
use crate::types::emergency_switches::{EmergencySwitchFlips, EmergencySwitchStatuses};
use crate::verify::{supported_grovedb_proof_bytes, verify_tenderdash_proof};
use crate::{ContextProvider, Error, FromProof};
use dapi_grpc::platform::v0::{
    get_emergency_switch_flips_request, get_emergency_switches_request,
    GetEmergencySwitchFlipsRequest, GetEmergencySwitchFlipsResponse, GetEmergencySwitchesRequest,
    GetEmergencySwitchesResponse, Proof, ResponseMetadata,
};
use dapi_grpc::platform::VersionedGrpcResponse;
use dpp::dashcore::Network;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::EmergencySwitch;
use drive::query::emergency_switch_query::{
    EmergencySwitchFlipsDriveQuery, EmergencySwitchStatusesDriveQuery,
};

impl FromProof<GetEmergencySwitchesRequest> for EmergencySwitchStatuses {
    type Request = GetEmergencySwitchesRequest;
    type Response = GetEmergencySwitchesResponse;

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

        let get_emergency_switches_request::Version::V0(_) =
            request.version.ok_or(Error::EmptyVersion)?;

        let metadata = response
            .metadata()
            .or(Err(Error::EmptyResponseMetadata))?
            .clone();
        let proof = response.proof_owned().or(Err(Error::NoProofInResult))?;

        let (root_hash, statuses) = EmergencySwitchStatusesDriveQuery
            .verify_emergency_switch_statuses_proof(
                supported_grovedb_proof_bytes(&proof)?,
                platform_version,
            )
            .map_drive_error(&proof, &metadata)?;

        verify_tenderdash_proof(&proof, &metadata, &root_hash, network, provider)?;

        // Always an answer: no stored status at all is the proved state of a network on
        // which nobody has voted on any switch.
        Ok((Some(EmergencySwitchStatuses(statuses)), metadata, proof))
    }
}

/// The Drive query a flips request asks for. The limit must be stated: a node applies its own
/// default to a request without one, and a proof can only be verified against the limit it was
/// made with.
///
/// The switch must exist at `platform_version`, the version the proof is verified at: a switch
/// this software knows from a later version has no flips there.
fn flips_query(
    request: GetEmergencySwitchFlipsRequest,
    platform_version: &PlatformVersion,
) -> Result<EmergencySwitchFlipsDriveQuery, Error> {
    let get_emergency_switch_flips_request::Version::V0(v0) =
        request.version.ok_or(Error::EmptyVersion)?;
    let switches =
        EmergencySwitch::existing(platform_version).map_err(|error| Error::ProtocolError {
            error: error.to_string(),
        })?;
    let switch = u16::try_from(v0.switch_id)
        .ok()
        .and_then(|switch_id| EmergencySwitch::from_storage_key(&switch_id.to_be_bytes()))
        .filter(|switch| switches.contains(switch))
        .ok_or_else(|| Error::RequestError {
            error: format!(
                "switch_id {} is not an emergency switch at protocol version {}",
                v0.switch_id, platform_version.protocol_version
            ),
        })?;
    let start_at = v0
        .start_at_pro_tx_hash
        .map(|pro_tx_hash| {
            <[u8; 32]>::try_from(pro_tx_hash.as_slice())
                .map(|pro_tx_hash| (pro_tx_hash, v0.start_at_included))
                .map_err(|_| Error::RequestError {
                    error: format!(
                        "start_at_pro_tx_hash must be 32 bytes, got {} bytes",
                        pro_tx_hash.len()
                    ),
                })
        })
        .transpose()?;
    let limit = v0
        .limit
        .and_then(|limit| u16::try_from(limit).ok())
        .ok_or_else(|| Error::RequestError {
            error: "a proved emergency switch flips request must state a limit that fits 16 bits"
                .to_string(),
        })?;
    Ok(EmergencySwitchFlipsDriveQuery {
        switch,
        start_at,
        limit: Some(limit),
    })
}

impl FromProof<GetEmergencySwitchFlipsRequest> for EmergencySwitchFlips {
    type Request = GetEmergencySwitchFlipsRequest;
    type Response = GetEmergencySwitchFlipsResponse;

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
        let query = flips_query(request, platform_version)?;

        let metadata = response
            .metadata()
            .or(Err(Error::EmptyResponseMetadata))?
            .clone();
        let proof = response.proof_owned().or(Err(Error::NoProofInResult))?;

        let (root_hash, flips) = query
            .verify_emergency_switch_flips_proof(
                supported_grovedb_proof_bytes(&proof)?,
                platform_version,
            )
            .map_drive_error(&proof, &metadata)?;

        verify_tenderdash_proof(&proof, &metadata, &root_hash, network, provider)?;

        // Always an answer: no flip is the proved state of a switch nobody has voted on.
        Ok((Some(EmergencySwitchFlips(flips)), metadata, proof))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::platform::v0::get_emergency_switch_flips_request::GetEmergencySwitchFlipsRequestV0;

    fn request(v0: GetEmergencySwitchFlipsRequestV0) -> GetEmergencySwitchFlipsRequest {
        GetEmergencySwitchFlipsRequest {
            version: Some(get_emergency_switch_flips_request::Version::V0(v0)),
        }
    }

    fn v0() -> GetEmergencySwitchFlipsRequestV0 {
        GetEmergencySwitchFlipsRequestV0 {
            switch_id: 1,
            start_at_pro_tx_hash: Some(vec![7; 32]),
            start_at_included: true,
            limit: Some(50),
            prove: true,
        }
    }

    #[test]
    fn should_build_the_drive_query_the_request_asks_for() {
        assert_eq!(
            flips_query(request(v0()), PlatformVersion::latest()).expect("a valid request"),
            EmergencySwitchFlipsDriveQuery {
                switch: EmergencySwitch::PlatformAddressSpends,
                start_at: Some(([7; 32], true)),
                limit: Some(50),
            }
        );
    }

    #[test]
    fn should_refuse_a_request_a_proof_cannot_be_verified_against() {
        for bad in [
            GetEmergencySwitchFlipsRequestV0 {
                switch_id: 9_999,
                ..v0()
            },
            GetEmergencySwitchFlipsRequestV0 {
                start_at_pro_tx_hash: Some(vec![7; 31]),
                ..v0()
            },
            GetEmergencySwitchFlipsRequestV0 {
                limit: None,
                ..v0()
            },
            GetEmergencySwitchFlipsRequestV0 {
                limit: Some(70_000),
                ..v0()
            },
        ] {
            assert!(matches!(
                flips_query(request(bad), PlatformVersion::latest()),
                Err(Error::RequestError { .. })
            ));
        }
    }

    /// This software knows the switch, but protocol version 15 has none.
    #[test]
    fn should_refuse_a_switch_the_protocol_version_does_not_have() {
        let version_15 = PlatformVersion::get(15).expect("protocol version 15 exists");
        assert!(matches!(
            flips_query(request(v0()), version_15),
            Err(Error::RequestError { .. })
        ));
    }
}
