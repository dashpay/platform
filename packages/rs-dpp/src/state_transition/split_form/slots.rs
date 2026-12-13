use super::wire::{byte, invalid, put_varint, take, varint, SPLIT_FORM_VERSION};
use crate::identity::{KeyID, KeyType};
use crate::state_transition::identity_create_transition::IdentityCreateTransition;
use crate::state_transition::identity_topup_transition::IdentityTopUpTransition;
use crate::state_transition::identity_update_transition::IdentityUpdateTransition;
use crate::state_transition::public_key_in_creation::accessors::{
    IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreationV0Setters,
};
use crate::state_transition::StateTransition;
use crate::util::witness_signature::{identity_entry_len, SignatureScheme};
use crate::version::PlatformVersion;
use crate::ProtocolError;
use strum::IntoEnumIterator;

/// Slot kinds 0 through 2. Wire kind 9 is reserved for a shielded bundle.
/// The index of a proof's key is inferred from content and occupies no declaration bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SlotDeclaration {
    IdentityKey { signing_key_id: KeyID },
    AssetLockKey,
    ProofOfPossession { key_index: usize },
}

impl SlotDeclaration {
    fn kind(self) -> u8 {
        match self {
            Self::IdentityKey { .. } => 0,
            Self::AssetLockKey => 1,
            Self::ProofOfPossession { .. } => 2,
        }
    }

    pub(super) fn encode(self, output: &mut Vec<u8>) -> Result<(), ProtocolError> {
        output.push(self.kind());
        if let Self::IdentityKey { signing_key_id } = self {
            put_varint(output, signing_key_id.into())?;
        }
        Ok(())
    }

    pub(super) fn read(&mut self, input: &mut &[u8]) -> Result<(), ProtocolError> {
        if byte(input)? != self.kind() {
            return Err(invalid(
                "slot kind differs from the slot required by content",
            ));
        }
        if let Self::IdentityKey { signing_key_id } = self {
            *signing_key_id = KeyID::try_from(varint(input)?)
                .map_err(|_| invalid("signing key id out of range"))?;
        }
        Ok(())
    }

    fn validate_entry(
        self,
        content: &StateTransition,
        size: usize,
        signing_key_type: Option<KeyType>,
    ) -> Result<(), ProtocolError> {
        let valid = match self {
            Self::IdentityKey { .. } => match signing_key_type {
                Some(ty) => identity_entry_len(ty) == Some(size),
                None => KeyType::iter().any(|ty| identity_entry_len(ty) == Some(size)),
            },
            Self::AssetLockKey => size == SignatureScheme::Secp256k1.signature_len(),
            Self::ProofOfPossession { key_index } => content
                .public_keys_in_creation()
                .get(key_index)
                .and_then(|key| SignatureScheme::for_key_type(key.key_type()))
                .is_some_and(|scheme| scheme.signature_len() == size),
        };
        if !valid {
            return Err(invalid("witness entry has the wrong size for its slot"));
        }
        Ok(())
    }

    pub(super) fn write_entry(
        self,
        content: &StateTransition,
        signing_key_type: Option<KeyType>,
        output: &mut Vec<u8>,
    ) -> Result<(), ProtocolError> {
        let sig = match self {
            Self::IdentityKey { .. } | Self::AssetLockKey => content.signature(),
            Self::ProofOfPossession { key_index } => content
                .public_keys_in_creation()
                .get(key_index)
                .map(|k| k.signature()),
        };
        let sig = sig
            .ok_or_else(|| invalid("missing signature field"))?
            .as_slice();
        self.validate_entry(content, sig.len(), signing_key_type)?;
        put_varint(output, sig.len() as u64)?;
        output.extend_from_slice(sig);
        Ok(())
    }

    pub(super) fn join(
        self,
        content: &mut StateTransition,
        signing_key_type: Option<KeyType>,
        reader: Option<&mut &[u8]>,
    ) -> Result<(), ProtocolError> {
        if let Self::IdentityKey { signing_key_id } = self {
            content.set_signature_public_key_id(signing_key_id);
        }
        let Some(reader) = reader else { return Ok(()) };
        let len = usize::try_from(varint(reader)?)
            .map_err(|_| invalid("witness entry length out of range"))?;
        self.validate_entry(content, len, signing_key_type)?;
        let signature = take(reader, len)?.to_vec().into();
        match self {
            Self::IdentityKey { .. } => {
                if !content.set_signature(signature) {
                    return Err(invalid("missing identity signature field"));
                }
            }
            Self::AssetLockKey => match content {
                StateTransition::IdentityCreate(IdentityCreateTransition::V0(st)) => {
                    st.signature = signature
                }
                StateTransition::IdentityTopUp(IdentityTopUpTransition::V0(st)) => {
                    st.signature = signature
                }
                _ => return Err(invalid("missing asset lock signature field")),
            },
            Self::ProofOfPossession { key_index } => {
                let keys = match content {
                    StateTransition::IdentityCreate(IdentityCreateTransition::V0(st)) => {
                        &mut st.public_keys
                    }
                    StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(st)) => {
                        &mut st.add_public_keys
                    }
                    _ => return Err(invalid("missing keys in creation")),
                };
                keys.get_mut(key_index)
                    .ok_or_else(|| invalid("missing proof of possession field"))?
                    .set_signature(signature);
            }
        }
        Ok(())
    }
}

pub(super) fn require_split_version(
    wire_version: u8,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    if wire_version != SPLIT_FORM_VERSION {
        return Err(invalid("unknown split form version"));
    }
    let version = wire_version.into();
    if !platform_version
        .dpp
        .state_transition_serialization_versions
        .split_form
        .as_ref()
        .is_some_and(|b| (b.min_version..=b.max_version).contains(&version))
    {
        return Err(invalid(
            "split form is unavailable at this protocol version",
        ));
    }
    Ok(())
}

/// Decide eligibility and derive the required sequence using the decoded wire variants.
pub(super) fn declarations(
    content: &StateTransition,
    platform_version: &PlatformVersion,
) -> Result<Vec<SlotDeclaration>, ProtocolError> {
    require_split_version(SPLIT_FORM_VERSION, platform_version)?;
    content.check_active_version(platform_version)?;
    if matches!(content, StateTransition::Batch(_)) && content.carries_a_shielded_bundle() {
        return Err(invalid("split form cannot carry a shielded bundle"));
    }
    let first = match content {
        StateTransition::IdentityCreate(_) | StateTransition::IdentityTopUp(_) => {
            SlotDeclaration::AssetLockKey
        }
        StateTransition::DataContractCreate(_)
        | StateTransition::DataContractUpdate(_)
        | StateTransition::Batch(_)
        | StateTransition::IdentityCreditWithdrawal(_)
        | StateTransition::IdentityUpdate(_)
        | StateTransition::IdentityCreditTransfer(_)
        | StateTransition::MasternodeVote(_)
        | StateTransition::IdentityCreditTransferToAddresses(_)
        | StateTransition::IdentityKeyLimitsUpdate(_)
        | StateTransition::ContractUserModeration(_)
        | StateTransition::ContractFeeClaim(_) => SlotDeclaration::IdentityKey {
            signing_key_id: content
                .signature_public_key_id()
                .ok_or_else(|| invalid("unsupported split-form transition kind"))?,
        },
        StateTransition::IdentityCreateFromAddresses(_)
        | StateTransition::IdentityTopUpFromAddresses(_)
        | StateTransition::AddressFundsTransfer(_)
        | StateTransition::AddressFundingFromAssetLock(_)
        | StateTransition::AddressCreditWithdrawal(_)
        | StateTransition::Shield(_)
        | StateTransition::ShieldedTransfer(_)
        | StateTransition::Unshield(_)
        | StateTransition::ShieldFromAssetLock(_)
        | StateTransition::ShieldedWithdrawal(_)
        | StateTransition::IdentityCreateFromShieldedPool(_)
        | StateTransition::ShieldFromIdentity(_)
        | StateTransition::IdentityTopUpFromShieldedPool(_)
        | StateTransition::TokenShieldedTransferWithShieldedFee(_)
        | StateTransition::TokenUnshieldWithShieldedFee(_)
        | StateTransition::TokenPurchaseFromShieldedPool(_)
        | StateTransition::PrivateDocumentCreateFromShieldedPool(_) => {
            return Err(invalid("unsupported split-form transition kind"))
        }
    };
    let mut slots = vec![first];
    for (key_index, key) in content.public_keys_in_creation().iter().enumerate() {
        if key.key_type().is_unique_key_type() {
            slots.push(SlotDeclaration::ProofOfPossession { key_index });
        } else if !key.signature().is_empty() {
            return Err(invalid("key without a proof slot carries a signature"));
        }
    }
    Ok(slots)
}
