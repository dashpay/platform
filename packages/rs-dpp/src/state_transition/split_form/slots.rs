use super::address::AddressSlot;
use super::bundle::{bundles, Bundle};
use super::wire::{
    byte, invalid, invalid_write, put_varint, take, varint, write_error, SPLIT_FORM_VERSION,
};
use crate::address_funds::PlatformAddress;
use crate::consensus::basic::UnsupportedFeatureError;
use crate::consensus::ConsensusError;
use crate::identity::{KeyID, KeyType};
use crate::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use crate::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use crate::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use crate::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use crate::state_transition::public_key_in_creation::accessors::{
    IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreationV0Setters,
};
use crate::state_transition::state_transitions::shielded::common_validation::validate_actions_count;
use crate::state_transition::StateTransition;
use crate::util::witness_signature::{identity_entry_len, SignatureScheme};
use crate::version::PlatformVersion;
use crate::ProtocolError;
use strum::IntoEnumIterator;

/// Key and bundle indices are inferred from content and occupy no declaration bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SlotDeclaration {
    IdentityKey {
        signing_key_id: KeyID,
    },
    AssetLockKey,
    ProofOfPossession {
        key_index: usize,
    },
    Address(AddressSlot),
    ShieldedBundle {
        bundle_index: usize,
        proof_hash: [u8; 32],
    },
}

impl SlotDeclaration {
    fn kind(&self) -> u8 {
        match self {
            Self::IdentityKey { .. } => 0,
            Self::AssetLockKey => 1,
            Self::ProofOfPossession { .. } => 2,
            Self::Address(slot) => slot.kind(),
            Self::ShieldedBundle { .. } => 9,
        }
    }

    pub(super) fn encode(&self, output: &mut Vec<u8>) -> Result<(), ProtocolError> {
        output.push(self.kind());
        match self {
            Self::IdentityKey { signing_key_id } => put_varint(output, (*signing_key_id).into())?,
            Self::ShieldedBundle { proof_hash, .. } => output.extend_from_slice(proof_hash),
            Self::Address(slot) => slot.encode_fields(output)?,
            Self::AssetLockKey | Self::ProofOfPossession { .. } => {}
        }
        Ok(())
    }

    pub(super) fn read(&mut self, input: &mut &[u8]) -> Result<(), ProtocolError> {
        if byte(input)? != self.kind() {
            return Err(invalid(
                "slot kind differs from the slot required by content",
            ));
        }
        match self {
            Self::IdentityKey { signing_key_id } => {
                *signing_key_id = KeyID::try_from(varint(input)?)
                    .map_err(|_| invalid("signing key id out of range"))?;
            }
            Self::Address(_) => return Err(invalid("address declaration needs its input")),
            Self::ShieldedBundle { proof_hash, .. } => proof_hash.copy_from_slice(take(input, 32)?),
            Self::AssetLockKey | Self::ProofOfPossession { .. } => {}
        }
        Ok(())
    }

    fn validate_signature(
        &self,
        content: &StateTransition,
        size: usize,
        signing_key_type: Option<KeyType>,
    ) -> Result<(), ProtocolError> {
        let valid = match self {
            Self::IdentityKey { .. } => match signing_key_type {
                Some(ty) => identity_entry_len(ty) == Some(size),
                None => KeyType::iter().any(|ty| identity_entry_len(ty) == Some(size)),
            },
            Self::Address(_) | Self::ShieldedBundle { .. } => false,
            Self::AssetLockKey => size == SignatureScheme::Secp256k1.signature_len(),
            Self::ProofOfPossession { key_index } => content
                .public_keys_in_creation()
                .get(*key_index)
                .and_then(|key| SignatureScheme::for_key_type(key.key_type()))
                .is_some_and(|scheme| scheme.signature_len() == size),
        };
        if !valid {
            return Err(invalid("witness entry has the wrong size for its slot"));
        }
        Ok(())
    }

    pub(super) fn write_signature(
        &self,
        content: &StateTransition,
        signing_key_type: Option<KeyType>,
        output: &mut Vec<u8>,
    ) -> Result<(), ProtocolError> {
        let sig = match self {
            Self::Address(_) | Self::ShieldedBundle { .. } => {
                return Err(invalid_write("expected a signature slot"))
            }
            Self::IdentityKey { .. } | Self::AssetLockKey => content.signature(),
            Self::ProofOfPossession { key_index } => content
                .public_keys_in_creation()
                .get(*key_index)
                .map(|k| k.signature()),
        };
        let sig = sig
            .ok_or_else(|| invalid_write("missing signature field"))?
            .as_slice();
        self.validate_signature(content, sig.len(), signing_key_type)
            .map_err(write_error)?;
        put_varint(output, sig.len() as u64)?;
        output.extend_from_slice(sig);
        Ok(())
    }

    pub(super) fn join_signature(
        &self,
        content: &mut StateTransition,
        signing_key_type: Option<KeyType>,
        reader: Option<&mut &[u8]>,
    ) -> Result<(), ProtocolError> {
        if let Self::IdentityKey { signing_key_id } = self {
            content.set_signature_public_key_id(*signing_key_id);
        }
        let Some(reader) = reader else { return Ok(()) };
        let read_signature = |content: &StateTransition, reader: &mut &[u8]| {
            let len = usize::try_from(varint(reader)?)
                .map_err(|_| invalid("witness entry length out of range"))?;
            self.validate_signature(content, len, signing_key_type)?;
            Ok::<_, ProtocolError>(take(reader, len)?.to_vec().into())
        };
        match self {
            Self::Address(_) | Self::ShieldedBundle { .. } => {
                return Err(invalid("expected a signature slot"))
            }
            Self::IdentityKey { .. } | Self::AssetLockKey => {
                let signature = read_signature(content, reader)?;
                if !content.set_signature(signature) {
                    return Err(invalid("missing signature field"));
                }
            }
            Self::ProofOfPossession { key_index } => {
                let signature = read_signature(content, reader)?;
                let keys = match content {
                    StateTransition::IdentityCreate(st) => st.public_keys_mut().as_mut_slice(),
                    StateTransition::IdentityUpdate(st) => st.public_keys_to_add_mut(),
                    StateTransition::IdentityCreateFromAddresses(st) => {
                        st.public_keys_mut().as_mut_slice()
                    }
                    StateTransition::IdentityCreateFromShieldedPool(
                        IdentityCreateFromShieldedPoolTransition::V0(st),
                    ) => st.public_keys.as_mut_slice(),
                    _ => return Err(invalid("missing keys in creation")),
                };
                keys.get_mut(*key_index)
                    .ok_or_else(|| invalid("missing proof of possession field"))?
                    .set_signature(signature);
            }
        }
        Ok(())
    }
}

/// Readers select the version on the wire. Writers must use the configured default.
pub(super) fn split_version(
    wire_version: Option<u8>,
    platform_version: &PlatformVersion,
) -> Result<u8, ProtocolError> {
    let bounds = platform_version
        .dpp
        .state_transition_serialization_versions
        .split_form
        .as_ref();
    let version = match wire_version {
        Some(version) => u16::from(version),
        None => bounds.map_or(u16::from(SPLIT_FORM_VERSION), |b| b.default_current_version),
    };
    if version != u16::from(SPLIT_FORM_VERSION) {
        return Err(invalid("unknown split form version"));
    }
    if !bounds.is_some_and(|b| (b.min_version..=b.max_version).contains(&version)) {
        if wire_version.is_some() {
            return Err(ConsensusError::from(UnsupportedFeatureError::new(
                "split form".into(),
                platform_version.protocol_version,
            ))
            .into());
        }
        return Err(ProtocolError::UnsupportedVersionMismatch {
            method: "split_form".into(),
            allowed_versions: bounds
                .map(|b| (b.min_version..=b.max_version).collect())
                .unwrap_or_default(),
            received: version,
        });
    }
    Ok(SPLIT_FORM_VERSION)
}

/// The content determines the slot order. Address inputs supply the address family,
/// while their witness or declaration determines the exact form. Bundles follow last.
pub(super) struct Slots<'a> {
    pub ordinary: Vec<SlotDeclaration>,
    pub addresses: Vec<&'a PlatformAddress>,
    pub bundles: Vec<Bundle<'a>>,
}

impl Slots<'_> {
    pub fn len(&self) -> usize {
        self.ordinary.len() + self.addresses.len() + self.bundles.len()
    }
}

/// Decide eligibility and derive the required sequence using the decoded wire variants.
pub(super) fn declarations<'a>(
    content: &'a StateTransition,
    platform_version: &PlatformVersion,
) -> Result<Slots<'a>, ProtocolError> {
    content.check_active_version(platform_version)?;
    let mut slots = Vec::new();
    match content {
        StateTransition::IdentityCreate(_)
        | StateTransition::IdentityTopUp(_)
        | StateTransition::AddressFundingFromAssetLock(_)
        | StateTransition::ShieldFromAssetLock(_) => slots.push(SlotDeclaration::AssetLockKey),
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
        | StateTransition::ContractFeeClaim(_)
        | StateTransition::SmartContract(_)
        | StateTransition::ShieldFromIdentity(_) => slots.push(SlotDeclaration::IdentityKey {
            signing_key_id: content
                .signature_public_key_id()
                .ok_or_else(|| invalid("unsupported split-form transition kind"))?,
        }),
        StateTransition::IdentityCreateFromAddresses(_)
        | StateTransition::IdentityTopUpFromAddresses(_)
        | StateTransition::AddressFundsTransfer(_)
        | StateTransition::AddressCreditWithdrawal(_)
        | StateTransition::Shield(_) => {}
        StateTransition::ShieldedTransfer(_)
        | StateTransition::Unshield(_)
        | StateTransition::ShieldedWithdrawal(_)
        | StateTransition::IdentityCreateFromShieldedPool(_)
        | StateTransition::IdentityTopUpFromShieldedPool(_)
        | StateTransition::TokenShieldedTransferWithShieldedFee(_)
        | StateTransition::TokenUnshieldWithShieldedFee(_)
        | StateTransition::TokenPurchaseFromShieldedPool(_)
        | StateTransition::PrivateDocumentCreateFromShieldedPool(_) => {}
    }
    for (key_index, key) in content.public_keys_in_creation().iter().enumerate() {
        if key.key_type().is_unique_key_type() {
            slots.push(SlotDeclaration::ProofOfPossession { key_index });
        } else if !key.signature().is_empty() {
            return Err(invalid("key without a proof slot carries a signature"));
        }
    }
    let mut addresses = Vec::new();
    if let Some(inputs) = content.inputs() {
        if inputs.len() > usize::from(platform_version.dpp.state_transitions.max_address_inputs) {
            return Err(invalid("too many split-form address inputs"));
        }
        addresses.extend(inputs.keys());
    }
    let bundles = bundles(content);
    for bundle in &bundles {
        if !validate_actions_count(
            bundle.actions,
            platform_version
                .system_limits
                .max_shielded_transition_actions,
        )
        .is_valid()
        {
            return Err(invalid("invalid shielded bundle action count"));
        }
    }
    if slots.is_empty() && addresses.is_empty() && bundles.is_empty() {
        return Err(invalid("split form requires at least one slot"));
    }
    Ok(Slots {
        ordinary: slots,
        addresses,
        bundles,
    })
}
