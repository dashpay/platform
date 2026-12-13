use crate::error::Error;
use crate::execution::validation::state_transition::authorization::address_input_declaration::address_input_declarations_of_legacy_form;
use crate::execution::validation::state_transition::authorization::address_witness::set_address_witnesses;
use crate::execution::validation::state_transition::authorization::AddressInputDeclaration;
use dpp::platform_value::BinaryData;
use dpp::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Setters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;

/// A state transition as the execution step reads it: without the bytes that only authorize
/// it.
///
/// It holds no signature of an identity-signed transition, no signature made with the key of
/// an asset lock, no signature, redeem script, key hash or checked public key of the witness of
/// an address input, and no proof of possession of a key being added: those are verified by
/// the authorization step, which execution asks once it has read what each is checked against.
/// For each address input it holds the input's declaration instead, which execution charges
/// the verification of its witness by, and the transition holds the witness reduced to that
/// declaration ([`AddressInputDeclaration::witness_without_signatures`]). Everything else the
/// transition carries is here, including the id of the signing key and the public keys a
/// witness asks to have stored. The asset lock signature of a shield from asset lock and every
/// shielded bundle are here too, which execution verifies in the checks that read them.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ExecutionInput {
    state_transition: StateTransition,
    address_input_declarations: Vec<AddressInputDeclaration>,
}

impl ExecutionInput {
    /// The execution input of a transition in the legacy form, which carries its witness: a
    /// copy of it whose signature is emptied, except for a shield from asset lock, whose
    /// address witnesses are reduced to their declarations, and whose added keys carry no proof
    /// of possession, except the keys of an identity create from the shielded pool, verified
    /// with its shielded bundle.
    pub(crate) fn from_legacy_form(
        state_transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        let address_input_declarations =
            address_input_declarations_of_legacy_form(state_transition, platform_version)?;
        let mut state_transition = state_transition.clone();
        if !matches!(state_transition, StateTransition::ShieldFromAssetLock(_)) {
            // `false` for a kind that carries no signature of its own, which leaves it as it is.
            state_transition.set_signature(BinaryData::default());
        }
        if !address_input_declarations.is_empty() {
            set_address_witnesses(
                &mut state_transition,
                address_input_declarations
                    .iter()
                    .map(AddressInputDeclaration::witness_without_signatures)
                    .collect(),
            )?;
        }
        match &mut state_transition {
            StateTransition::IdentityCreate(transition) => {
                remove_proofs_of_possession(transition.public_keys_mut())
            }
            StateTransition::IdentityUpdate(transition) => {
                remove_proofs_of_possession(transition.public_keys_to_add_mut())
            }
            StateTransition::IdentityCreateFromAddresses(transition) => {
                remove_proofs_of_possession(transition.public_keys_mut())
            }
            _ => {}
        }
        Ok(ExecutionInput {
            state_transition,
            address_input_declarations,
        })
    }

    /// The transition without its authorizing bytes, which every execution check reads.
    pub(crate) fn state_transition(&self) -> &StateTransition {
        &self.state_transition
    }

    /// The declaration of each address input of the transition, in the order of its witnesses.
    /// Empty for a transition that spends from no address.
    pub(crate) fn address_input_declarations(&self) -> &[AddressInputDeclaration] {
        &self.address_input_declarations
    }
}

fn remove_proofs_of_possession(keys: &mut [IdentityPublicKeyInCreation]) {
    for key in keys {
        key.set_signature(BinaryData::default());
    }
}
