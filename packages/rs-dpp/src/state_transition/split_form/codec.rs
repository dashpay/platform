use super::slots::{declarations, split_version, SlotDeclaration};
use super::types::{
    DecodedStateTransition, RawStateTransition, SplitStateTransition, SplitStateTransitionV0,
    StateTransitionForm,
};
use super::wire::{
    byte, invalid, invalid_write, put_varint, take, varint, write_error, ENVELOPE_LEN,
    ENVELOPE_MARKER, ENVELOPE_VERSION,
};
use crate::identifier::Identifier;
use crate::identity::KeyType;
use crate::state_transition::identity_create_from_shielded_pool_transition::{
    derive_identity_id_from_actions, IdentityCreateFromShieldedPoolTransition,
};
use crate::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use crate::state_transition::identity_create_transition::IdentityCreateTransition;
use crate::state_transition::{
    check_size, decode_state_transition_content_prefix_untrusted_in_version,
    decode_state_transition_content_untrusted_in_version, state_transition_size_limit,
    validate_state_transition_bytes_size, StateTransition, StateTransitionSplitContent,
};
use crate::util::hash::hash_single;
use crate::version::PlatformVersion;
use crate::ProtocolError;

fn check_sizes(
    body: &[u8],
    remaining_declarations: usize,
    witness_len: usize,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    // The transition tag follows the body version. The limit covers the envelope,
    // the entire body (including slot declarations) and any unpruned witness.
    let (_, content) = body
        .split_first()
        .ok_or_else(|| invalid("missing body version"))?;
    let total = ENVELOPE_LEN
        .checked_add(body.len())
        .and_then(|len| len.checked_add(remaining_declarations))
        .and_then(|len| len.checked_add(witness_len))
        .ok_or_else(|| invalid("transition size overflow"))?;
    check_size(
        total as u64,
        state_transition_size_limit(content, platform_version),
    )
    .map_err(|e| ProtocolError::PlatformDeserializationError(e.to_string()))?;
    if platform_version
        .system_limits
        .max_witness_size
        .is_some_and(|limit| witness_len as u64 > limit)
    {
        return Err(invalid("witness exceeds max_witness_size"));
    }
    Ok(())
}

fn derived_identity_id(create: &IdentityCreateTransition) -> Result<Identifier, ProtocolError> {
    match create {
        IdentityCreateTransition::V0(st) => st.asset_lock_proof.create_identifier(),
    }
}

enum EncodeMode {
    Signing,
    Complete { signing_key_type: Option<KeyType> },
}

fn encode_parts(
    transition: &StateTransition,
    mode: EncodeMode,
    platform_version: &PlatformVersion,
) -> Result<(Vec<u8>, Vec<u8>), ProtocolError> {
    let version = split_version(None, platform_version).map_err(write_error)?;
    let slots = declarations(transition, platform_version).map_err(write_error)?;
    if let StateTransition::IdentityCreateFromShieldedPool(
        IdentityCreateFromShieldedPoolTransition::V0(create),
    ) = transition
    {
        if create.identity_id != derive_identity_id_from_actions(&create.actions) {
            return Err(invalid_write(
                "identity id differs from its shielded nullifiers",
            ));
        }
    }
    if let StateTransition::IdentityCreate(create) = transition {
        if derived_identity_id(create).map_err(write_error)? != create.identity_id() {
            return Err(invalid_write(
                "identity id differs from its asset lock proof",
            ));
        }
    }
    let content = transition.split_content_bytes()?;
    let mut body = vec![version];
    body.extend_from_slice(&content);
    put_varint(&mut body, slots.len() as u64)?;
    let mut witness = Vec::new();
    for slot in slots.ordinary {
        slot.encode(&mut body)?;
        if let EncodeMode::Complete { signing_key_type } = mode {
            slot.write_signature(transition, signing_key_type, &mut witness)?;
        }
    }
    for bundle in &slots.bundles {
        bundle.check_proof_len()?;
        if matches!(mode, EncodeMode::Complete { .. }) {
            bundle.write_entry(&mut witness)?;
        }
    }
    // Each remaining declaration is a kind byte and a raw SHA-256 hash. Check
    // the complete wire size before hashing even the individual proofs.
    check_sizes(
        &body,
        slots.bundles.len() * 33,
        witness.len(),
        platform_version,
    )
    .map_err(write_error)?;
    // The in-memory model can contain values deeper than this protocol can decode.
    decode_state_transition_content_untrusted_in_version::<StateTransitionSplitContent>(
        &content,
        platform_version,
    )
    .map_err(write_error)?;
    for (bundle_index, bundle) in slots.bundles.iter().enumerate() {
        SlotDeclaration::ShieldedBundle {
            bundle_index,
            proof_hash: hash_single(bundle.proof),
        }
        .encode(&mut body)?;
    }
    Ok((body, witness))
}

fn signed_part(body: &[u8]) -> Vec<u8> {
    let mut bytes = vec![ENVELOPE_MARKER, ENVELOPE_VERSION];
    bytes.extend_from_slice(body);
    bytes
}

/// Refuses a protocol version that has no split form, before a writer spends work, such as
/// proving, on a transaction no node at that version decodes.
#[cfg(feature = "shielded-client")]
pub(crate) fn require_split_form(platform_version: &PlatformVersion) -> Result<(), ProtocolError> {
    split_version(None, platform_version)
        .map(|_| ())
        .map_err(write_error)
}

/// Bytes to sign, also available before signatures have been produced. An identity signer
/// must set the signing key ID first. A shielded transition must already carry its
/// proofs, since their hashes are part of the declarations.
pub fn split_signed_part(
    transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Result<Vec<u8>, ProtocolError> {
    let (body, _) = encode_parts(transition, EncodeMode::Signing, platform_version)?;
    Ok(signed_part(&body))
}

impl RawStateTransition {
    /// Split a signed transition. Supply the type of the declared identity signing key
    /// when it is available from state.
    pub fn split(
        transition: &StateTransition,
        signing_key_type: Option<KeyType>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let (body, witness) = encode_parts(
            transition,
            EncodeMode::Complete { signing_key_type },
            platform_version,
        )?;
        let mut transaction = vec![ENVELOPE_MARKER, ENVELOPE_VERSION];
        transaction.extend(hash_single(&witness));
        transaction.extend(body);
        Ok(Self {
            transaction,
            witness: Some(witness),
        })
    }

    /// Decode a pair or a pruned transaction. Only an absent sidecar denotes pruning.
    /// With `signing_key_type: None`, an identity witness entry may have any supported
    /// identity entry length. Pass the resolved key type to check its exact length before
    /// treating the pair as complete. Signature verification is a separate step.
    pub fn decode(
        &self,
        signing_key_type: Option<KeyType>,
        platform_version: &PlatformVersion,
    ) -> Result<DecodedStateTransition, ProtocolError> {
        let witness = self.witness.as_deref();
        if self.form() == StateTransitionForm::Legacy {
            validate_state_transition_bytes_size(&self.transaction, platform_version)
                .map_err(|e| ProtocolError::PlatformDeserializationError(e.to_string()))?;
            if witness.is_some_and(|bytes| !bytes.is_empty()) {
                return Err(invalid("legacy transaction has a witness"));
            }
            let decode = match platform_version
                .drive_abci
                .methods
                .state_transition_processing
                .decode_raw_state_transitions
            {
                0 => StateTransition::deserialize_from_bytes_untrusted_in_version,
                // Generation 2 changes only the size check, already applied above.
                1 | 2 => StateTransition::deserialize_from_bytes_untrusted_exact_in_version,
                version => {
                    return Err(ProtocolError::UnknownVersionMismatch {
                        method: "RawStateTransition::decode".to_string(),
                        known_versions: vec![0, 1, 2],
                        received: version,
                    })
                }
            };
            return decode(&self.transaction, platform_version).map(DecodedStateTransition::Legacy);
        }
        let mut input = self.transaction.as_slice();
        if take(&mut input, 2)? != [ENVELOPE_MARKER, ENVELOPE_VERSION] {
            return Err(invalid("unknown witness envelope version"));
        }
        let commitment = take(&mut input, 32)?;
        check_sizes(input, 0, witness.map_or(0, <[u8]>::len), platform_version)?;
        if let Some(bytes) = witness {
            if bytes.is_empty() || hash_single(bytes) != commitment {
                return Err(invalid("empty witness or witness hash mismatch"));
            }
        }
        let signed_body = input;
        split_version(Some(byte(&mut input)?), platform_version)?;
        let (content, consumed) = decode_state_transition_content_prefix_untrusted_in_version::<
            StateTransitionSplitContent<'static>,
        >(input, platform_version)?;
        take(&mut input, consumed)?;
        let slot_count = varint(&mut input)?;
        if slot_count == 0 {
            return Err(invalid("split form requires at least one slot"));
        }
        let mut transition = content.into_unsigned_fields();
        let required = declarations(&transition, platform_version)?;
        if slot_count != required.len() as u64 {
            return Err(invalid("slot count differs from content"));
        }
        let mut slots = required.ordinary;
        slots.extend((0..required.bundles.len()).map(|bundle_index| {
            SlotDeclaration::ShieldedBundle {
                bundle_index,
                proof_hash: [0; 32],
            }
        }));
        for slot in &mut slots {
            slot.read(&mut input)?;
        }
        if !input.is_empty() {
            return Err(invalid("trailing declaration bytes"));
        }
        if let StateTransition::IdentityCreate(create) = &mut transition {
            let id = derived_identity_id(create)
                .map_err(|e| ProtocolError::PlatformDeserializationError(e.to_string()))?;
            let IdentityCreateTransition::V0(st) = create;
            st.identity_id = id;
        }
        if let StateTransition::IdentityCreateFromShieldedPool(
            IdentityCreateFromShieldedPoolTransition::V0(create),
        ) = &mut transition
        {
            create.identity_id = derive_identity_id_from_actions(&create.actions);
        }
        let mut entries = witness;
        for slot in &slots {
            slot.join(&mut transition, signing_key_type, entries.as_mut())?;
        }
        if entries.is_some_and(|rest| !rest.is_empty()) {
            return Err(invalid("trailing witness bytes"));
        }
        Ok(DecodedStateTransition::Split(SplitStateTransition::V0(
            SplitStateTransitionV0 {
                transition,
                slots,
                witness_present: witness.is_some(),
                signed_part: signed_part(signed_body),
            },
        )))
    }
}
