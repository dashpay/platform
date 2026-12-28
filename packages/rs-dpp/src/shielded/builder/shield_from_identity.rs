use crate::address_funds::OrchardAddress;
use crate::identity::accessors::IdentityGettersV0;
use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use crate::identity::signer::Signer;
use crate::identity::{Identity, IdentityPublicKey, KeyID};
use crate::prelude::{Identifier, IdentityNonce, UserFeeIncrease};
use crate::shielded::shield_from_identity_extra_sighash_data;
use crate::state_transition::shield_from_identity_transition::methods::ShieldFromIdentityTransitionMethodsV0;
use crate::state_transition::shield_from_identity_transition::v0::{
    shield_from_identity_signing_key, ShieldFromIdentityTransitionV0,
};
use crate::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
use crate::state_transition::split_form::{
    require_split_form, split_signed_part, RawStateTransition,
};
use crate::state_transition::{
    GetDataContractSecurityLevelRequirementFn, StateTransition, StateTransitionSigningOptions,
};
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

use super::split_form::{
    check_pool_amount, check_value_balance, prove_and_sign_bundles, single_bundle, UnprovenBundle,
};
use super::{
    build_output_only_bundle, output_only_bundle_builder, serialize_authorized_bundle,
    OrchardProver, SerializedBundle,
};

/// Build a `ShieldFromIdentity` transition: prove an outputs-only Orchard bundle
/// paying `shield_amount` to `recipient`, then identity-sign it with a TRANSFER key.
///
/// The identity nonce must already be the next nonce for `identity` (the SDK
/// fetches it); `amount + fee` is debited from the identity balance at execution.
#[allow(clippy::too_many_arguments)]
pub async fn build_shield_from_identity_transition<
    S: Signer<IdentityPublicKey>,
    P: OrchardProver,
>(
    identity: &Identity,
    recipient: &OrchardAddress,
    shield_amount: u64,
    nonce: IdentityNonce,
    signer: &S,
    signing_transfer_key_to_use: Option<&IdentityPublicKey>,
    user_fee_increase: UserFeeIncrease,
    prover: &P,
    memo: [u8; 36],
    sender_ovk: Option<grovedb_commitment_tree::OutgoingViewingKey>,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    if shield_amount == 0 {
        return Err(ProtocolError::ShieldedBuildError(
            "shield amount must be greater than zero".to_string(),
        ));
    }

    // Bound to the funding identity, so no other identity can sign the proved bundle into a
    // transition of its own.
    let extra_sighash_data =
        shield_from_identity_extra_sighash_data(&identity.id().to_buffer(), platform_version)?;
    let bundle = build_output_only_bundle(
        recipient,
        shield_amount,
        memo,
        sender_ovk,
        0,
        &extra_sighash_data,
        prover,
    )?;
    let sb = serialize_authorized_bundle(&bundle);

    ShieldFromIdentityTransition::try_from_bundle_with_identity_signer(
        identity,
        sb.value_balance.unsigned_abs(),
        sb.actions,
        sb.anchor,
        sb.proof,
        sb.binding_signature,
        user_fee_increase,
        signer,
        signing_transfer_key_to_use,
        nonce,
        platform_version,
    )
    .await
}

/// Builds the split form of a `ShieldFromIdentity`: the transaction and its witness. The
/// parameters, the key choice and the outputs-only bundle are those of
/// [`build_shield_from_identity_transition`]. The signed part declares the signing key id and
/// the hash of the proof, so the key is chosen and the bundle proved first; the bundle then
/// signs the split sighash of its slot, which binds the identity, the amount and the nonce,
/// and the identity key signs its slot message. The split form must be available at
/// `platform_version`; that is checked before proving.
#[allow(clippy::too_many_arguments)]
pub async fn build_split_shield_from_identity_transition<
    S: Signer<IdentityPublicKey>,
    P: OrchardProver,
>(
    identity: &Identity,
    recipient: &OrchardAddress,
    shield_amount: u64,
    nonce: IdentityNonce,
    signer: &S,
    signing_transfer_key_to_use: Option<&IdentityPublicKey>,
    user_fee_increase: UserFeeIncrease,
    prover: &P,
    memo: [u8; 36],
    sender_ovk: Option<grovedb_commitment_tree::OutgoingViewingKey>,
    platform_version: &PlatformVersion,
) -> Result<RawStateTransition, ProtocolError> {
    require_split_form(platform_version)?;
    check_pool_amount("shield amount", shield_amount)?;
    let identity_public_key = shield_from_identity_signing_key(
        identity,
        signer,
        signing_transfer_key_to_use,
        platform_version,
    )?;
    let identity_id = identity.id();
    let signature_public_key_id = identity_public_key.id();
    // The unproved bundle is not `Send`; it ends with this block, before the signer is
    // awaited, so the future stays `Send`.
    let (mut transition, _) = {
        let builder = output_only_bundle_builder(recipient, shield_amount, memo, sender_ovk, 0)?;
        let bundle = UnprovenBundle::build(builder, &[])?;
        check_value_balance("shield from identity", &bundle, -(shield_amount as i64))?;
        prove_and_sign_bundles(
            vec![bundle],
            prover,
            |bundles| {
                unsigned_shield_from_identity(
                    identity_id,
                    shield_amount,
                    single_bundle(bundles)?,
                    nonce,
                    user_fee_increase,
                    signature_public_key_id,
                    platform_version,
                )
            },
            |transition| split_signed_part(transition, platform_version),
            platform_version,
        )?
    };
    transition
        .sign_external_split(
            identity_public_key,
            signer,
            None::<GetDataContractSecurityLevelRequirementFn>,
            StateTransitionSigningOptions::default(),
            platform_version,
        )
        .await?;
    RawStateTransition::split(
        &transition,
        Some(identity_public_key.key_type()),
        platform_version,
    )
}

/// The `ShieldFromIdentity` of `bundle`, declaring the signing key id and without a signature.
fn unsigned_shield_from_identity(
    identity_id: Identifier,
    amount: u64,
    bundle: SerializedBundle,
    nonce: IdentityNonce,
    user_fee_increase: UserFeeIncrease,
    signature_public_key_id: KeyID,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    match platform_version
        .dpp
        .state_transition_serialization_versions
        .shield_from_identity_state_transition
        .default_current_version
    {
        0 => Ok(ShieldFromIdentityTransitionV0 {
            identity_id,
            amount,
            actions: bundle.actions,
            anchor: bundle.anchor,
            proof: bundle.proof,
            binding_signature: bundle.binding_signature,
            nonce,
            user_fee_increase,
            signature_public_key_id,
            signature: Default::default(),
        }
        .into()),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "build_split_shield_from_identity_transition".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address_funds::AddressWitness;
    use crate::identity::accessors::IdentityGettersV0;
    use crate::identity::identity_public_key::accessors::v0::{
        IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
    };
    use crate::identity::{KeyType, Purpose, SecurityLevel};
    use crate::shielded::builder::test_helpers::{test_orchard_address, TestProver};
    use crate::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;
    use crate::state_transition::StateTransitionIdentitySigned;
    use platform_value::BinaryData;
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    #[derive(Debug)]
    struct DummySigner;

    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for DummySigner {
        async fn sign(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            Ok(BinaryData::new(vec![0u8; 65]))
        }

        async fn sign_create_witness(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            Err(ProtocolError::ShieldedBuildError(
                "identity signer never creates address witnesses".to_string(),
            ))
        }

        fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
            true
        }
    }

    fn identity_with_transfer_key() -> Identity {
        let platform_version = PlatformVersion::latest();
        let mut identity =
            Identity::random_identity(0, Some(1), platform_version).expect("identity");
        let mut rng = StdRng::seed_from_u64(42);
        let (key, _) = IdentityPublicKey::random_key_with_known_attributes(
            0,
            &mut rng,
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
            None,
            platform_version,
        )
        .expect("transfer key");
        identity.add_public_key(key);
        identity
    }

    #[tokio::test]
    async fn test_build_shield_from_identity_rejects_zero_amount() {
        let identity = identity_with_transfer_key();
        let result = build_shield_from_identity_transition(
            &identity,
            &test_orchard_address(),
            0,
            1,
            &DummySigner,
            None,
            0,
            &TestProver,
            [0u8; 36],
            None,
            PlatformVersion::latest(),
        )
        .await;
        let err = result
            .expect_err("zero amount must be rejected")
            .to_string();
        assert!(err.contains("greater than zero"), "unexpected error: {err}");
    }

    #[tokio::test]
    async fn test_build_shield_from_identity_transition_valid() {
        let identity = identity_with_transfer_key();
        let result = build_shield_from_identity_transition(
            &identity,
            &test_orchard_address(),
            50_000,
            7,
            &DummySigner,
            None,
            3,
            &TestProver,
            [0u8; 36],
            None,
            PlatformVersion::latest(),
        )
        .await;
        let st = result.expect("expected a built transition");
        let StateTransition::ShieldFromIdentity(t) = st else {
            panic!("expected ShieldFromIdentity, got {st:?}");
        };
        assert_eq!(t.identity_id(), identity.id());
        assert_eq!(t.amount(), 50_000);
        assert_eq!(t.nonce(), 7);
        assert!(!t.actions().is_empty());
        let key = identity
            .get_first_public_key_matching(
                Purpose::TRANSFER,
                SecurityLevel::full_range().into(),
                KeyType::all_key_types().into(),
                false,
            )
            .expect("transfer key");
        assert_eq!(t.signature_public_key_id(), key.id());
    }

    /// Platform refuses a shield signed with a disabled key at every protocol version, so the
    /// automatic choice passes over one.
    #[tokio::test]
    async fn should_sign_with_an_enabled_transfer_key_when_a_lower_one_is_disabled() {
        let platform_version = PlatformVersion::latest();
        let mut identity = identity_with_transfer_key();
        identity
            .public_keys_mut()
            .get_mut(&0)
            .expect("key 0")
            .set_disabled_at(1);
        let (enabled, _) = IdentityPublicKey::random_key_with_known_attributes(
            1,
            &mut StdRng::seed_from_u64(43),
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
            None,
            platform_version,
        )
        .expect("transfer key");
        identity.add_public_key(enabled);

        let st = build_shield_from_identity_transition(
            &identity,
            &test_orchard_address(),
            50_000,
            7,
            &DummySigner,
            None,
            3,
            &TestProver,
            [0u8; 36],
            None,
            platform_version,
        )
        .await
        .expect("the enabled key signs");
        let StateTransition::ShieldFromIdentity(t) = st else {
            panic!("expected ShieldFromIdentity, got {st:?}");
        };
        assert_eq!(t.signature_public_key_id(), 1);
    }
}
