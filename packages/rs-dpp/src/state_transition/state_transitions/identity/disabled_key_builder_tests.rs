//! A key in creation carries no `disabled_at`, so the identity create, create from addresses
//! and update builders would register a disabled key as an enabled one. From protocol version
//! 16 they refuse it before anything is signed; at earlier versions they build as they always
//! have.

use crate::address_funds::{AddressWitness, PlatformAddress};
use crate::bls::native_bls::NativeBlsModule;
use crate::consensus::signature::PublicKeyIsDisabledError;
use crate::identity::accessors::IdentitySettersV0;
use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
use crate::identity::signer::Signer;
use crate::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use crate::identity::{Identity, IdentityPublicKey, KeyID};
use crate::prelude::AssetLockProof;
use crate::state_transition::identity_create_from_addresses_transition::methods::IdentityCreateFromAddressesTransitionMethodsV0;
use crate::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
use crate::state_transition::identity_create_transition::methods::IdentityCreateTransitionMethodsV0;
use crate::state_transition::identity_create_transition::IdentityCreateTransition;
use crate::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;
use crate::state_transition::identity_update_transition::IdentityUpdateTransition;
use crate::state_transition::StateTransition;
use crate::ProtocolError;
use platform_value::BinaryData;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;
use std::sync::Mutex;

const DISABLED_KEY_ID: KeyID = 1;

/// Signs anything with a placeholder signature and records the keys it was asked for.
#[derive(Debug, Default)]
struct RecordingSigner {
    asked: Mutex<Vec<KeyID>>,
}

impl RecordingSigner {
    fn asked(&self) -> Vec<KeyID> {
        self.asked.lock().expect("signer record").clone()
    }
}

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for RecordingSigner {
    async fn sign(&self, key: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.asked.lock().expect("signer record").push(key.id());
        Ok(BinaryData::new(vec![0u8; 65]))
    }

    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(ProtocolError::Generic("no address witness".to_string()))
    }

    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

/// An address signer that refuses, so a build that gets as far as the inputs stops there.
#[derive(Debug)]
struct RefusingAddressSigner;

#[async_trait::async_trait]
impl Signer<PlatformAddress> for RefusingAddressSigner {
    async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        Err(ProtocolError::Generic("address signer reached".to_string()))
    }

    async fn sign_create_witness(
        &self,
        _: &PlatformAddress,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(ProtocolError::Generic("address signer reached".to_string()))
    }

    fn can_sign_with(&self, _: &PlatformAddress) -> bool {
        true
    }
}

fn disabled_key(platform_version: &PlatformVersion) -> IdentityPublicKey {
    let (mut key, _) = IdentityPublicKey::random_ecdsa_high_level_authentication_key(
        DISABLED_KEY_ID,
        Some(2),
        platform_version,
    )
    .expect("high key");
    key.set_disabled_at(1);
    key
}

/// An identity with an enabled MASTER key (id 0) and a disabled HIGH key (id 1).
fn identity_with_a_disabled_key(platform_version: &PlatformVersion) -> Identity {
    let mut identity = Identity::random_identity(0, Some(1), platform_version).expect("identity");
    let (master, _) =
        IdentityPublicKey::random_ecdsa_master_authentication_key(0, Some(1), platform_version)
            .expect("master key");
    identity.set_public_keys(BTreeMap::from([
        (0, master),
        (DISABLED_KEY_ID, disabled_key(platform_version)),
    ]));
    identity
}

fn is_disabled_key_refusal(result: &Result<StateTransition, ProtocolError>) -> bool {
    matches!(
        result,
        Err(ProtocolError::PublicKeyIsDisabledError(error))
            if *error == PublicKeyIsDisabledError::new(DISABLED_KEY_ID)
    )
}

fn version_15() -> &'static PlatformVersion {
    PlatformVersion::get(15).expect("protocol version 15")
}

async fn create(
    platform_version: &PlatformVersion,
) -> (Result<StateTransition, ProtocolError>, Vec<KeyID>) {
    let identity = identity_with_a_disabled_key(platform_version);
    let signer = RecordingSigner::default();
    let result = IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
        &identity,
        AssetLockProof::Chain(ChainAssetLockProof::new(1, [7u8; 36])),
        &[1u8; 32],
        &signer,
        &NativeBlsModule,
        0,
        platform_version,
    )
    .await;
    (result, signer.asked())
}

#[tokio::test]
async fn should_refuse_a_disabled_key_in_an_identity_create_from_protocol_version_16() {
    let (refused, asked) = create(PlatformVersion::latest()).await;
    assert!(is_disabled_key_refusal(&refused), "{refused:?}");
    assert!(asked.is_empty(), "nothing is signed: {asked:?}");
}

#[tokio::test]
async fn should_build_an_identity_create_with_a_disabled_key_before_protocol_version_16() {
    let (built, _) = create(version_15()).await;
    let StateTransition::IdentityCreate(transition) = built.expect("built as before") else {
        panic!("an identity create");
    };
    use crate::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
    use crate::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
    assert!(transition
        .public_keys()
        .iter()
        .any(|key| key.id() == DISABLED_KEY_ID));
}

async fn create_from_addresses(
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    let identity = identity_with_a_disabled_key(platform_version);
    IdentityCreateFromAddressesTransition::try_from_inputs_with_signer(
        &identity,
        BTreeMap::from([(PlatformAddress::P2pkh([3u8; 20]), (1, 1_000_000))]),
        None,
        Vec::new(),
        &RecordingSigner::default(),
        &RefusingAddressSigner,
        0,
        platform_version,
    )
    .await
}

#[tokio::test]
async fn should_refuse_a_disabled_key_in_an_identity_create_from_addresses_from_protocol_version_16(
) {
    let refused = create_from_addresses(PlatformVersion::latest()).await;
    assert!(is_disabled_key_refusal(&refused), "{refused:?}");
}

#[tokio::test]
async fn should_not_refuse_a_disabled_key_in_an_identity_create_from_addresses_before_protocol_version_16(
) {
    let result = create_from_addresses(version_15()).await;
    assert!(
        matches!(&result, Err(ProtocolError::Generic(message)) if message == "address signer reached"),
        "the build goes on to the inputs: {result:?}"
    );
}

async fn update(platform_version: &PlatformVersion) -> Result<StateTransition, ProtocolError> {
    let identity = identity_with_a_disabled_key(platform_version);
    IdentityUpdateTransition::try_from_identity_with_signer(
        &identity,
        &0,
        vec![disabled_key(platform_version)],
        Vec::new(),
        1,
        0,
        &RecordingSigner::default(),
        platform_version,
        None,
    )
    .await
}

#[tokio::test]
async fn should_refuse_adding_a_disabled_key_in_an_identity_update_from_protocol_version_16() {
    let refused = update(PlatformVersion::latest()).await;
    assert!(is_disabled_key_refusal(&refused), "{refused:?}");
}

#[tokio::test]
async fn should_build_an_identity_update_adding_a_disabled_key_before_protocol_version_16() {
    let StateTransition::IdentityUpdate(transition) =
        update(version_15()).await.expect("built as before")
    else {
        panic!("an identity update");
    };
    use crate::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
    assert_eq!(transition.public_keys_to_add().len(), 1);
}

#[test]
fn should_select_the_refusing_builders_only_at_protocol_version_16() {
    for version in 1..=15 {
        let conversions = &PlatformVersion::get(version)
            .expect("known version")
            .dpp
            .state_transition_conversion_versions;
        assert_eq!(
            conversions.identity_to_identity_create_transition_with_signer,
            0
        );
        assert_eq!(
            conversions.inputs_to_identity_create_from_addresses_transition_with_signer,
            0
        );
        assert_eq!(
            conversions.identity_to_identity_update_transition_with_signer,
            0
        );
    }
    let latest = &PlatformVersion::latest()
        .dpp
        .state_transition_conversion_versions;
    assert_eq!(latest.identity_to_identity_create_transition_with_signer, 1);
    assert_eq!(
        latest.inputs_to_identity_create_from_addresses_transition_with_signer,
        1
    );
    assert_eq!(latest.identity_to_identity_update_transition_with_signer, 1);
}
