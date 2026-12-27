//! A key in creation cannot say that it is disabled, so a builder given a disabled key would
//! register it enabled. Every builder refuses it before it asks a signer for anything.

use crate::address_funds::{AddressWitness, PlatformAddress};
use crate::bls::native_bls::NativeBlsModule;
use crate::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use crate::identity::identity_factory::IdentityFactory;
use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
use crate::identity::signer::Signer;
use crate::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use crate::identity::{Identity, IdentityPublicKey, KeyID};
use crate::prelude::AssetLockProof;
use crate::state_transition::identity_create_from_addresses_transition::methods::IdentityCreateFromAddressesTransitionMethodsV0;
use crate::state_transition::identity_create_from_addresses_transition::v0::IdentityCreateFromAddressesTransitionV0;
use crate::state_transition::identity_create_transition::methods::IdentityCreateTransitionMethodsV0;
use crate::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
use crate::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;
use crate::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use crate::ProtocolError;
use platform_value::BinaryData;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;
use std::fmt::Debug;

const DISABLED_KEY_ID: KeyID = 1;

/// Fails the test when a builder asks it for a signature.
#[derive(Debug)]
struct UnaskedSigner;

#[async_trait::async_trait]
impl<K: Debug + Send + Sync> Signer<K> for UnaskedSigner {
    async fn sign(&self, key: &K, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        panic!("asked to sign with {key:?}")
    }

    async fn sign_create_witness(
        &self,
        key: &K,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("asked for a witness of {key:?}")
    }

    fn can_sign_with(&self, _: &K) -> bool {
        true
    }
}

fn disabled_key() -> IdentityPublicKey {
    let (mut key, _) = IdentityPublicKey::random_ecdsa_high_level_authentication_key(
        DISABLED_KEY_ID,
        Some(2),
        PlatformVersion::latest(),
    )
    .expect("high key");
    key.set_disabled_at(1);
    key
}

/// An enabled MASTER key (id 0) and a disabled HIGH key (id 1).
fn identity() -> Identity {
    let platform_version = PlatformVersion::latest();
    let mut identity = Identity::random_identity(0, Some(1), platform_version).expect("identity");
    let (master, _) =
        IdentityPublicKey::random_ecdsa_master_authentication_key(0, Some(1), platform_version)
            .expect("master key");
    identity.set_public_keys(BTreeMap::from([
        (0, master),
        (DISABLED_KEY_ID, disabled_key()),
    ]));
    identity
}

fn asset_lock_proof() -> AssetLockProof {
    AssetLockProof::Chain(ChainAssetLockProof::new(1, [7u8; 36]))
}

fn assert_refused<T: Debug>(result: Result<T, ProtocolError>) {
    assert!(
        matches!(
            &result,
            Err(ProtocolError::PublicKeyIsDisabledError(error))
                if error.public_key_id() == DISABLED_KEY_ID
        ),
        "{result:?}"
    );
}

#[tokio::test]
async fn should_refuse_a_disabled_key_in_an_identity_create() {
    assert_refused(
        IdentityCreateTransitionV0::try_from_identity_with_signer_and_private_key(
            &identity(),
            asset_lock_proof(),
            &[1u8; 32],
            &UnaskedSigner,
            &NativeBlsModule,
            0,
            PlatformVersion::latest(),
        )
        .await,
    );
}

/// The unsigned create a caller signs itself, which cannot recover that a key was disabled.
#[test]
fn should_refuse_a_disabled_key_in_an_unsigned_identity_create() {
    let platform_version = PlatformVersion::latest();
    assert_refused(IdentityCreateTransitionV0::try_from_identity(
        &identity(),
        asset_lock_proof(),
        platform_version,
    ));

    let factory = IdentityFactory::new(platform_version.protocol_version);
    assert_refused(factory.create_identity_create_transition(&identity(), asset_lock_proof()));
    assert_refused(factory.create_identity_with_create_transition(
        identity().public_keys().clone(),
        asset_lock_proof(),
    ));
}

#[tokio::test]
async fn should_refuse_a_disabled_key_in_an_identity_create_from_addresses() {
    assert_refused(
        IdentityCreateFromAddressesTransitionV0::try_from_inputs_with_signer(
            &identity(),
            BTreeMap::from([(PlatformAddress::P2pkh([3u8; 20]), (1, 1_000_000))]),
            None,
            Vec::new(),
            &UnaskedSigner,
            &UnaskedSigner,
            0,
            PlatformVersion::latest(),
        )
        .await,
    );
}

/// Only the keys an update adds are judged: an identity may hold disabled keys.
#[tokio::test]
async fn should_refuse_adding_a_disabled_key_in_an_identity_update() {
    assert_refused(
        IdentityUpdateTransitionV0::try_from_identity_with_signer(
            &identity(),
            &0,
            vec![disabled_key()],
            Vec::new(),
            1,
            0,
            &UnaskedSigner,
            PlatformVersion::latest(),
            None,
        )
        .await,
    );
}

/// The helpers that sign one key for a caller that puts the transition together itself.
#[tokio::test]
async fn should_refuse_to_sign_the_proof_of_possession_of_a_disabled_key() {
    let platform_version = PlatformVersion::latest();
    assert_refused(
        IdentityPublicKeyInCreation::from_public_key_signed_external(
            disabled_key(),
            b"signable bytes",
            &UnaskedSigner,
            platform_version,
        )
        .await,
    );
    // Not a private key: signing with it would give another error
    assert_refused(
        IdentityPublicKeyInCreation::from_public_key_signed_with_private_key(
            disabled_key(),
            b"signable bytes",
            &[],
            &NativeBlsModule,
            platform_version,
        ),
    );
}
