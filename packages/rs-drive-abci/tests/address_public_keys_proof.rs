//! A proved answer to `getAddressesPublicKeys`, signed by the test quorum and verified through
//! drive-proof-verifier's `FromProof`, the path the SDK's `fetch_many` takes.
#[allow(dead_code)]
mod signed_response;

use dapi_grpc::platform::v0::get_addresses_public_keys_request::GetAddressesPublicKeysRequestV0;
use dapi_grpc::platform::v0::get_addresses_public_keys_response::{
    get_addresses_public_keys_response_v0, GetAddressesPublicKeysResponseV0, Version,
};
use dapi_grpc::platform::v0::{
    GetAddressesPublicKeysRequest, GetAddressesPublicKeysResponse, ResponseMetadata,
};
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::Network;
use dpp::identity::KeyType;
use dpp::version::PlatformVersion;
use drive::util::batch::drive_op_batch::{AddressFundsOperationType, DriveOperation};
use drive::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use drive_proof_verifier::types::AddressPublicKeys;
use drive_proof_verifier::{Error, FromProof};
use signed_response::{signed, Provider};
use std::collections::BTreeMap;

fn ml_dsa_65_key() -> AddressPublicKey {
    AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &[7; 32])
        .expect("expected an ML-DSA-65 public key")
}

fn slh_dsa_key() -> AddressPublicKey {
    AddressPublicKey::from_private_key(KeyType::SLH_DSA_SHA2_128S, &[9; 32])
        .expect("expected an SLH-DSA-SHA2-128s public key")
}

/// A P2PQKH address that has not stored its key.
const WITHOUT_KEY: PlatformAddress = PlatformAddress::P2pqkh([3; 32]);

/// Both stored keys' addresses, the P2PQKH address without one, and one address of each other
/// type, which never store a key.
fn mixed_addresses() -> Vec<PlatformAddress> {
    vec![
        ml_dsa_65_key().address(),
        slh_dsa_key().address(),
        WITHOUT_KEY,
        PlatformAddress::P2pkh([10; 20]),
        PlatformAddress::P2sh([11; 20]),
        PlatformAddress::P2pqsh([12; 32]),
    ]
}

fn request(addresses: &[PlatformAddress]) -> GetAddressesPublicKeysRequest {
    GetAddressesPublicKeysRequestV0 {
        addresses: addresses.iter().map(PlatformAddress::to_bytes).collect(),
        prove: true,
    }
    .into()
}

/// A state holding both test keys, and the test quorum's answer proving the stored keys of
/// `proved` over it, signed at the latest protocol version.
fn signed_answer(proved: &[PlatformAddress]) -> GetAddressesPublicKeysResponse {
    let version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(version));
    let operations = [ml_dsa_65_key(), slh_dsa_key()]
        .into_iter()
        .map(|public_key| {
            DriveOperation::AddressFundsOperation(
                AddressFundsOperationType::StoreAddressPublicKey {
                    address: public_key.address(),
                    public_key,
                },
            )
        })
        .collect();
    drive
        .apply_drive_operations(operations, true, &BlockInfo::default(), None, version)
        .expect("expected to store the public keys");
    let bytes = drive
        .prove_address_public_keys(proved.iter(), None, version)
        .expect("expected a proof");
    let root = drive
        .grove
        .root_hash(None, &version.drive.grove_version)
        .unwrap()
        .expect("expected the root hash");
    let metadata = ResponseMetadata {
        height: 10,
        core_chain_locked_height: 1,
        time_ms: 1_700_000_000_000,
        protocol_version: version.protocol_version,
        chain_id: "dash-testnet-51".into(),
        ..Default::default()
    };
    GetAddressesPublicKeysResponse {
        version: Some(Version::V0(GetAddressesPublicKeysResponseV0 {
            result: Some(get_addresses_public_keys_response_v0::Result::Proof(
                signed(bytes, &metadata, root),
            )),
            metadata: Some(metadata),
        })),
    }
}

fn verify(
    request: GetAddressesPublicKeysRequest,
    response: GetAddressesPublicKeysResponse,
) -> Result<Option<AddressPublicKeys>, Box<Error>> {
    <AddressPublicKeys as FromProof<GetAddressesPublicKeysRequest>>::maybe_from_proof_with_metadata(
        request,
        response,
        Network::Testnet,
        PlatformVersion::latest(),
        &Provider,
    )
    .map(|(public_keys, _, _)| public_keys)
    .map_err(Box::new)
}

/// Every address named is answered: the two stored keys with their keys, the P2PQKH address
/// without one and the addresses of every other type with none.
#[test]
fn should_verify_the_stored_keys_and_that_the_other_addresses_have_none() {
    let addresses = mixed_addresses();
    let public_keys = verify(request(&addresses), signed_answer(&addresses))
        .expect("expected the answer to verify")
        .expect("expected the stored keys");

    let mut expected: BTreeMap<_, _> = addresses.iter().map(|address| (*address, None)).collect();
    for public_key in [ml_dsa_65_key(), slh_dsa_key()] {
        expected.insert(public_key.address(), Some(public_key));
    }
    assert_eq!(
        public_keys.into_iter().collect::<BTreeMap<_, _>>(),
        expected
    );
}

/// A node cannot hide a stored key behind the proof of another address: an answer proving
/// another address than one that stores a key is refused. (The proof that an address stores
/// nothing can also prove that of other addresses in the same gap of the tree; that answer
/// is true, and is accepted.)
#[test]
fn should_refuse_an_answer_that_leaves_out_a_stored_key() {
    let ml_dsa = ml_dsa_65_key().address();
    let slh_dsa = slh_dsa_key().address();
    for (proved, asked) in [(WITHOUT_KEY, ml_dsa), (ml_dsa, slh_dsa), (slh_dsa, ml_dsa)] {
        let error = verify(request(&[asked]), signed_answer(&[proved]))
            .expect_err("expected the answer to be refused");
        assert!(
            matches!(
                *error,
                Error::GroveDBError { .. } | Error::DriveError { .. }
            ),
            "{proved} asked as {asked}: {error:?}"
        );
    }
}

/// A stored key changed in the answer after it was signed is refused.
#[test]
fn should_refuse_an_answer_whose_stored_key_was_changed() {
    let public_key = ml_dsa_65_key();
    let addresses = [public_key.address()];
    let mut response = signed_answer(&addresses);
    let Some(Version::V0(v0)) = response.version.as_mut() else {
        panic!("expected the V0 response");
    };
    let Some(get_addresses_public_keys_response_v0::Result::Proof(proof)) = v0.result.as_mut()
    else {
        panic!("expected a proof");
    };
    let data = public_key.data().as_slice();
    let at = proof
        .grovedb_proof
        .windows(data.len())
        .position(|window| window == data)
        .expect("expected the proof to hold the stored key");
    proof.grovedb_proof[at] ^= 0x01;

    verify(request(&addresses), response).expect_err("expected the answer to be refused");
}

/// The quorum signature covers the answer: with the GroveDB proof unchanged, an answer whose
/// signed metadata or signature was changed after signing is refused.
#[test]
fn should_refuse_an_answer_the_quorum_did_not_sign() {
    let addresses = mixed_addresses();
    for changed in ["height", "signature"] {
        let mut response = signed_answer(&addresses);
        let Some(Version::V0(v0)) = response.version.as_mut() else {
            panic!("expected the V0 response");
        };
        match changed {
            "height" => {
                let metadata = v0.metadata.as_mut().expect("expected the metadata");
                metadata.height += 1;
            }
            _ => {
                let Some(get_addresses_public_keys_response_v0::Result::Proof(proof)) =
                    v0.result.as_mut()
                else {
                    panic!("expected a proof");
                };
                proof.signature = signed(vec![], &ResponseMetadata::default(), [0; 32]).signature;
            }
        }
        let error =
            verify(request(&addresses), response).expect_err("expected the answer to be refused");
        assert!(
            matches!(*error, Error::InvalidSignature { .. }),
            "changed {changed}: {error:?}"
        );
    }
}

/// An answer that carries entries instead of a proof cannot be verified.
#[test]
fn should_refuse_an_answer_without_a_proof() {
    let response = GetAddressesPublicKeysResponse {
        version: Some(Version::V0(GetAddressesPublicKeysResponseV0 {
            result: Some(
                get_addresses_public_keys_response_v0::Result::AddressPublicKeyEntries(
                    Default::default(),
                ),
            ),
            metadata: Some(ResponseMetadata::default()),
        })),
    };
    let error =
        verify(request(&[WITHOUT_KEY]), response).expect_err("expected the answer to be refused");
    assert!(matches!(*error, Error::NoProofInResult), "{error:?}");
}
