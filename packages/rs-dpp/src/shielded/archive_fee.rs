//! Price the bytes declared by a shielded transition before generating its proofs.
use crate::address_funds::PlatformAddress;
use crate::fee::archive_fee::{archive_fee, ArchiveBytes};
use crate::fee::Credits;
use crate::prelude::AssetLockProof;
use crate::serialization::PlatformSerializable;
use crate::shielded::{compute_private_document_create_from_shielded_pool_fee, SerializedAction};
use crate::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use crate::state_transition::private_document_create_from_shielded_pool_transition::{
    methods::PrivateDocumentCreateFromShieldedPoolTransitionMethodsV0,
    PrivateDocumentCreateFromShieldedPoolTransition,
};
use crate::state_transition::public_key_in_creation::accessors::{
    IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreationV0Setters,
};
use crate::state_transition::shield_from_asset_lock_transition::{
    v0::ShieldFromAssetLockTransitionV0, v1::ShieldFromAssetLockTransitionV1,
    ShieldFromAssetLockTransition,
};
use crate::state_transition::split_form::{
    fill_proof_lengths, DecodedStateTransition, RawStateTransition, SplitStateTransition,
    StateTransitionForm,
};
use crate::state_transition::state_transitions::shielded::common_validation::ENCRYPTED_NOTE_SIZE;
use crate::state_transition::StateTransition;
use crate::util::witness_signature::SignatureScheme;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::{BinaryData, Identifier};

/// Assemble the same unsigned transition for fee estimation and split signing.
#[allow(clippy::too_many_arguments)]
pub(super) fn unsigned_shield_from_asset_lock(
    asset_lock_proof: AssetLockProof,
    value_balance: u64,
    actions: Vec<SerializedAction>,
    anchor: [u8; 32],
    proof: Vec<u8>,
    binding_signature: [u8; 64],
    surplus_output: Option<PlatformAddress>,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    match platform_version
        .dpp
        .state_transition_serialization_versions
        .shield_from_asset_lock_state_transition
        .default_current_version
    {
        0 => Ok(ShieldFromAssetLockTransitionV0 {
            asset_lock_proof,
            actions,
            value_balance,
            anchor,
            proof,
            binding_signature,
            surplus_output,
            signature: Default::default(),
        }
        .into()),
        1 => Ok(ShieldFromAssetLockTransitionV1 {
            asset_lock_proof,
            actions,
            value_balance,
            anchor,
            proof,
            binding_signature,
            surplus_output,
            signature: Default::default(),
        }
        .into()),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "build_split_shield_from_asset_lock_transition".to_string(),
            known_versions: vec![0, 1],
            received: version,
        }),
    }
}

/// Return the archive charge and the transaction length priced for a lock-funded shield.
/// A disabled schedule skips serialization and has no length to check.
pub fn lock_archive_quote(
    proof: &AssetLockProof,
    n: usize,
    amount: Credits,
    surplus: Option<PlatformAddress>,
    form: StateTransitionForm,
    pv: &PlatformVersion,
) -> Result<(Credits, Option<u64>), ProtocolError> {
    if pv.dpp.methods.archive_fee.is_none() {
        return Ok((0, None));
    }
    let template = unsigned_shield_from_asset_lock(
        proof.clone(),
        amount,
        placeholder_actions(n),
        [0; 32],
        vec![],
        [0; 64],
        surplus,
        pv,
    )?;
    let bytes = measured_bytes(&template, form, pv)?;
    Ok((archive_fee(bytes, pv)?, Some(bytes.tx_bytes)))
}

/// Price a template carrying the final action counts and public fields. The proof and
/// signature lengths follow from the bundle counts and signing schemes.
pub fn shielded_transition_archive_fee(
    template: &StateTransition,
    form: StateTransitionForm,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    let bytes = if platform_version.dpp.methods.archive_fee.is_some() {
        measured_bytes(template, form, platform_version)?
    } else {
        ArchiveBytes::default()
    };
    archive_fee(bytes, platform_version)
}

pub(crate) fn measured_bytes(
    template: &StateTransition,
    form: StateTransitionForm,
    platform_version: &PlatformVersion,
) -> Result<ArchiveBytes, ProtocolError> {
    let mut st = template.clone();
    fill_proof_lengths(&mut st, form);
    match &mut st {
        StateTransition::ShieldFromAssetLock(lock) => {
            let signature = match lock {
                ShieldFromAssetLockTransition::V0(st) => &mut st.signature,
                ShieldFromAssetLockTransition::V1(st) => &mut st.signature,
            };
            *signature = vec![0; SignatureScheme::Secp256k1.signature_len()].into();
        }
        StateTransition::IdentityCreateFromShieldedPool(
            IdentityCreateFromShieldedPoolTransition::V0(st),
        ) => {
            for key in &mut st.public_keys {
                if key.key_type().is_unique_key_type() {
                    let scheme =
                        SignatureScheme::for_key_type(key.key_type()).ok_or_else(|| {
                            ProtocolError::ShieldedBuildError(
                                "unsupported proof of possession".into(),
                            )
                        })?;
                    key.set_signature(vec![0; scheme.signature_len()].into());
                }
            }
        }
        _ => {}
    }
    match form {
        StateTransitionForm::Legacy => legacy_bytes(&st),
        StateTransitionForm::Split => split_bytes(
            &RawStateTransition::split(&st, None, platform_version)?,
            platform_version,
        ),
    }
}

pub(crate) fn legacy_bytes(st: &StateTransition) -> Result<ArchiveBytes, ProtocolError> {
    Ok(ArchiveBytes {
        tx_bytes: st.serialize_to_bytes()?.len() as u64,
        declared_witness_bytes: 0,
    })
}

pub(crate) fn split_bytes(
    raw: &RawStateTransition,
    platform_version: &PlatformVersion,
) -> Result<ArchiveBytes, ProtocolError> {
    let DecodedStateTransition::Split(SplitStateTransition::V0(split)) =
        raw.decode(None, platform_version)?
    else {
        return Err(ProtocolError::ShieldedBuildError(
            "expected a split transaction".into(),
        ));
    };
    Ok(ArchiveBytes {
        tx_bytes: raw.transaction.len() as u64,
        declared_witness_bytes: split
            .declared_witness_bytes(platform_version)?
            .total(None)?,
    })
}

/// The public amount is either a requested net or the full value of the selected notes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpendAmount {
    Net(Credits),
    Gross(Credits),
}

impl From<Credits> for SpendAmount {
    fn from(value: Credits) -> Self {
        Self::Net(value)
    }
}

/// The fee includes archive storage. For a purchase it excludes the agreed price.
#[derive(Debug, Clone, Copy)]
pub struct Quote {
    pub fee: Credits,
    pub gross: Credits,
    pub(crate) bytes: Option<ArchiveBytes>,
}

pub(crate) fn placeholder_actions(count: usize) -> Vec<SerializedAction> {
    vec![
        SerializedAction {
            nullifier: [0; 32],
            rk: [0; 32],
            cmx: [0; 32],
            encrypted_note: vec![0; ENCRYPTED_NOTE_SIZE],
            cv_net: [0; 32],
            spend_auth_sig: [0; 64],
        };
        count
    ]
}

/// Solve the fee-dependent value balance using the same serialization for
/// a client preview and the transaction that will be proved.
pub(crate) fn quote_with_template(
    flat: Credits,
    amount: SpendAmount,
    form: StateTransitionForm,
    template: impl Fn(Credits) -> Result<StateTransition, ProtocolError>,
    pv: &PlatformVersion,
) -> Result<Quote, ProtocolError> {
    let mut fee = flat;
    for _ in 0..4 {
        let gross = match amount {
            SpendAmount::Net(net) => net
                .checked_add(fee)
                .ok_or(ProtocolError::Overflow("shielded gross"))?,
            SpendAmount::Gross(value) => value,
        };
        if pv.dpp.methods.archive_fee.is_none() {
            return Ok(Quote {
                fee,
                gross,
                bytes: None,
            });
        }
        let bytes = measured_bytes(&template(gross)?, form, pv)?;
        let next = flat
            .checked_add(archive_fee(bytes, pv)?)
            .ok_or(ProtocolError::Overflow("shielded fee"))?;
        if matches!(amount, SpendAmount::Gross(_)) || fee == next {
            return Ok(Quote {
                fee: next,
                gross,
                bytes: Some(bytes),
            });
        }
        fee = next;
    }
    Err(ProtocolError::ShieldedBuildError(
        "shielded fee did not converge".into(),
    ))
}

/// Price an unbucketed private document without an Orchard prover. The contract ID,
/// commitments and ciphertext contents are fixed-width for a given entry size.
pub fn private_document_create_fee(
    actions: usize,
    name: &str,
    count: usize,
    size: u32,
    pv: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    let flat = compute_private_document_create_from_shielded_pool_fee(actions, count, size, pv)?;
    if pv.dpp.methods.archive_fee.is_none() {
        return Ok(flat);
    }
    let limits = &pv.system_limits;
    if actions > usize::from(limits.max_shielded_transition_actions)
        || count
            > usize::from(
                limits
                    .max_private_document_entries_per_transition
                    .unwrap_or_default(),
            )
        || size > limits.max_private_document_entry_size.unwrap_or_default()
    {
        return Err(ProtocolError::ShieldedBuildError(
            "private document quote exceeds protocol limits".into(),
        ));
    }
    let entries = vec![BinaryData::from(vec![0; size as usize]); count];
    let quote = quote_with_template(
        flat,
        SpendAmount::Net(0),
        StateTransitionForm::Legacy,
        |gross| {
            PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle(
                Identifier::default(),
                name.to_owned(),
                entries.clone(),
                placeholder_actions(actions),
                gross,
                [0; 32],
                vec![],
                [0; 64],
                pv,
            )
        },
        pv,
    )?;
    Ok(quote.fee)
}
