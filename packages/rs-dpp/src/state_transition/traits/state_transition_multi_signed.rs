use std::collections::BTreeMap;

use crate::address_funds::{AddressPublicKey, AddressWitness, PlatformAddress};
use crate::fee::Credits;
use crate::prelude::AddressNonce;

pub trait StateTransitionWitnessSigned: Sized {
    /// Get inputs
    fn inputs(&self) -> &BTreeMap<PlatformAddress, (AddressNonce, Credits)>;
    /// Get inputs as a mutable map
    fn inputs_mut(&mut self) -> &mut BTreeMap<PlatformAddress, (AddressNonce, Credits)>;
    /// Set inputs
    fn set_inputs(&mut self, inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>);

    /// returns the witnesses as an array
    fn witnesses(&self) -> &Vec<AddressWitness>;
    /// set new witnesses
    fn set_witnesses(&mut self, witnesses: Vec<AddressWitness>);

    /// The public keys this transition asks to have stored: for each address it spends from
    /// with a `P2pqkh` witness that sets `store_public_key`, the public key the witness
    /// carries. Empty for a transition without such a witness.
    ///
    /// Whether a key is its address's own is for the verification of the witnesses to say:
    /// this reads what a transition asks for, and is meant for one whose witnesses verified.
    fn public_keys_to_store(&self) -> BTreeMap<PlatformAddress, AddressPublicKey> {
        self.inputs()
            .keys()
            .zip(self.witnesses())
            .filter_map(|(address, witness)| {
                witness
                    .public_key_to_store()
                    .map(|public_key| (*address, public_key))
            })
            .collect()
    }
}
