use crate::error::Error;
use dpp::address_funds::{
    AddressWitness, AddressWitnessVerificationOperations, P2pqshKeyWitness, PlatformAddress,
};
use dpp::identity::KeyType;
use dpp::platform_value::{BinaryData, Bytes32};
use dpp::serialization::Signable;
use dpp::state_transition::split_form::AddressSlot;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use std::collections::BTreeMap;

/// What an address input states about the witness that spends it, without the witness: the
/// form of the witness, the number of signers of each key type, how
/// many keys of a script a verifier tries, and the public key it asks to have stored.
///
/// Execution reads these, and never a signature, a redeem script, a key hash or a public key
/// that is only checked against its address. The fee of verifying a witness is a function of
/// its declaration, so execution charges it from the declaration alone; the authorization step
/// verifies that the witness matches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddressInputDeclaration {
    /// A `P2pkh` witness
    P2pkh,
    /// A `P2sh` witness
    P2sh {
        /// The number of keys of the script a verifier tries until it has matched every
        /// signature it needs: one ECDSA verification each
        checks: u16,
    },
    /// A `P2pqkh` witness that carries the public key
    P2pqkh {
        /// The type of the key
        key_type: KeyType,
        /// The key, when the witness asks to have it stored for the address
        public_key_to_store: Option<BinaryData>,
    },
    /// A `P2pqkhStoredKey` witness, verified with the public key stored for the address
    P2pqkhStoredKey {
        /// The type of the stored key
        key_type: KeyType,
    },
    /// A `P2pqsh` witness
    P2pqsh {
        /// The number of keys of the set that sign
        threshold: u8,
        /// The key types in the order committed to by the address
        key_types: Vec<KeyType>,
        /// One count per type present, including zero when no key of that type signs
        signer_counts: BTreeMap<KeyType, u8>,
    },
}

impl AddressInputDeclaration {
    /// The declaration carried by a decoded split address slot.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "Split address execution is not enabled")
    )]
    pub(crate) fn of_split_slot(slot: &AddressSlot) -> Self {
        match slot {
            AddressSlot::P2pkh => Self::P2pkh,
            AddressSlot::P2sh { checks } => Self::P2sh {
                checks: u16::from(*checks),
            },
            AddressSlot::P2pqkh {
                key_type,
                public_key_to_store,
            } => Self::P2pqkh {
                key_type: *key_type,
                public_key_to_store: public_key_to_store.clone(),
            },
            AddressSlot::P2pqkhStoredKey { key_type } => Self::P2pqkhStoredKey {
                key_type: *key_type,
            },
            AddressSlot::P2pqsh {
                threshold,
                key_types,
                signer_counts,
            } => Self::P2pqsh {
                threshold: *threshold,
                key_types: key_types.clone(),
                signer_counts: signer_counts.clone(),
            },
        }
    }

    /// The declaration of `witness`, a witness of the legacy form, with `p2sh_checks` the
    /// number of keys of its script a verifier tries when it is a `P2sh` witness.
    pub(crate) fn of_legacy_witness(witness: &AddressWitness, p2sh_checks: u16) -> Self {
        match witness {
            AddressWitness::P2pkh { .. } => AddressInputDeclaration::P2pkh,
            AddressWitness::P2sh { .. } => AddressInputDeclaration::P2sh {
                checks: p2sh_checks,
            },
            AddressWitness::P2pqkh {
                key_type,
                public_key,
                store_public_key,
                ..
            } => AddressInputDeclaration::P2pqkh {
                key_type: *key_type,
                public_key_to_store: store_public_key.then(|| public_key.clone()),
            },
            AddressWitness::P2pqkhStoredKey { key_type, .. } => {
                AddressInputDeclaration::P2pqkhStoredKey {
                    key_type: *key_type,
                }
            }
            AddressWitness::P2pqsh { threshold, keys } => {
                let mut key_types = Vec::with_capacity(keys.len());
                let mut signer_counts = BTreeMap::<KeyType, u8>::new();
                for key in keys {
                    key_types.push(key.key_type());
                    let count = signer_counts.entry(key.key_type()).or_default();
                    // Legacy witnesses are reduced before verification rejects oversized sets.
                    *count = count.saturating_add(u8::from(key.signs()));
                }
                Self::P2pqsh {
                    threshold: *threshold,
                    key_types,
                    signer_counts,
                }
            }
        }
    }

    /// The `P2sh` checks of this declaration, or zero for another form.
    pub(crate) fn p2sh_checks(&self) -> u16 {
        match self {
            AddressInputDeclaration::P2sh { checks } => *checks,
            AddressInputDeclaration::P2pkh
            | AddressInputDeclaration::P2pqkh { .. }
            | AddressInputDeclaration::P2pqkhStoredKey { .. }
            | AddressInputDeclaration::P2pqsh { .. } => 0,
        }
    }

    /// Whether the witness is verified with the public key stored for its address.
    pub(crate) fn uses_stored_public_key(&self) -> bool {
        matches!(self, AddressInputDeclaration::P2pqkhStoredKey { .. })
    }

    /// The witness as the execution input holds it: the form, the key types, signer counts
    /// and the public key to store, with every signature, redeem script, key hash and checked
    /// public key left empty. Whatever reads a transition's witnesses for something other than
    /// verifying them (the emergency switches of the key types that sign, the protocol version
    /// a form exists from, the number of witnesses, the public keys to store) reads the same
    /// from it as from the witness it stands for.
    pub(crate) fn witness_without_signatures(&self) -> AddressWitness {
        match self {
            AddressInputDeclaration::P2pkh => AddressWitness::P2pkh {
                signature: BinaryData::default(),
            },
            AddressInputDeclaration::P2sh { .. } => AddressWitness::P2sh {
                signatures: Vec::new(),
                redeem_script: BinaryData::default(),
            },
            AddressInputDeclaration::P2pqkh {
                key_type,
                public_key_to_store,
            } => AddressWitness::P2pqkh {
                key_type: *key_type,
                public_key: public_key_to_store.clone().unwrap_or_default(),
                signature: BinaryData::default(),
                store_public_key: public_key_to_store.is_some(),
            },
            AddressInputDeclaration::P2pqkhStoredKey { key_type } => {
                AddressWitness::P2pqkhStoredKey {
                    key_type: *key_type,
                    signature: BinaryData::default(),
                }
            }
            AddressInputDeclaration::P2pqsh {
                threshold,
                key_types,
                signer_counts,
            } => {
                // Pruned decoding assigns the first positions of each type to its signers.
                let mut remaining = signer_counts.clone();
                let keys = key_types
                    .iter()
                    .map(|&key_type| {
                        let count = remaining.entry(key_type).or_default();
                        if *count > 0 {
                            *count -= 1;
                            P2pqshKeyWitness::Signature {
                                key_type,
                                public_key: BinaryData::default(),
                                signature: BinaryData::default(),
                            }
                        } else {
                            P2pqshKeyWitness::Hash {
                                key_type,
                                key_hash: Bytes32::default(),
                            }
                        }
                    })
                    .collect();
                AddressWitness::P2pqsh {
                    threshold: *threshold,
                    keys,
                }
            }
        }
    }

    /// The operations verifying a witness of this declaration takes, as the verification of
    /// the witness counts them, over signable bytes of `signable_bytes_len` bytes. `None` for a
    /// declaration of a key type no witness of its form is verified with.
    pub(crate) fn verification_operations(
        &self,
        signable_bytes_len: usize,
    ) -> Option<AddressWitnessVerificationOperations> {
        match self {
            AddressInputDeclaration::P2pkh => Some(
                AddressWitnessVerificationOperations::for_p2pkh(signable_bytes_len),
            ),
            AddressInputDeclaration::P2sh { checks } => {
                Some(AddressWitnessVerificationOperations::for_p2sh_multisig(
                    *checks,
                    signable_bytes_len,
                ))
            }
            AddressInputDeclaration::P2pqkh { key_type, .. } => {
                AddressWitnessVerificationOperations::for_p2pqkh_of_key_type(*key_type)
            }
            AddressInputDeclaration::P2pqkhStoredKey { key_type } => Some(
                AddressWitnessVerificationOperations::for_p2pqkh_stored_key_of_key_type(*key_type),
            ),
            AddressInputDeclaration::P2pqsh {
                key_types,
                signer_counts,
                ..
            } => {
                AddressWitnessVerificationOperations::for_p2pqsh_of_counts(key_types, signer_counts)
            }
        }
    }
}

/// The operations verifying witnesses of `declarations` takes, combined as the verification
/// of a transition's witnesses combines them. `None` when one declaration names a key type no
/// witness of its form is verified with.
pub(crate) fn declared_verification_operations(
    declarations: &[AddressInputDeclaration],
    signable_bytes_len: usize,
) -> Option<AddressWitnessVerificationOperations> {
    let mut total = AddressWitnessVerificationOperations::new();
    for declaration in declarations {
        total.combine(&declaration.verification_operations(signable_bytes_len)?);
    }
    Some(total)
}

/// The declarations of the address inputs of `state_transition`, a transition in the legacy
/// form, one for each witness it carries, in order. Empty for a transition that carries none.
///
/// The legacy form does not state how many keys of its script a `P2sh` witness has a verifier
/// try: that is known only by trying them. So the script of each `P2sh` witness is tried here,
/// once, over the signable bytes, and the number of keys tried is its declaration. A witness
/// that does not verify gets zero: the authorization step refuses it, so nothing is charged
/// for it. Nothing is tried for a transition with more inputs than `max_address_inputs`, or
/// with another number of witnesses than of inputs: it is refused before any witness is
/// verified.
pub(crate) fn address_input_declarations_of_legacy_form(
    state_transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Result<Vec<AddressInputDeclaration>, Error> {
    let witnesses = state_transition.address_witnesses();
    if witnesses.is_empty() {
        return Ok(Vec::new());
    }
    let p2sh_inputs: Vec<(&PlatformAddress, &AddressWitness)> = match state_transition.inputs() {
        Some(inputs)
            if inputs.len() == witnesses.len()
                && inputs.len()
                    <= platform_version.dpp.state_transitions.max_address_inputs as usize =>
        {
            inputs
                .keys()
                .zip(witnesses)
                .filter(|(_, witness)| matches!(witness, AddressWitness::P2sh { .. }))
                .collect()
        }
        _ => Vec::new(),
    };
    let signable_bytes = if p2sh_inputs.is_empty() {
        Vec::new()
    } else {
        state_transition.signable_bytes()?
    };
    let mut p2sh_checks = p2sh_inputs.into_iter().map(|(address, witness)| {
        match address.verify_bytes_against_witness(witness, None, &signable_bytes, platform_version)
        {
            Ok(operations) => Ok(operations.ecdsa_signature_verifications),
            Err(error @ ProtocolError::UnknownVersionMismatch { .. }) => Err(error),
            Err(_) => Ok(0),
        }
    });
    witnesses
        .iter()
        .map(|witness| {
            let checks = match witness {
                AddressWitness::P2sh { .. } => p2sh_checks.next().transpose()?.unwrap_or(0),
                AddressWitness::P2pkh { .. }
                | AddressWitness::P2pqkh { .. }
                | AddressWitness::P2pqkhStoredKey { .. }
                | AddressWitness::P2pqsh { .. } => 0,
            };
            Ok(AddressInputDeclaration::of_legacy_witness(witness, checks))
        })
        .collect()
}
