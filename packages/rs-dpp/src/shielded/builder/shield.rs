use std::collections::BTreeMap;

use crate::address_funds::AddressFundsFeeStrategy;
use crate::address_funds::{OrchardAddress, PlatformAddress};
use crate::fee::Credits;
use crate::identity::signer::Signer;
use crate::prelude::{AddressNonce, UserFeeIncrease};
use crate::shielded::shield_extra_sighash_data;
use crate::state_transition::shield_transition::methods::ShieldTransitionMethodsV0;
use crate::state_transition::shield_transition::v0::ShieldTransitionV0;
use crate::state_transition::shield_transition::ShieldTransition;
use crate::state_transition::split_form::sign::AddressInput;
use crate::state_transition::split_form::{require_split_form, RawStateTransition};
use crate::state_transition::StateTransition;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

use super::split_form::{
    check_pool_amount, check_value_balance, prove_and_sign_bundles, single_bundle, UnprovenBundle,
};
use super::{
    build_output_only_bundle, output_only_bundle_builder, serialize_authorized_bundle,
    OrchardProver, SerializedBundle,
};

/// Builds a Shield state transition (transparent platform addresses -> shielded pool).
///
/// Constructs an output-only Orchard bundle (no spends), proves it, signs the
/// transparent input witnesses, and returns a ready-to-broadcast `StateTransition`.
///
/// # Parameters
/// - `recipient` - Orchard address to receive the shielded note
/// - `shield_amount` - Amount of credits to shield
/// - `inputs` - Platform address inputs with their nonces and balances
/// - `fee_strategy` - How to deduct fees from the transparent inputs
/// - `signer` - Signs each input address witness (ECDSA)
/// - `user_fee_increase` - Fee multiplier (0 = 100% base fee)
/// - `prover` - Orchard prover (holds the Halo 2 proving key; cache with `OnceLock` — ~30s to build)
/// - `memo` - 36-byte structured memo for the recipient (4-byte type tag + 32-byte payload)
/// - `sender_ovk` - The sender's outgoing viewing key (External scope). With `Some`, the
///   recipient output's `out_ciphertext` is encrypted under it so the sender can later
///   recover the sent note (recipient, value, memo) from chain data via OVK recovery —
///   the Zcash outgoing-transaction-history convention. With `None`, a random outgoing
///   cipher key is used and the sent note is unrecoverable by anyone.
/// - `platform_version` - Protocol version
#[allow(clippy::too_many_arguments)]
pub async fn build_shield_transition<S: Signer<PlatformAddress>, P: OrchardProver>(
    recipient: &OrchardAddress,
    shield_amount: u64,
    inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    fee_strategy: AddressFundsFeeStrategy,
    signer: &S,
    user_fee_increase: UserFeeIncrease,
    prover: &P,
    memo: [u8; 36],
    sender_ovk: Option<grovedb_commitment_tree::OutgoingViewingKey>,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    if fee_strategy.is_empty() {
        return Err(ProtocolError::ShieldedBuildError(
            "fee_strategy must have at least one step".to_string(),
        ));
    }

    // Bound to the funding addresses, so nobody else can re-wrap the proved bundle; empty at
    // protocol versions whose verifier predates the binding.
    let extra_sighash_data = shield_extra_sighash_data(&inputs, platform_version)?;

    // Shield (Type 15) never pads with anonymity-set fillers — only the
    // Type 18 ShieldFromAssetLock pool-seeding path does (`dummy_outputs`).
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

    ShieldTransition::try_from_bundle_with_signer(
        inputs,
        sb.actions,
        sb.value_balance.unsigned_abs(),
        sb.anchor,
        sb.proof,
        sb.binding_signature,
        fee_strategy,
        signer,
        user_fee_increase,
        platform_version,
    )
    .await
}

/// Builds the split form of a `Shield`: the transaction and its witness. The recipient, the
/// amount, the inputs, the fee strategy and the outputs-only bundle are those of
/// [`build_shield_transition`].
///
/// `input_signing` holds the signing choices of every input, in the order of `inputs`: the
/// witness form, the redeem script, P2SH signer positions and check bound, the P2PQKH key and
/// form, the P2PQSH set and signers. They fix the declarations of the address slots, which
/// precede the bundle's slot in the signed part, so they are needed before anything is signed.
/// The bundle is proved first, since the signed part also declares the hash of its proof; it
/// then signs the split sighash of its slot, which binds the inputs and the fee strategy, and
/// `signer` makes the witness of each input over its slot message. Each witness is normalized
/// and verified before it is attached; a P2SH check bound below the script's key count is
/// declared in the transaction. The split form must be available at `platform_version`; that is
/// checked before proving.
#[allow(clippy::too_many_arguments)]
pub async fn build_split_shield_transition<S: Signer<PlatformAddress>, P: OrchardProver>(
    recipient: &OrchardAddress,
    shield_amount: u64,
    inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    input_signing: &BTreeMap<PlatformAddress, AddressInput<()>>,
    fee_strategy: AddressFundsFeeStrategy,
    signer: &S,
    user_fee_increase: UserFeeIncrease,
    prover: &P,
    memo: [u8; 36],
    sender_ovk: Option<grovedb_commitment_tree::OutgoingViewingKey>,
    platform_version: &PlatformVersion,
) -> Result<RawStateTransition, ProtocolError> {
    require_split_form(platform_version)?;
    if fee_strategy.is_empty() {
        return Err(ProtocolError::ShieldedBuildError(
            "fee_strategy must have at least one step".to_string(),
        ));
    }
    check_pool_amount("shield amount", shield_amount)?;
    if !inputs.keys().eq(input_signing.keys()) {
        return Err(ProtocolError::ShieldedBuildError(
            "signing choices must match all address inputs".to_string(),
        ));
    }
    // The unproved bundle is not `Send`; it ends with this block, before the signer is
    // awaited, so the future stays `Send`.
    let (transition, signed_part) = {
        let builder = output_only_bundle_builder(recipient, shield_amount, memo, sender_ovk, 0)?;
        let bundle = UnprovenBundle::build(builder, &[])?;
        check_value_balance("shield", &bundle, -(shield_amount as i64))?;
        prove_and_sign_bundles(
            vec![bundle],
            prover,
            |bundles| {
                unsigned_shield(
                    inputs.clone(),
                    shield_amount,
                    single_bundle(bundles)?,
                    fee_strategy.clone(),
                    user_fee_increase,
                    platform_version,
                )
            },
            |transition| {
                transition.address_inputs_split_signed_part(input_signing, platform_version)
            },
            platform_version,
        )?
    };
    let signing = transition
        .sign_address_inputs_external_split(input_signing, signer, platform_version)
        .await?;
    if signing.signed_part() != signed_part {
        return Err(ProtocolError::ShieldedBuildError(
            "the inputs signed another signed part than the bundle".to_string(),
        ));
    }
    signing.into_raw(platform_version)
}

/// The `Shield` of `bundle`, without input witnesses.
fn unsigned_shield(
    inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    amount: u64,
    bundle: SerializedBundle,
    fee_strategy: AddressFundsFeeStrategy,
    user_fee_increase: UserFeeIncrease,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    match platform_version
        .dpp
        .state_transition_serialization_versions
        .shield_state_transition
        .default_current_version
    {
        0 => Ok(ShieldTransitionV0 {
            inputs,
            actions: bundle.actions,
            amount,
            anchor: bundle.anchor,
            proof: bundle.proof,
            binding_signature: bundle.binding_signature,
            fee_strategy,
            user_fee_increase,
            input_witnesses: Vec::new(),
        }
        .into()),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "build_split_shield_transition".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address_funds::AddressFundsFeeStrategyStep;
    use crate::address_funds::AddressWitness;
    use crate::shielded::builder::test_helpers::{test_orchard_address, TestProver};
    use platform_value::BinaryData;

    /// A dummy signer that produces a fake 65-byte signature.
    /// Only used to test the builder pipeline — the signature is not validated here.
    #[derive(Debug)]
    struct DummySigner;

    #[async_trait::async_trait]
    impl Signer<PlatformAddress> for DummySigner {
        async fn sign(
            &self,
            _key: &PlatformAddress,
            _data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            Ok(BinaryData::new(vec![0u8; 65]))
        }

        async fn sign_create_witness(
            &self,
            _key: &PlatformAddress,
            _data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            Ok(AddressWitness::P2pkh {
                signature: BinaryData::new(vec![0u8; 65]),
            })
        }

        fn can_sign_with(&self, _key: &PlatformAddress) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn test_build_shield_empty_fee_strategy() {
        let recipient = test_orchard_address();
        let platform_version = PlatformVersion::latest();
        let result = build_shield_transition(
            &recipient,
            1000,
            BTreeMap::new(),
            vec![], // empty fee strategy
            &DummySigner,
            0,
            &TestProver,
            [0u8; 36],
            None,
            platform_version,
        )
        .await;

        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("fee_strategy must have at least one step"),
            "unexpected error: {}",
            err
        );
    }

    #[tokio::test]
    async fn test_build_shield_transition_valid() {
        let recipient = test_orchard_address();
        let platform_version = PlatformVersion::latest();
        // Create a P2PKH address as input
        let input_address = PlatformAddress::P2pkh([1u8; 20]);
        let mut inputs = BTreeMap::new();
        inputs.insert(input_address, (0u32, 100_000u64));

        let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];

        let result = build_shield_transition(
            &recipient,
            50_000,
            inputs,
            fee_strategy,
            &DummySigner,
            0,
            &TestProver,
            [0u8; 36],
            None,
            platform_version,
        )
        .await;

        assert!(result.is_ok(), "expected Ok, got: {:?}", result.err());
        match result.unwrap() {
            StateTransition::Shield(_) => {} // correct variant
            other => panic!("expected Shield variant, got {:?}", other),
        }
    }

    // ------------------------------------------------------------
    // Extra coverage: error/edge paths not exercised above.
    // ------------------------------------------------------------

    #[tokio::test]
    async fn test_build_shield_multiple_inputs_all_plumbed() {
        // Multiple input addresses should each produce their own witness
        // signature and flow through the downstream Shield transition.
        let recipient = test_orchard_address();
        let platform_version = PlatformVersion::latest();

        let mut inputs = BTreeMap::new();
        inputs.insert(PlatformAddress::P2pkh([1u8; 20]), (0u32, 100_000u64));
        inputs.insert(PlatformAddress::P2pkh([2u8; 20]), (0u32, 200_000u64));
        inputs.insert(PlatformAddress::P2pkh([3u8; 20]), (0u32, 300_000u64));

        let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];

        let result = build_shield_transition(
            &recipient,
            50_000,
            inputs,
            fee_strategy,
            &DummySigner,
            0,
            &TestProver,
            [0u8; 36],
            None,
            platform_version,
        )
        .await;
        assert!(
            result.is_ok(),
            "multi-input shield should succeed: {:?}",
            result.err()
        );
    }

    #[tokio::test]
    async fn test_build_shield_user_fee_increase_non_zero_succeeds() {
        // The user_fee_increase param just flows through as metadata.
        // A non-zero value should not fail the bundle build.
        let recipient = test_orchard_address();
        let platform_version = PlatformVersion::latest();
        let input_address = PlatformAddress::P2pkh([5u8; 20]);
        let mut inputs = BTreeMap::new();
        inputs.insert(input_address, (0u32, 500_000u64));

        let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];

        let result = build_shield_transition(
            &recipient,
            100_000,
            inputs,
            fee_strategy,
            &DummySigner,
            42, // non-zero fee increase
            &TestProver,
            [9u8; 36],
            None,
            platform_version,
        )
        .await;
        assert!(
            result.is_ok(),
            "non-zero user_fee_increase should succeed: {:?}",
            result.err()
        );
    }

    #[tokio::test]
    async fn test_build_shield_memo_is_fully_plumbed() {
        // Any 36-byte memo should be accepted — this test is a guard
        // against accidental panics/regressions in memo handling.
        let recipient = test_orchard_address();
        let platform_version = PlatformVersion::latest();
        let input_address = PlatformAddress::P2pkh([9u8; 20]);
        let mut inputs = BTreeMap::new();
        inputs.insert(input_address, (5u32, 200_000u64));

        let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];
        let mut memo = [0u8; 36];
        for (i, b) in memo.iter_mut().enumerate() {
            *b = i as u8;
        }

        let result = build_shield_transition(
            &recipient,
            80_000,
            inputs,
            fee_strategy,
            &DummySigner,
            0,
            &TestProver,
            memo,
            None,
            platform_version,
        )
        .await;
        assert!(
            result.is_ok(),
            "varied memo should succeed: {:?}",
            result.err()
        );
    }
}
