use super::address::{set_witnesses, AddressSlot};
use super::bundle::bundles_mut;
use super::slots::{declarations, split_version, SlotDeclaration};
use super::types::{
    DecodedStateTransition, RawStateTransition, SplitStateTransition, SplitStateTransitionV0,
    StateTransitionForm,
};
use super::wire::{
    byte, invalid, invalid_write, put_varint, take, varint, write_error, ENVELOPE_LEN,
    ENVELOPE_MARKER, ENVELOPE_VERSION, WITNESS_HASH_LEN,
};
use crate::address_funds::{encoded_length_size, PlatformAddress};
use crate::consensus::basic::state_transition::StateTransitionMaxSizeExceededError;
use crate::consensus::ConsensusError;
use crate::identifier::Identifier;
use crate::identity::KeyType;
use crate::serialization::PlatformDeserializableUntrusted;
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
use std::collections::BTreeMap;

/// Select the tagged content for admission checks even before split activation.
/// A truncated envelope cannot qualify for the larger contract limit.
fn tagged_content(transaction: &[u8]) -> &[u8] {
    if transaction.first() == Some(&ENVELOPE_MARKER) {
        transaction.get(ENVELOPE_LEN + 1..).unwrap_or_default()
    } else {
        transaction
    }
}

/// Check the combined wire budget without validating the pair or its activation.
/// Tenderdash and Drive own those checks and their distinct refusal codes.
pub fn validate_broadcast_size(
    transaction: &[u8],
    witness: &[u8],
    platform_version: &PlatformVersion,
) -> Result<(), StateTransitionMaxSizeExceededError> {
    check_size(
        transaction.len().saturating_add(witness.len()) as u64,
        state_transition_size_limit(tagged_content(transaction), platform_version),
    )
}

/// Read action-bearing fields for admission metering only. They all live in
/// the transaction, so this never needs the proof bytes or activation status.
/// This does not validate the envelope, declarations, or witness.
pub fn decode_for_metering(
    transaction: &[u8],
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    if transaction.first() != Some(&ENVELOPE_MARKER) {
        return StateTransition::deserialize_from_bytes_untrusted(transaction);
    }
    let (content, _) = decode_state_transition_content_prefix_untrusted_in_version::<
        StateTransitionSplitContent<'static>,
    >(tagged_content(transaction), platform_version)?;
    Ok(content.into_unsigned_fields())
}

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
    .map_err(ConsensusError::from)?;
    if let Some(limit) = platform_version.system_limits.max_witness_size {
        check_size(witness_len as u64, limit).map_err(ConsensusError::from)?;
    }
    Ok(())
}

fn derived_identity_id(create: &IdentityCreateTransition) -> Result<Identifier, ProtocolError> {
    match create {
        IdentityCreateTransition::V0(st) => st.asset_lock_proof.create_identifier(),
    }
}

enum EncodeMode<'a> {
    Measure,
    Signing(&'a mut Vec<SlotDeclaration>),
    Bind(&'a [SlotDeclaration]),
    Complete { signing_key_type: Option<KeyType> },
}

/// Encodes the body, and the witness in complete mode. `p2sh_checks` declares, by input
/// address, a P2SH check bound other than the script's key count, which an `AddressWitness`
/// cannot hold; every address it names must be a P2SH input.
fn encode_parts(
    transition: &StateTransition,
    mode: EncodeMode<'_>,
    p2sh_checks: Option<&BTreeMap<PlatformAddress, u8>>,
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
    let mut decoded = if let EncodeMode::Bind(declared) = mode {
        if declared.len() != slots.len() || !declared.starts_with(&slots.ordinary) {
            return Err(invalid("slot declarations differ from content"));
        }
        Some(declared.iter().skip(slots.ordinary.len()))
    } else {
        None
    };
    for slot in &slots.ordinary {
        slot.encode(&mut body)?;
        if let EncodeMode::Complete { signing_key_type } = mode {
            slot.write_signature(transition, signing_key_type, &mut witness)?;
        }
    }
    let witnesses = transition.address_witnesses();
    if slots.addresses.len() != witnesses.len() {
        return Err(invalid_write("address witness count differs from inputs"));
    }
    let mut pending_address_bytes = 0usize;
    let mut bounds_used = 0usize;
    for (address, input) in slots.addresses.into_iter().zip(witnesses) {
        let entry = matches!(mode, EncodeMode::Complete { .. }).then_some(&mut witness);
        let declared = decoded.as_mut().and_then(Iterator::next);
        // The joined script does not retain a reduced check bound.
        let checks = match declared {
            Some(SlotDeclaration::Address(AddressSlot::P2sh { checks })) => Some(*checks),
            _ => p2sh_checks.and_then(|bounds| bounds.get(address)).copied(),
        };
        bounds_used += usize::from(p2sh_checks.is_some() && checks.is_some());
        let (slot, entry_len) = AddressSlot::split(address, input, checks, entry, platform_version)
            .map_err(write_error)?;
        let declaration = SlotDeclaration::Address(slot);
        if declared.is_some_and(|expected| *expected != declaration) {
            return Err(invalid("address witness differs from its declaration"));
        }
        if !matches!(mode, EncodeMode::Complete { .. }) {
            pending_address_bytes = pending_address_bytes
                .checked_add(entry_len)
                .ok_or_else(|| invalid_write("witness size overflow"))?;
        }
        declaration.encode(&mut body).map_err(write_error)?;
    }
    if bounds_used != p2sh_checks.map_or(0, BTreeMap::len) {
        return Err(invalid_write(
            "P2SH check bound for an address that is not an input",
        ));
    }
    // Budget every bundle before copying or hashing proofs. Even before
    // signing, the action counts determine the size of these witness entries.
    let mut witness_len = witness
        .len()
        .checked_add(pending_address_bytes)
        .ok_or_else(|| invalid_write("witness size overflow"))?;
    for bundle in &slots.bundles {
        let len = if matches!(mode, EncodeMode::Measure) {
            bundle.declared_entry_len()
        } else {
            bundle.entry_len()?
        };
        witness_len = witness_len
            .checked_add(len)
            .ok_or_else(|| invalid_write("witness size overflow"))?;
    }
    let declaration_len = slots
        .bundles
        .len()
        .checked_mul(33)
        .ok_or_else(|| invalid_write("declaration size overflow"))?;
    check_sizes(&body, declaration_len, witness_len, platform_version).map_err(write_error)?;
    // The in-memory model can contain values deeper than this protocol can decode.
    decode_state_transition_content_untrusted_in_version::<StateTransitionSplitContent>(
        &content,
        platform_version,
    )
    .map_err(write_error)?;
    for (bundle_index, bundle) in slots.bundles.iter().enumerate() {
        if matches!(mode, EncodeMode::Complete { .. }) {
            bundle.write_entry(&mut witness)?;
        }
        let declaration = SlotDeclaration::ShieldedBundle {
            bundle_index,
            proof_hash: hash_single(bundle.proof),
        };
        if decoded
            .as_mut()
            .and_then(Iterator::next)
            .is_some_and(|expected| *expected != declaration)
        {
            return Err(invalid("bundle differs from its declaration"));
        }
        declaration.encode(&mut body)?;
    }
    if let EncodeMode::Signing(ordinary) = mode {
        *ordinary = slots.ordinary;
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

/// Message for an ordinary signature (kinds 0 through 8). The index counts all
/// declarations from zero, including those of earlier kinds. Bundles use their own sighash.
pub fn slot_message(signed_part: &[u8], slot_index: usize) -> Result<Vec<u8>, ProtocolError> {
    let mut message = Vec::with_capacity(signed_part.len() + encoded_length_size(slot_index));
    message.extend_from_slice(signed_part);
    put_varint(&mut message, slot_index as u64)?;
    Ok(message)
}

/// Scratch space for verifying multiple slots of one immutable signed part.
pub struct SlotMessageBuffer {
    bytes: Vec<u8>,
    prefix_len: usize,
}

impl SlotMessageBuffer {
    /// Copy the signed part once and reserve space for any slot index.
    pub fn new(signed_part: &[u8]) -> Self {
        let mut bytes = Vec::with_capacity(
            signed_part
                .len()
                .saturating_add(encoded_length_size(usize::MAX)),
        );
        bytes.extend_from_slice(signed_part);
        Self {
            bytes,
            prefix_len: signed_part.len(),
        }
    }

    pub(super) fn for_slot(&mut self, index: usize) -> Result<&[u8], ProtocolError> {
        self.bytes.truncate(self.prefix_len);
        put_varint(&mut self.bytes, index as u64)?;
        Ok(&self.bytes)
    }
}

/// Shared prefix of each [slot_message], available before signing. An identity signer
/// must set the signing key ID first. A shielded transition must already carry its
/// proofs, since their hashes are part of the declarations. Address inputs require
/// their witness variants, multisig script, public keys to store and P2PQSH signer
/// choices. The writer declares the script's full key count as the P2SH check bound.
pub fn split_signed_part(
    transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Result<Vec<u8>, ProtocolError> {
    let (prefix, _) = split_signing_parts(transition, None, platform_version)?;
    Ok(prefix)
}

/// Retain the exact declarations preceding the address slots so signing never
/// has to derive their order a second time.
pub(super) fn split_signing_parts(
    transition: &StateTransition,
    p2sh_checks: Option<&BTreeMap<PlatformAddress, u8>>,
    platform_version: &PlatformVersion,
) -> Result<(Vec<u8>, Vec<SlotDeclaration>), ProtocolError> {
    let mut ordinary = Vec::new();
    let (body, _) = encode_parts(
        transition,
        EncodeMode::Signing(&mut ordinary),
        p2sh_checks,
        platform_version,
    )?;
    Ok((signed_part(&body), ordinary))
}

/// Wire length including the envelope and witness hash, before signing or
/// proving. Proof hashes occupy fixed-width slots regardless of their values.
/// Like [split_signed_part], this uses the full P2SH check bound.
pub fn split_transaction_len(
    transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Result<usize, ProtocolError> {
    let (body, _) = encode_parts(transition, EncodeMode::Measure, None, platform_version)?;
    Ok(ENVELOPE_LEN + body.len())
}

impl SplitStateTransitionV0 {
    /// Rebuild the signed part from the joined transition and check every decoded
    /// declaration, including P2SH bounds. This does not verify signatures.
    pub fn matches_signed_part(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<bool, ProtocolError> {
        if !self.witness_present {
            return Ok(false);
        }
        match encode_parts(
            &self.transition,
            EncodeMode::Bind(&self.slots),
            None,
            platform_version,
        ) {
            Ok((body, _)) => Ok(signed_part(&body) == self.signed_part),
            // A changed declaration or joined witness can no longer encode its slot.
            Err(
                ProtocolError::PlatformDeserializationError(_)
                | ProtocolError::PlatformSerializationError(_),
            ) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Address declarations in input order, excluding other authorization slots.
    pub fn address_slots(&self) -> impl Iterator<Item = &AddressSlot> {
        self.slots.iter().filter_map(|slot| match slot {
            SlotDeclaration::Address(address) => Some(address),
            _ => None,
        })
    }
}

impl RawStateTransition {
    /// Split a signed transition. Supply the type of the declared identity signing key
    /// when it is available from state.
    pub fn split(
        transition: &StateTransition,
        signing_key_type: Option<KeyType>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        Self::split_with_bounds(transition, signing_key_type, None, platform_version)
    }

    /// [`Self::split`] of a transition whose P2SH inputs declare the check bounds of
    /// `p2sh_checks` instead of their scripts' key counts.
    #[cfg(feature = "state-transition-signing")]
    pub(crate) fn split_with_p2sh_checks(
        transition: &StateTransition,
        signing_key_type: Option<KeyType>,
        p2sh_checks: &BTreeMap<PlatformAddress, u8>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        Self::split_with_bounds(
            transition,
            signing_key_type,
            Some(p2sh_checks),
            platform_version,
        )
    }

    fn split_with_bounds(
        transition: &StateTransition,
        signing_key_type: Option<KeyType>,
        p2sh_checks: Option<&BTreeMap<PlatformAddress, u8>>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let (body, witness) = encode_parts(
            transition,
            EncodeMode::Complete { signing_key_type },
            p2sh_checks,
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
    ///
    /// A known split version outside the active range (including a disabled split form)
    /// returns the consensus `BasicError::UnsupportedFeatureError`. Drive ABCI must
    /// treat it as a fee-less not-active refusal, never as `FailedToDecode`.
    pub fn decode(
        &self,
        signing_key_type: Option<KeyType>,
        platform_version: &PlatformVersion,
    ) -> Result<DecodedStateTransition, ProtocolError> {
        let witness = self.witness.as_deref();
        if self.form() == StateTransitionForm::Legacy {
            validate_state_transition_bytes_size(&self.transaction, platform_version)
                .map_err(ConsensusError::from)?;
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
        let commitment = take(&mut input, WITNESS_HASH_LEN)?;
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
        let ordinary_count = slots.len();
        for slot in &mut slots {
            slot.read(&mut input)?;
        }
        let address_count = required.addresses.len();
        for address in required.addresses {
            slots.push(SlotDeclaration::Address(AddressSlot::read(
                address,
                &mut input,
                platform_version,
            )?));
        }
        for bundle_index in 0..required.bundles.len() {
            let mut slot = SlotDeclaration::ShieldedBundle {
                bundle_index,
                proof_hash: [0; 32],
            };
            slot.read(&mut input)?;
            slots.push(slot);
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
        let (ordinary, rest) = slots
            .split_at_checked(ordinary_count)
            .ok_or_else(|| invalid("missing signature slots"))?;
        for slot in ordinary {
            slot.join_signature(&mut transition, signing_key_type, entries.as_mut())?;
        }
        let (addresses, shielded) = rest
            .split_at_checked(address_count)
            .ok_or_else(|| invalid("missing address slots"))?;
        if !addresses.is_empty() {
            let mut witnesses = Vec::with_capacity(address_count);
            for slot in addresses {
                let SlotDeclaration::Address(address) = slot else {
                    return Err(invalid("expected an address slot"));
                };
                witnesses.push(address.join(entries.as_mut())?);
            }
            set_witnesses(&mut transition, witnesses)?;
        }
        // Walk a mixed batch once, regardless of how many bundles it contains.
        if let Some(reader) = entries.as_mut().filter(|_| !shielded.is_empty()) {
            let bundles = bundles_mut(&mut transition);
            if bundles.len() != shielded.len() {
                return Err(invalid("shielded slot count differs from content"));
            }
            for (bundle, slot) in bundles.into_iter().zip(shielded) {
                let SlotDeclaration::ShieldedBundle { proof_hash, .. } = slot else {
                    return Err(invalid("expected a shielded slot"));
                };
                bundle.join(reader, *proof_hash)?;
            }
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
