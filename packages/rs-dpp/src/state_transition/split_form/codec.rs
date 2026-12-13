use super::slots::{declarations, require_split_version, SlotDeclaration};
use super::types::{
    DecodedStateTransition, RawStateTransition, SplitStateTransition, SplitStateTransitionV0,
    StateTransitionForm,
};
use super::wire::{
    byte, invalid, put_varint, take, varint, ENVELOPE_LEN, ENVELOPE_MARKER, ENVELOPE_VERSION,
    SPLIT_FORM_VERSION,
};
use crate::consensus::ConsensusError;
use crate::identity::KeyType;
use crate::serialization::Signable;
use crate::state_transition::identity_create_transition::IdentityCreateTransition;
use crate::state_transition::{
    decode_state_transition_content_prefix_untrusted_in_version,
    decode_state_transition_content_untrusted_in_version, validate_state_transition_size,
    StateTransition, StateTransitionSignable,
};
use crate::util::hash::hash_single;
use crate::version::PlatformVersion;
use crate::ProtocolError;

fn check_sizes(
    transaction_len: usize,
    witness_len: usize,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    let total = transaction_len
        .checked_add(witness_len)
        .ok_or_else(|| invalid("transition size overflow"))?;
    validate_state_transition_size(total as u64, platform_version).map_err(ConsensusError::from)?;
    if platform_version
        .system_limits
        .max_witness_size
        .is_some_and(|limit| witness_len as u64 > limit)
    {
        return Err(invalid("witness exceeds max_witness_size"));
    }
    Ok(())
}

fn body(
    transition: &StateTransition,
    slots: &[SlotDeclaration],
    platform_version: &PlatformVersion,
) -> Result<Vec<u8>, ProtocolError> {
    let content = transition.signable_bytes()?;
    // The in-memory model can contain values deeper than this protocol can decode.
    decode_state_transition_content_untrusted_in_version::<StateTransitionSignable>(
        &content,
        platform_version,
    )?;
    let mut body = vec![SPLIT_FORM_VERSION];
    body.extend(content);
    put_varint(&mut body, slots.len() as u64)?;
    for slot in slots {
        slot.encode(&mut body)?;
    }
    Ok(body)
}

fn signed_part(body: &[u8]) -> Vec<u8> {
    let mut bytes = vec![ENVELOPE_MARKER, ENVELOPE_VERSION];
    bytes.extend_from_slice(body);
    bytes
}

/// Bytes to sign, also available before signatures have been produced. An identity signer
/// must set the signing key ID on the transition first: its declaration is part of these bytes.
pub fn split_signed_part(
    transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Result<Vec<u8>, ProtocolError> {
    let slots = declarations(transition, platform_version)?;
    let body = body(transition, &slots, platform_version)?;
    let transaction_len = ENVELOPE_LEN
        .checked_add(body.len())
        .ok_or_else(|| invalid("transaction size overflow"))?;
    check_sizes(transaction_len, 0, platform_version)?;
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
        let slots = declarations(transition, platform_version)?;
        if let StateTransition::IdentityCreate(IdentityCreateTransition::V0(st)) = transition {
            if st.asset_lock_proof.create_identifier()? != st.identity_id {
                return Err(invalid("identity id differs from its asset lock proof"));
            }
        }
        let mut witness = Vec::new();
        for slot in &slots {
            slot.write_entry(transition, signing_key_type, &mut witness)?;
        }
        let mut transaction = vec![ENVELOPE_MARKER, ENVELOPE_VERSION];
        transaction.extend(hash_single(&witness));
        transaction.extend(body(transition, &slots, platform_version)?);
        check_sizes(transaction.len(), witness.len(), platform_version)?;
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
        check_sizes(
            self.transaction.len(),
            witness.map_or(0, <[u8]>::len),
            platform_version,
        )?;
        if self.form() == StateTransitionForm::Legacy {
            if witness.is_some_and(|bytes| !bytes.is_empty()) {
                return Err(invalid("legacy transaction has a witness"));
            }
            return StateTransition::deserialize_from_bytes_untrusted_exact_in_version(
                &self.transaction,
                platform_version,
            )
            .map(DecodedStateTransition::Legacy);
        }
        let mut input = self.transaction.as_slice();
        if take(&mut input, 2)? != [ENVELOPE_MARKER, ENVELOPE_VERSION] {
            return Err(invalid("unknown witness envelope version"));
        }
        let commitment = take(&mut input, 32)?;
        if let Some(bytes) = witness {
            if bytes.is_empty() || hash_single(bytes) != commitment {
                return Err(invalid("empty witness or witness hash mismatch"));
            }
        }
        let signed_body = input;
        require_split_version(byte(&mut input)?, platform_version)?;
        let (content, consumed) = decode_state_transition_content_prefix_untrusted_in_version::<
            StateTransitionSignable<'static>,
        >(input, platform_version)?;
        take(&mut input, consumed)?;
        let slot_count = varint(&mut input)?;
        if slot_count == 0 {
            return Err(invalid("split form requires at least one slot"));
        }
        let mut transition = content.into_unsigned_fields();
        let mut slots = declarations(&transition, platform_version)?;
        if slot_count != slots.len() as u64 {
            return Err(invalid("slot count differs from content"));
        }
        for slot in &mut slots {
            slot.read(&mut input)?;
        }
        if !input.is_empty() {
            return Err(invalid("trailing declaration bytes"));
        }
        if let StateTransition::IdentityCreate(IdentityCreateTransition::V0(st)) = &mut transition {
            st.identity_id = st.asset_lock_proof.create_identifier()?;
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
