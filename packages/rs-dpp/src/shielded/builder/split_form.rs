//! Proving and signing the bundles of a transition in the split form.
//!
//! In the split form every bundle signature signs the split sighash of its slot, a digest of
//! the signed part, and the signed part declares the hash of each proof. So the order is:
//! build every bundle, prove every bundle, assemble the transition with its proofs and without
//! signatures, compute each bundle's split sighash from the signed part, sign, and split the
//! signed transition into its transaction and witness.

use grovedb_commitment_tree::{
    Authorized, Builder, Bundle, DashMemo, ProvingKey, SpendAuthorizingKey,
};
use rand::rngs::OsRng;

use super::{serialize_authorized_bundle, OrchardProver, SerializedBundle, SpendableNote};
use crate::balances::credits::TokenAmount;
use crate::group::GroupStateTransitionInfo;
use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use crate::identity::signer::Signer;
use crate::identity::{IdentityPublicKey, SecurityLevel};
use crate::prelude::{Identifier, IdentityNonce, UserFeeIncrease};
use crate::shielded::split_bundle_sighash;
use crate::state_transition::batch_transition::batched_transition::{
    BatchedTransition, TokenTransition,
};
use crate::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use crate::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use crate::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use crate::state_transition::split_form::{
    require_split_form, split_bundle_sighashes, split_signed_part, RawStateTransition,
};
use crate::state_transition::state_transitions::shielded::common_validation::validate_action_count;
use crate::state_transition::{StateTransition, StateTransitionSigningOptions};
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

/// Signs a proved bundle over the sighash it is given, with fresh randomness on every call.
pub(crate) type SignOverFn =
    dyn Fn([u8; 32]) -> Result<Bundle<Authorized, i64, DashMemo>, ProtocolError>;

type ProveFn = dyn FnOnce(&ProvingKey) -> Result<Box<SignOverFn>, ProtocolError>;

/// An Orchard bundle that is built and not yet proved, with the keys that sign its spends.
///
/// Building adds Orchard's padding actions, so the actions (without their signatures), the
/// flags, the value balance, the anchor and the commitment over them are final here. Proving
/// adds the proof and signing adds the signatures; neither changes them.
pub(crate) struct UnprovenBundle {
    commitment: [u8; 32],
    value_balance: i64,
    action_count: usize,
    prove: Box<ProveFn>,
}

impl UnprovenBundle {
    /// Builds the bundle `builder` describes. `signing_keys` sign its real spends; Orchard
    /// signs its padding spends with keys of their own.
    pub(crate) fn build(
        builder: Builder<DashMemo>,
        signing_keys: &[SpendAuthorizingKey],
    ) -> Result<Self, ProtocolError> {
        let (unproven, _) = builder
            .build::<i64>(&mut OsRng)
            .map_err(|e| {
                ProtocolError::ShieldedBuildError(format!("failed to build bundle: {:?}", e))
            })?
            .ok_or_else(|| {
                ProtocolError::ShieldedBuildError("bundle was empty after build".to_string())
            })?;
        let commitment = unproven.commitment().into();
        let value_balance = *unproven.value_balance();
        let action_count = unproven.actions().len();
        let signing_keys = signing_keys.to_vec();
        let prove = move |proving_key: &ProvingKey| {
            let proven =
                orchard_prover::create_proof(unproven, proving_key, &mut OsRng).map_err(|e| {
                    ProtocolError::ShieldedBuildError(format!("failed to create proof: {:?}", e))
                })?;
            let sign = move |sighash: [u8; 32]| {
                proven
                    .clone()
                    .apply_signatures(OsRng, sighash, &signing_keys)
                    .map_err(|e| {
                        ProtocolError::ShieldedBuildError(format!(
                            "failed to apply signatures: {:?}",
                            e
                        ))
                    })
            };
            Ok(Box::new(sign) as Box<SignOverFn>)
        };
        Ok(Self {
            commitment,
            value_balance,
            action_count,
            prove: Box::new(prove),
        })
    }

    /// The Orchard commitment of the bundle's effecting data.
    pub(crate) fn commitment(&self) -> [u8; 32] {
        self.commitment
    }

    /// The bundle's value balance: positive when value leaves the pool.
    pub(crate) fn value_balance(&self) -> i64 {
        self.value_balance
    }

    /// The number of actions, padding included.
    pub(crate) fn action_count(&self) -> usize {
        self.action_count
    }

    /// Proves the bundle and returns the step that signs it.
    pub(crate) fn prove<P: OrchardProver>(
        self,
        prover: &P,
    ) -> Result<Box<SignOverFn>, ProtocolError> {
        (self.prove)(prover.proving_key())
    }
}

/// Orchard returns the proof of a bundle only once the bundle is authorized, and the split
/// sighash covers the hash of the proof. A copy of the proved bundle is therefore signed over
/// this digest, which no transaction signs (it would take a SHA-256 output of zero); its proof
/// and its effecting data are kept and its signatures are discarded.
const PROOF_READING_SIGHASH: [u8; 32] = [0; 32];

/// A proved bundle: its fields with the proof and without signatures, and its signing step.
struct ProvedBundle {
    unsigned: SerializedBundle,
    sign: Box<SignOverFn>,
}

fn prove_unsigned<P: OrchardProver>(
    bundle: UnprovenBundle,
    prover: &P,
) -> Result<ProvedBundle, ProtocolError> {
    let sign = bundle.prove(prover)?;
    let mut unsigned = serialize_authorized_bundle(&sign(PROOF_READING_SIGHASH)?);
    for action in &mut unsigned.actions {
        action.spend_auth_sig = [0; 64];
    }
    unsigned.binding_signature = [0; 64];
    Ok(ProvedBundle { unsigned, sign })
}

/// Refuses a bundle whose action count the protocol version does not allow, before it is
/// proved: the split form refuses to encode it, and proving it would be wasted work.
fn check_action_counts(
    bundles: &[UnprovenBundle],
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    let max_actions = platform_version
        .system_limits
        .max_shielded_transition_actions;
    for bundle in bundles {
        let validation = validate_action_count(bundle.action_count(), max_actions);
        if let Some(error) = validation.errors.first() {
            return Err(ProtocolError::ShieldedBuildError(format!(
                "invalid shielded bundle action count: {error}"
            )));
        }
    }
    Ok(())
}

/// Proves and signs `bundles`, the bundles of one transition in slot order, and returns the
/// split form of the signed transition: its transaction and its witness.
///
/// `assemble` builds the transition from serialized bundles given in the same order. It is
/// called twice: with the proofs and zeroed signatures, which fixes the signed part, and then
/// with the signatures. The bundle at position `i` is signed over the split sighash of bundle
/// index `i`. The protocol version must have the split form and every bundle an action count it
/// allows; both are checked before anything is proved.
pub(crate) fn prove_and_sign_split<P: OrchardProver>(
    bundles: Vec<UnprovenBundle>,
    prover: &P,
    assemble: impl Fn(Vec<SerializedBundle>) -> Result<StateTransition, ProtocolError>,
    platform_version: &PlatformVersion,
) -> Result<RawStateTransition, ProtocolError> {
    let (transition, _) = prove_and_sign_bundles(
        bundles,
        prover,
        assemble,
        |transition| split_signed_part(transition, platform_version),
        platform_version,
    )?;
    RawStateTransition::split(&transition, None, platform_version)
}

/// Proves `bundles`, the bundles of one transition in slot order, and signs each of them;
/// returns the transition with its bundle signatures and without any other signature, together
/// with the shared prefix used to sign the remaining slots.
///
/// `assemble` builds the transition from serialized bundles given in the same order, with every
/// declaration of its other slots in place: the signing key id, the keys being added, the
/// address inputs. It is called twice: with the proofs and zeroed signatures, which fixes the
/// signed part, and then with the bundle signatures. `signed_part_of` computes the signed part
/// of an assembled transition; the bundle at position `i` is signed over the split sighash of
/// bundle index `i` of it, and signing must not change it. The protocol version must have the
/// split form and every bundle an action count it allows; both are checked before anything is
/// proved.
///
/// It is synchronous on purpose: the unproved bundles and their signing steps are not `Send`,
/// and the async builders drop them here, before they await a signer, so their futures are
/// `Send`.
pub(crate) fn prove_and_sign_bundles<P: OrchardProver>(
    bundles: Vec<UnprovenBundle>,
    prover: &P,
    assemble: impl Fn(Vec<SerializedBundle>) -> Result<StateTransition, ProtocolError>,
    signed_part_of: impl Fn(&StateTransition) -> Result<Vec<u8>, ProtocolError>,
    platform_version: &PlatformVersion,
) -> Result<(StateTransition, Vec<u8>), ProtocolError> {
    require_split_form(platform_version)?;
    check_action_counts(&bundles, platform_version)?;
    let proved = bundles
        .into_iter()
        .map(|bundle| prove_unsigned(bundle, prover))
        .collect::<Result<Vec<_>, _>>()?;
    let unsigned = assemble(
        proved
            .iter()
            .map(|bundle| bundle.unsigned.clone())
            .collect(),
    )?;
    let signed_part = signed_part_of(&unsigned)?;
    let mut signed = Vec::with_capacity(proved.len());
    for (bundle_index, bundle) in proved.into_iter().enumerate() {
        let bundle_index = u8::try_from(bundle_index).map_err(|_| {
            ProtocolError::ShieldedBuildError("too many shielded bundles".to_string())
        })?;
        let authorized = (bundle.sign)(split_bundle_sighash(&signed_part, bundle_index))?;
        signed.push(serialize_authorized_bundle(&authorized));
    }
    let transition = assemble(signed)?;
    if signed_part_of(&transition)? != signed_part {
        return Err(ProtocolError::ShieldedBuildError(
            "signing changed the signed part of the split form".to_string(),
        ));
    }
    Ok((transition, signed_part))
}

/// The one bundle of a single-bundle transition, from what [`prove_and_sign_split`] passes to
/// its `assemble` step.
pub(crate) fn single_bundle(
    bundles: Vec<SerializedBundle>,
) -> Result<SerializedBundle, ProtocolError> {
    let [bundle]: [SerializedBundle; 1] = bundles.try_into().map_err(|_| {
        ProtocolError::ShieldedBuildError("expected exactly one shielded bundle".to_string())
    })?;
    Ok(bundle)
}

/// The token bundle and the credit fee bundle of a two-bundle transition, in that order.
pub(crate) fn token_and_fee_bundles(
    bundles: Vec<SerializedBundle>,
) -> Result<(SerializedBundle, SerializedBundle), ProtocolError> {
    let [token, fee]: [SerializedBundle; 2] = bundles.try_into().map_err(|_| {
        ProtocolError::ShieldedBuildError("expected a token bundle and a fee bundle".to_string())
    })?;
    Ok((token, fee))
}

/// Refuses a pool amount of zero or above the largest Orchard value balance. `what` names the
/// amount in the error.
pub(crate) fn check_pool_amount(what: &str, amount: TokenAmount) -> Result<(), ProtocolError> {
    if amount == 0 {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "{what} must be greater than zero"
        )));
    }
    if amount > i64::MAX as u64 {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "{what} {amount} exceeds maximum allowed value {}",
            i64::MAX as u64
        )));
    }
    Ok(())
}

/// The change of spending `spends` for `amount`: what returns to the pool. `what` names the
/// amount in the error.
pub(crate) fn spend_change(
    what: &str,
    spends: &[SpendableNote],
    amount: TokenAmount,
) -> Result<u64, ProtocolError> {
    let total_spent = spends
        .iter()
        .try_fold(0u64, |total, spend| {
            total.checked_add(spend.note.value().inner())
        })
        .ok_or_else(|| {
            ProtocolError::ShieldedBuildError("total spendable value overflows u64".to_string())
        })?;
    total_spent.checked_sub(amount).ok_or_else(|| {
        ProtocolError::ShieldedBuildError(format!(
            "{what} {amount} exceeds total spendable value {total_spent}"
        ))
    })
}

/// Refuses a built bundle whose value balance is not `expected`. `what` names the transition.
pub(crate) fn check_value_balance(
    what: &str,
    bundle: &UnprovenBundle,
    expected: i64,
) -> Result<(), ProtocolError> {
    if bundle.value_balance() != expected {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "{what} bundle value balance {} does not equal {expected}",
            bundle.value_balance()
        )));
    }
    Ok(())
}

/// The base of a token transition.
pub(crate) fn token_base(
    token_id: Identifier,
    data_contract_id: Identifier,
    token_contract_position: u16,
    identity_contract_nonce: IdentityNonce,
    using_group_info: Option<GroupStateTransitionInfo>,
) -> TokenBaseTransition {
    TokenBaseTransition::V0(TokenBaseTransitionV0 {
        identity_contract_nonce,
        token_contract_position,
        data_contract_id,
        token_id,
        using_group_info,
    })
}

/// Refuses a protocol version whose batches cannot carry a token transition in the split form:
/// one without the split form, or one that builds batches at a version other than 1, the only
/// batch version with token transitions. Builders call it before building or proving anything.
pub(crate) fn require_split_token_batch(
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    require_split_form(platform_version)?;
    match platform_version
        .dpp
        .state_transition_serialization_versions
        .batch_state_transition
        .default_current_version
    {
        1 => Ok(()),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "split form token batch".to_string(),
            known_versions: vec![1],
            received: version,
        }),
    }
}

/// The batch of one token transition, before it is signed. The batch is version 1, the only
/// version with token transitions; a protocol version that builds another is refused.
pub(crate) fn unsigned_token_batch(
    owner_id: Identifier,
    transition: TokenTransition,
    user_fee_increase: UserFeeIncrease,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    require_split_token_batch(platform_version)?;
    Ok(BatchTransition::V1(BatchTransitionV1 {
        owner_id,
        transitions: vec![BatchedTransition::Token(transition)],
        user_fee_increase,
        signature_public_key_id: 0,
        signature: Default::default(),
    })
    .into())
}

/// Signs a batch whose bundles already carry their signatures with the identity key, over the
/// slot zero message, and returns its split form. `document_security_level` is the security
/// level the document type of a batch with a document transition requires; a batch of token
/// transitions requires a critical key and takes `None`.
pub(crate) async fn sign_split_batch<S: Signer<IdentityPublicKey>>(
    mut transition: StateTransition,
    document_security_level: Option<SecurityLevel>,
    identity_public_key: &IdentityPublicKey,
    signer: &S,
    platform_version: &PlatformVersion,
) -> Result<RawStateTransition, ProtocolError> {
    let security_level_requirement =
        document_security_level.map(|level| move |_: Identifier, _: String| Ok(level));
    transition
        .sign_external_split(
            identity_public_key,
            signer,
            security_level_requirement,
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

/// Proves `bundles`, the bundles of one batch in slot order, and signs each of them; returns the
/// batch with its bundle signatures and without its identity signature, which
/// [`sign_split_batch`] adds.
///
/// `assemble` builds the batch from serialized bundles given in the same order, without an
/// identity signature. It is called twice: with the proofs and zeroed signatures, which fixes
/// the signed part, and then with the bundle signatures. Each bundle signs its sighash from
/// [`split_bundle_sighashes`]: the split sighash of its slot, or the group sighash for the
/// bundle of a group action, which is known once the bundle is proved and is the same for every
/// signer of the action. The signed part declares the signing key id of `identity_public_key`,
/// so it is set before any sighash is computed. The protocol version must have the split form
/// and every bundle an action count it allows; both are checked before anything is proved.
///
/// It is synchronous on purpose: the unproved bundles and their signing steps are not `Send`, and
/// the async builders drop them here, before they await the identity signer, so their futures
/// are `Send`.
pub(crate) fn prove_and_sign_batch_bundles<P: OrchardProver>(
    bundles: Vec<UnprovenBundle>,
    prover: &P,
    assemble: impl Fn(Vec<SerializedBundle>) -> Result<StateTransition, ProtocolError>,
    identity_public_key: &IdentityPublicKey,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    require_split_form(platform_version)?;
    check_action_counts(&bundles, platform_version)?;
    let signing_key_id = identity_public_key.id();
    let assemble = |bundles| {
        let mut transition = assemble(bundles)?;
        transition.set_signature_public_key_id(signing_key_id);
        Ok::<_, ProtocolError>(transition)
    };
    let proved = bundles
        .into_iter()
        .map(|bundle| prove_unsigned(bundle, prover))
        .collect::<Result<Vec<_>, _>>()?;
    let unsigned = assemble(
        proved
            .iter()
            .map(|bundle| bundle.unsigned.clone())
            .collect(),
    )?;
    let signed_part = split_signed_part(&unsigned, platform_version)?;
    let sighashes = split_bundle_sighashes(&unsigned, platform_version)?;
    if sighashes.len() != proved.len() {
        return Err(ProtocolError::ShieldedBuildError(
            "the batch does not carry every built bundle".to_string(),
        ));
    }
    let signed = proved
        .into_iter()
        .zip(sighashes)
        .map(|(bundle, sighash)| Ok(serialize_authorized_bundle(&(bundle.sign)(sighash)?)))
        .collect::<Result<Vec<_>, ProtocolError>>()?;
    let transition = assemble(signed)?;
    if split_signed_part(&transition, platform_version)? != signed_part {
        return Err(ProtocolError::ShieldedBuildError(
            "signing changed the signed part of the split form".to_string(),
        ));
    }
    Ok(transition)
}
