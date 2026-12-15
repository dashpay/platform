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

use super::{serialize_authorized_bundle, OrchardProver, SerializedBundle};
use crate::shielded::split_bundle_sighash;
use crate::state_transition::split_form::{
    require_split_form, split_signed_part, RawStateTransition,
};
use crate::state_transition::StateTransition;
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
            let proven = unproven.create_proof(proving_key, OsRng).map_err(|e| {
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

/// Proves and signs `bundles`, the bundles of one transition in slot order, and returns the
/// split form of the signed transition: its transaction and its witness.
///
/// `assemble` builds the transition from serialized bundles given in the same order. It is
/// called twice: with the proofs and zeroed signatures, which fixes the signed part, and then
/// with the signatures. The bundle at position `i` is signed over the split sighash of bundle
/// index `i`. The protocol version must have the split form; that is checked before anything is
/// proved.
pub(crate) fn prove_and_sign_split<P: OrchardProver>(
    bundles: Vec<UnprovenBundle>,
    prover: &P,
    assemble: impl Fn(Vec<SerializedBundle>) -> Result<StateTransition, ProtocolError>,
    platform_version: &PlatformVersion,
) -> Result<RawStateTransition, ProtocolError> {
    require_split_form(platform_version)?;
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
    let mut signed = Vec::with_capacity(proved.len());
    for (bundle_index, bundle) in proved.into_iter().enumerate() {
        let bundle_index = u8::try_from(bundle_index).map_err(|_| {
            ProtocolError::ShieldedBuildError("too many shielded bundles".to_string())
        })?;
        let authorized = (bundle.sign)(split_bundle_sighash(&signed_part, bundle_index))?;
        signed.push(serialize_authorized_bundle(&authorized));
    }
    let transition = assemble(signed)?;
    if split_signed_part(&transition, platform_version)? != signed_part {
        return Err(ProtocolError::ShieldedBuildError(
            "signing changed the signed part of the split form".to_string(),
        ));
    }
    RawStateTransition::split(&transition, None, platform_version)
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
