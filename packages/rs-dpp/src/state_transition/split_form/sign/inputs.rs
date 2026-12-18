use super::{
    check_hash_signature, invalid_signature, local_signature_error, normalize, SplitSigning,
};
use crate::address_funds::{
    AddressKeySet, AddressPublicKey, AddressWitness, P2pqkhWitnessForm, P2pqshKeyWitness,
    PlatformAddress,
};
use crate::identity::signer::Signer;
use crate::state_transition::split_form::address::set_witnesses;
use crate::state_transition::split_form::wire::invalid_write;
use crate::state_transition::StateTransition;
use crate::util::hash::hash_double;
use crate::util::witness_signature::{verify_secp256k1, Secp256k1Signer};
use crate::version::PlatformVersion;
use crate::ProtocolError;
use dashcore::blockdata::script::ScriptBuf;
use dashcore::{signer, PublicKey};
use platform_value::{BinaryData, Bytes32};
use std::collections::BTreeMap;

/// One input's signing choices. Use borrowed private keys locally and `()`
/// for each chosen position when a signer supplies the complete witness.
/// Positions are zero-based. The maps put signatures in script or set order.
pub enum AddressInput<K> {
    P2pkh(K),
    P2sh {
        redeem_script: BinaryData,
        signers: BTreeMap<usize, K>,
        /// None selects the first possible last match of this sequence of keys.
        checks: Option<u8>,
    },
    P2pqkh {
        /// Required even for a stored key, to check the signer's result.
        key: AddressPublicKey,
        form: P2pqkhWitnessForm,
        signer: K,
    },
    P2pqsh {
        set: AddressKeySet,
        signers: BTreeMap<usize, K>,
    },
}

struct ScriptSigners {
    checks: u8,
    /// The script's key count, the bound the codec declares by default.
    key_count: usize,
    keys: Vec<Vec<u8>>,
}

impl ScriptSigners {
    fn new<K>(
        address: &PlatformAddress,
        redeem_script: &BinaryData,
        signers: &BTreeMap<usize, K>,
        checks: Option<u8>,
    ) -> Result<Self, ProtocolError> {
        let script = ScriptBuf::from_bytes(redeem_script.to_vec());
        if *address != PlatformAddress::P2sh(script.script_hash().to_byte_array()) {
            return Err(invalid_write("redeem script does not match input"));
        }
        let (threshold, script_keys) = PlatformAddress::parse_multisig_script(&script)?;
        if signers.len() != threshold {
            return Err(invalid_write(
                "expected exactly the script threshold of signers",
            ));
        }
        // A key selected at a later occurrence still matches its first occurrence
        // after the previous signer. This walk determines the minimum signed bound.
        let mut positions = script_keys.iter().enumerate();
        let mut keys = Vec::with_capacity(threshold);
        let mut last = 0;
        for index in signers.keys() {
            let selected = script_keys
                .get(*index)
                .ok_or_else(|| invalid_write("invalid script position"))?;
            for (position, key) in positions.by_ref() {
                PublicKey::from_slice(key)
                    .map_err(|_| invalid_write("invalid script public key"))?;
                if key == selected {
                    last = position + 1;
                    keys.push(key.clone());
                    break;
                }
            }
        }
        let checks = checks
            .unwrap_or(u8::try_from(last).map_err(|_| invalid_write("too many script keys"))?);
        if keys.len() != threshold || !(last..=script_keys.len()).contains(&usize::from(checks)) {
            return Err(invalid_write(
                "P2SH check bound outside last match through key count",
            ));
        }
        Ok(Self {
            checks,
            key_count: script_keys.len(),
            keys,
        })
    }

    fn check(&self, signatures: &mut [BinaryData], data: &[u8]) -> Result<(), ProtocolError> {
        if signatures.len() != self.keys.len() {
            return Err(invalid_write("wrong P2SH signature count"));
        }
        let digest = hash_double(data);
        let mut seen = BTreeMap::new();
        for (key, sig) in self.keys.iter().zip(signatures) {
            normalize::secp256k1(&mut sig.0, true)?;
            verify_secp256k1(&digest, sig.as_slice(), Secp256k1Signer::PublicKey(key))
                .map_err(|_| invalid_signature())?;
            // A randomized signer can sign twice with the same key. Emit its
            // first signature at every match, even across intervening keys.
            *sig = seen.entry(key).or_insert_with(|| sig.clone()).clone();
        }
        Ok(())
    }
}

impl<K> AddressInput<K> {
    fn template(&self, address: &PlatformAddress) -> Result<AddressWitness, ProtocolError> {
        let signature = BinaryData::default();
        Ok(match self {
            Self::P2pkh(_) => AddressWitness::P2pkh { signature },
            Self::P2sh { redeem_script, .. } => AddressWitness::P2sh {
                redeem_script: redeem_script.clone(),
                signatures: vec![],
            },
            Self::P2pqkh { key, form, .. } => {
                if *address != key.address() {
                    return Err(invalid_write("P2PQKH key does not match input"));
                }
                match form {
                    P2pqkhWitnessForm::UsesStoredPublicKey => AddressWitness::P2pqkhStoredKey {
                        key_type: key.key_type(),
                        signature,
                    },
                    _ => AddressWitness::P2pqkh {
                        key_type: key.key_type(),
                        public_key: key.data().clone(),
                        store_public_key: *form == P2pqkhWitnessForm::CarriesPublicKeyToStore,
                        signature,
                    },
                }
            }
            Self::P2pqsh { set, signers } => {
                if *address != set.address()
                    || signers.len() != usize::from(set.threshold())
                    || signers.keys().any(|&i| i >= set.keys().len())
                {
                    return Err(invalid_write("invalid P2PQSH set or signer subset"));
                }
                let keys = set
                    .keys()
                    .iter()
                    .enumerate()
                    .map(|(i, key)| {
                        if signers.contains_key(&i) {
                            P2pqshKeyWitness::Signature {
                                key_type: key.key_type,
                                public_key: BinaryData::default(),
                                signature: BinaryData::default(),
                            }
                        } else {
                            P2pqshKeyWitness::Hash {
                                key_type: key.key_type,
                                key_hash: Bytes32::new(key.key_hash),
                            }
                        }
                    })
                    .collect();
                AddressWitness::P2pqsh {
                    threshold: set.threshold(),
                    keys,
                }
            }
        })
    }

    fn checked_witness(
        &self,
        address: &PlatformAddress,
        script: Option<&ScriptSigners>,
        mut witness: AddressWitness,
        data: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<AddressWitness, ProtocolError> {
        let form = witness.p2pqkh_form();
        match (self, &mut witness) {
            (Self::P2pkh(_), AddressWitness::P2pkh { signature }) => {
                let PlatformAddress::P2pkh(hash) = address else {
                    return Err(invalid_signature());
                };
                check_hash_signature(hash, data, signature)?;
            }
            (
                Self::P2sh { redeem_script, .. },
                AddressWitness::P2sh {
                    redeem_script: actual,
                    signatures,
                },
            ) if redeem_script == actual => {
                script
                    .ok_or_else(invalid_signature)?
                    .check(signatures, data)?;
            }
            (
                Self::P2pqkh {
                    key,
                    form: expected,
                    ..
                },
                AddressWitness::P2pqkh {
                    key_type,
                    signature,
                    ..
                }
                | AddressWitness::P2pqkhStoredKey {
                    key_type,
                    signature,
                },
            ) if form == Some(*expected) && *key_type == key.key_type() => {
                normalize::p384(*key_type, &mut signature.0)?;
                address.verify_bytes_against_witness(
                    &witness,
                    Some(key),
                    data,
                    platform_version,
                )?;
            }
            (Self::P2pqsh { set, signers }, AddressWitness::P2pqsh { keys, .. })
                if keys.len() == set.keys().len() =>
            {
                for (i, key) in keys.iter_mut().enumerate() {
                    if key.signs() != signers.contains_key(&i) {
                        return Err(invalid_write("signer changed P2PQSH subset"));
                    }
                    if let P2pqshKeyWitness::Signature {
                        key_type,
                        signature,
                        ..
                    } = key
                    {
                        normalize::p384(*key_type, &mut signature.0)?;
                    }
                }
                address.verify_bytes_against_witness(&witness, None, data, platform_version)?;
            }
            _ => return Err(invalid_write("signer changed the address witness form")),
        }
        Ok(witness)
    }
}

impl AddressInput<&[u8]> {
    fn sign(
        &self,
        template: &AddressWitness,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        let mut witness = template.clone();
        match (self, &mut witness) {
            (Self::P2pkh(sk), AddressWitness::P2pkh { signature }) => {
                *signature = signer::sign(data, sk)?.to_vec().into();
            }
            (Self::P2sh { signers, .. }, AddressWitness::P2sh { signatures, .. }) => {
                for sk in signers.values() {
                    signatures.push(signer::sign(data, sk)?.to_vec().into());
                }
            }
            (
                Self::P2pqkh { key, form, signer },
                AddressWitness::P2pqkh { signature, .. }
                | AddressWitness::P2pqkhStoredKey { signature, .. },
            ) => {
                *signature =
                    AddressPublicKey::sign_witness(key.key_type(), signer, *form, data)?.into();
            }
            (Self::P2pqsh { set, signers }, AddressWitness::P2pqsh { keys, .. }) => {
                for (i, sk) in signers {
                    let Some(P2pqshKeyWitness::Signature {
                        key_type,
                        public_key,
                        signature,
                    }) = keys.get_mut(*i)
                    else {
                        return Err(invalid_write("missing P2PQSH signer"));
                    };
                    *public_key = AddressKeySet::public_key_from_private_key(*key_type, sk)?.into();
                    *signature = AddressKeySet::sign(*key_type, sk, &set.hash(), data)?.into();
                }
            }
            _ => return Err(invalid_write("invalid address template")),
        }
        Ok(witness)
    }
}

struct PreparedInputs {
    signing: SplitSigning,
    scripts: BTreeMap<PlatformAddress, ScriptSigners>,
}

impl PreparedInputs {
    fn new<K>(
        transition: &StateTransition,
        inputs: &BTreeMap<PlatformAddress, AddressInput<K>>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        if inputs.is_empty()
            || !transition
                .inputs()
                .is_some_and(|actual| actual.keys().eq(inputs.keys()))
        {
            return Err(invalid_write(
                "signing choices must match all address inputs",
            ));
        }
        let mut scripts = BTreeMap::<PlatformAddress, ScriptSigners>::new();
        let mut templates = Vec::with_capacity(inputs.len());
        for (address, input) in inputs {
            if let AddressInput::P2sh {
                redeem_script,
                signers,
                checks,
            } = input
            {
                scripts.insert(
                    *address,
                    ScriptSigners::new(address, redeem_script, signers, *checks)?,
                );
            }
            templates.push(input.template(address)?);
        }

        let mut candidate = transition.clone();
        set_witnesses(&mut candidate, templates)?;
        // An AddressWitness cannot hold a bound below the script's key count, so the codec
        // declares those bounds from this map, in place, wherever the address slots fall.
        let p2sh_checks = scripts
            .iter()
            .filter(|(_, script)| usize::from(script.checks) != script.key_count)
            .map(|(address, script)| (*address, script.checks))
            .collect();
        let signing = SplitSigning::with_p2sh_checks(candidate, p2sh_checks, platform_version)?;
        Ok(Self { signing, scripts })
    }

    fn finish(mut self, witnesses: Vec<AddressWitness>) -> Result<SplitSigning, ProtocolError> {
        set_witnesses(&mut self.signing.transition, witnesses)?;
        Ok(self.signing)
    }
}

impl StateTransition {
    /// The message every slot of the transition signs once `inputs` fix the declarations of
    /// its address inputs, P2SH check bounds included: what [`Self::sign_address_inputs_split`]
    /// and [`Self::sign_address_inputs_external_split`] sign with the same choices. A shielded
    /// bundle signs the split sighash of this message, so a builder can sign its bundles before
    /// its inputs. No signature is made or read.
    pub fn address_inputs_split_signed_part<K>(
        &self,
        inputs: &BTreeMap<PlatformAddress, AddressInput<K>>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, ProtocolError> {
        let prepared = PreparedInputs::new(self, inputs, platform_version)?;
        Ok(prepared.signing.signed_part)
    }

    /// Sign every input over one message, on a copy. Sign any asset lock or
    /// proofs of possession on the result, then call [SplitSigning::into_raw].
    pub fn sign_address_inputs_split(
        &self,
        inputs: &BTreeMap<PlatformAddress, AddressInput<&[u8]>>,
        platform_version: &PlatformVersion,
    ) -> Result<SplitSigning, ProtocolError> {
        let prepared = PreparedInputs::new(self, inputs, platform_version)?;
        let data = prepared.signing.signed_part();
        let mut witnesses = Vec::with_capacity(inputs.len());
        for ((address, input), template) in inputs
            .iter()
            .zip(prepared.signing.transition.address_witnesses())
        {
            let witness = input.sign(template, data)?;
            witnesses.push(
                input
                    .checked_witness(
                        address,
                        prepared.scripts.get(address),
                        witness,
                        data,
                        platform_version,
                    )
                    .map_err(local_signature_error)?,
            );
        }
        prepared.finish(witnesses)
    }

    /// The signer must be configured with the declared forms and chosen keys.
    /// Returned witnesses are normalized and verified before any are attached.
    pub async fn sign_address_inputs_external_split(
        &self,
        inputs: &BTreeMap<PlatformAddress, AddressInput<()>>,
        signer: &(impl Signer<PlatformAddress> + ?Sized),
        platform_version: &PlatformVersion,
    ) -> Result<SplitSigning, ProtocolError> {
        let prepared = PreparedInputs::new(self, inputs, platform_version)?;
        let data = prepared.signing.signed_part();
        let mut witnesses = Vec::with_capacity(inputs.len());
        for (address, input) in inputs {
            let witness = signer.sign_create_witness(address, data).await?;
            witnesses.push(input.checked_witness(
                address,
                prepared.scripts.get(address),
                witness,
                data,
                platform_version,
            )?);
        }
        prepared.finish(witnesses)
    }
}
