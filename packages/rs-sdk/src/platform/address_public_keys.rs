//! The public keys platform addresses have stored (`getAddressesPublicKeys`, protocol version
//! 16).
//!
//! A P2PQKH address can store the public key it is the hash of. A spend from it can then carry
//! a short witness, the signature without the key, which is about 2 KB smaller for an
//! ML-DSA-65 key. A wallet reads what an address has stored to choose the witness form.
//!
//! [`AddressPublicKey::fetch_many`] takes a set of addresses and answers every one: its stored
//! key, or `None` when it stores none. Only a P2PQKH address stores a key, so an address of
//! another type is always answered with `None`. A node answers at most its
//! `max_returned_elements` addresses (100) in one request, and the answer is verified against
//! the platform's root hash, so a node can neither leave a stored key out nor give another
//! one. The SDK sends no such request before the network has proven protocol version 16.
//!
//! ```rust,no_run
//! # use dash_sdk::{Sdk, Error};
//! # use dash_sdk::platform::FetchMany;
//! # use dash_sdk::platform::address_public_keys::{AddressPublicKey, AddressPublicKeys};
//! # use dash_sdk::dpp::address_funds::PlatformAddress;
//! # use std::collections::BTreeSet;
//! # async fn example(sdk: &Sdk, address: PlatformAddress) -> Result<(), Error> {
//! let public_keys: AddressPublicKeys =
//!     AddressPublicKey::fetch_many(sdk, BTreeSet::from([address])).await?;
//! if let Some(Some(public_key)) = public_keys.get(&address) {
//!     println!("{address} stores a {} key", public_key.key_type());
//! }
//! # Ok(())
//! # }
//! ```

use crate::platform::{FetchMany, Query, QuerySettings};
use crate::Error;
use dapi_grpc::platform::v0::get_addresses_public_keys_request::GetAddressesPublicKeysRequestV0;
use dapi_grpc::platform::v0::{get_addresses_public_keys_request, GetAddressesPublicKeysRequest};
pub use dpp::address_funds::AddressPublicKey;
use dpp::address_funds::PlatformAddress;
pub use drive_proof_verifier::types::AddressPublicKeys;
use std::collections::BTreeSet;

impl Query<GetAddressesPublicKeysRequest> for BTreeSet<PlatformAddress> {
    fn query(&self, _settings: &QuerySettings<'_>) -> Result<GetAddressesPublicKeysRequest, Error> {
        // Proved whatever `settings.prove` says: the answer is only read from a verified
        // proof, so a response without one could only be refused.
        Ok(GetAddressesPublicKeysRequest {
            version: Some(get_addresses_public_keys_request::Version::V0(
                GetAddressesPublicKeysRequestV0 {
                    addresses: self.iter().map(PlatformAddress::to_bytes).collect(),
                    prove: true,
                },
            )),
        })
    }
}

/// Fetch the public keys some platform addresses have stored.
///
/// ## Supported query types
///
/// * `BTreeSet<PlatformAddress>` - the addresses to read the stored key of
/// * `GetAddressesPublicKeysRequest` - a request built by hand, sent with a proof whatever
///   its `prove` says
impl FetchMany<PlatformAddress, AddressPublicKeys> for AddressPublicKey {
    type Query = GetAddressesPublicKeysRequest;
    type Request = GetAddressesPublicKeysRequest;

    /// Asks for a proof, as the set of addresses does: an answer without one could only be
    /// refused, after a node that answered correctly was counted as failed.
    fn prepare_query(mut query: Self::Query) -> Self::Query {
        if let Some(get_addresses_public_keys_request::Version::V0(v0)) = query.version.as_mut() {
            v0.prove = true;
        }
        query
    }
}

#[cfg(all(test, feature = "mocks"))]
mod tests {
    use super::*;
    use crate::SdkBuilder;
    use dpp::identity::KeyType;
    use dpp::version::PlatformVersion;
    use rs_dapi_client::RequestSettings;

    fn ml_dsa_65_key() -> AddressPublicKey {
        AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &[7; 32])
            .expect("expected an ML-DSA-65 public key")
    }

    /// A proofs-disabled SDK still sends a proved request: the answer is only read from a
    /// verified proof.
    #[test]
    fn should_ask_a_proof_for_each_address_in_address_order() {
        let addresses = BTreeSet::from([
            PlatformAddress::P2pqkh([9; 32]),
            PlatformAddress::P2pkh([1; 20]),
            ml_dsa_65_key().address(),
        ]);
        let request_settings = RequestSettings::default();
        for prove in [true, false] {
            let request: GetAddressesPublicKeysRequest = addresses
                .query(&QuerySettings {
                    request_settings: &request_settings,
                    protocol_version: PlatformVersion::latest(),
                    verified_protocol_version: 0,
                    prove,
                })
                .expect("expected a request");
            let Some(get_addresses_public_keys_request::Version::V0(v0)) = request.version else {
                panic!("expected a version 0 request");
            };
            assert!(v0.prove, "prove={prove}");
            assert_eq!(
                v0.addresses,
                addresses
                    .iter()
                    .map(PlatformAddress::to_bytes)
                    .collect::<Vec<_>>()
            );
        }
    }

    /// A request built by hand without a proof is sent with one, so the node that answers it
    /// is not counted as failed when its unproved answer cannot be verified.
    #[test]
    fn should_ask_a_proof_for_a_request_built_without_one() {
        let request = |prove| -> GetAddressesPublicKeysRequest {
            GetAddressesPublicKeysRequestV0 {
                addresses: vec![PlatformAddress::P2pqkh([9; 32]).to_bytes()],
                prove,
            }
            .into()
        };
        for prove in [false, true] {
            assert_eq!(
                <AddressPublicKey as FetchMany<PlatformAddress, AddressPublicKeys>>::prepare_query(
                    request(prove)
                ),
                request(true),
                "prove={prove}"
            );
        }
    }

    #[tokio::test]
    async fn should_fetch_stored_keys_and_none_for_the_rest_from_mock_expectations() {
        let mut sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("expected a mock sdk");
        let public_key = ml_dsa_65_key();
        let addresses = BTreeSet::from([
            public_key.address(),
            PlatformAddress::P2pqkh([3; 32]),
            PlatformAddress::P2pkh([1; 20]),
        ]);
        let expected: AddressPublicKeys = addresses
            .iter()
            .map(|address| {
                let stored = (*address == public_key.address()).then(|| public_key.clone());
                (*address, stored)
            })
            .collect();
        sdk.mock()
            .expect_fetch_many(addresses.clone(), Some(expected.clone()))
            .await
            .expect("expected to register the answer");

        let fetched = AddressPublicKey::fetch_many(&sdk, addresses)
            .await
            .expect("expected the stored keys");
        assert_eq!(fetched, expected);
    }
}
