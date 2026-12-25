use super::wire::{byte, invalid, put_varint, take, varint};
use crate::address_funds::{
    encoded_length_size, scheme_sizes, AddressKeySet, AddressWitness, P2pqshKeyWitness,
    PlatformAddress, MAX_P2SH_SIGNATURES, P2PQSH_HASH_SIZE,
};
use crate::identity::KeyType;
use crate::state_transition::{StateTransition, StateTransitionWitnessSigned};
use crate::util::witness_signature::SignatureScheme;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use dashcore::blockdata::script::ScriptBuf;
use platform_value::{BinaryData, Bytes32};
use std::collections::BTreeMap;

/// The signed declaration of one input, in the order of the content's address map.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AddressSlot {
    P2pkh,
    P2sh {
        checks: u8,
    },
    P2pqkh {
        key_type: KeyType,
        public_key_to_store: Option<BinaryData>,
    },
    P2pqkhStoredKey {
        key_type: KeyType,
    },
    P2pqsh {
        threshold: u8,
        key_types: Vec<KeyType>,
        /// Includes zero for every type present that has no signer.
        signer_counts: BTreeMap<KeyType, u8>,
    },
}

fn sizes(key_type: KeyType) -> Result<(usize, usize), ProtocolError> {
    scheme_sizes(key_type).ok_or_else(|| invalid("invalid address key type"))
}

fn read_type(input: &mut &[u8]) -> Result<KeyType, ProtocolError> {
    let key_type =
        KeyType::try_from(byte(input)?).map_err(|_| invalid("unknown address key type"))?;
    sizes(key_type)?;
    Ok(key_type)
}

fn field_len(size: usize) -> usize {
    encoded_length_size(size) + size
}

fn put_bytes(out: &mut Vec<u8>, data: &BinaryData, size: usize) -> Result<(), ProtocolError> {
    if data.len() != size {
        return Err(invalid("wrong address field length"));
    }
    put_varint(out, size as u64)?;
    out.extend_from_slice(data.as_slice());
    Ok(())
}

fn read_bytes(input: &mut &[u8], size: usize) -> Result<BinaryData, ProtocolError> {
    if varint(input)? != size as u64 {
        return Err(invalid("wrong address field length"));
    }
    Ok(take(input, size)?.to_vec().into())
}

fn multisig(script: &BinaryData) -> Result<(usize, u8), ProtocolError> {
    let (threshold, keys) =
        PlatformAddress::parse_multisig_script(&ScriptBuf::from_bytes(script.to_vec()))
            .map_err(|_| invalid("invalid multisig redeem script"))?;
    let n = u8::try_from(keys.len()).map_err(|_| invalid("too many multisig keys"))?;
    Ok((threshold, n))
}

fn check_count(k: usize, platform_version: &PlatformVersion) -> Result<(), ProtocolError> {
    AddressKeySet::check_key_count(k, platform_version)
        .map_err(|_| invalid("invalid P2PQSH key count"))
}

/// Both paths bound k before collecting keys or incrementing any one-byte counters.
fn check_set(
    threshold: u8,
    key_types: &[KeyType],
    counts: &BTreeMap<KeyType, u8>,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    if threshold == 0
        || usize::from(threshold) > key_types.len()
        || counts.values().map(|&n| usize::from(n)).sum::<usize>() != usize::from(threshold)
    {
        return Err(invalid("invalid P2PQSH threshold or signer total"));
    }
    let size = AddressKeySet::largest_witness_size_for_types(threshold, key_types.iter().copied())
        .map_err(|_| invalid("invalid P2PQSH key type"))?;
    if size as u64 > platform_version.system_limits.max_state_transition_size {
        return Err(invalid(
            "largest P2PQSH witness exceeds the transition limit",
        ));
    }
    Ok(())
}

impl AddressSlot {
    pub(super) fn kind(&self) -> u8 {
        match self {
            Self::P2pkh => 3,
            Self::P2sh { .. } => 4,
            Self::P2pqkh {
                public_key_to_store: None,
                ..
            } => 5,
            Self::P2pqkhStoredKey { .. } => 6,
            Self::P2pqkh {
                public_key_to_store: Some(_),
                ..
            } => 7,
            Self::P2pqsh { .. } => 8,
        }
    }

    pub(super) fn encode_fields(&self, out: &mut Vec<u8>) -> Result<(), ProtocolError> {
        match self {
            Self::P2pkh => {}
            Self::P2sh { checks } => out.push(*checks),
            Self::P2pqkh {
                key_type,
                public_key_to_store,
            } => {
                out.push(*key_type as u8);
                if let Some(key) = public_key_to_store {
                    put_bytes(out, key, sizes(*key_type)?.0)?;
                }
            }
            Self::P2pqkhStoredKey { key_type } => out.push(*key_type as u8),
            Self::P2pqsh {
                threshold,
                key_types,
                signer_counts,
            } => {
                out.push(*threshold);
                put_varint(out, key_types.len() as u64)?;
                out.extend(key_types.iter().map(|&ty| ty as u8));
                // KeyType orders by its numeric discriminant.
                for &count in signer_counts.values() {
                    put_varint(out, count.into())?;
                }
            }
        }
        Ok(())
    }

    /// A signer supplies the witness form, script and signer choices before signing.
    /// Return the exact entry length even when the witness-only keys and signatures
    /// are absent. Script and key counts are bounded before computing their sizes.
    /// `checks` declares the bound of a P2SH input, from the script's threshold through its
    /// key count; without it the bound is the key count. Any other input refuses one.
    pub(super) fn split(
        address: &PlatformAddress,
        witness: &AddressWitness,
        checks: Option<u8>,
        entry: Option<&mut Vec<u8>>,
        platform_version: &PlatformVersion,
    ) -> Result<(Self, usize), ProtocolError> {
        let compact = SignatureScheme::Secp256k1.signature_len();
        if checks.is_some() && !matches!(witness, AddressWitness::P2sh { .. }) {
            return Err(invalid("P2SH check bound for an input that is not P2SH"));
        }
        match (address, witness) {
            (PlatformAddress::P2pkh(_), AddressWitness::P2pkh { signature }) => {
                if let Some(out) = entry {
                    put_bytes(out, signature, compact)?;
                }
                Ok((Self::P2pkh, field_len(compact)))
            }
            (
                PlatformAddress::P2sh(_),
                AddressWitness::P2sh {
                    signatures,
                    redeem_script,
                },
            ) => {
                // The legacy witness has no bound. The script's n covers every possible
                // last match and is known before the signatures over this declaration exist.
                // A smaller bound must still leave room for the threshold of signatures.
                let (threshold, n) = multisig(redeem_script)?;
                let checks = checks.unwrap_or(n);
                if usize::from(checks) < threshold || checks > n {
                    return Err(invalid(
                        "P2SH check bound outside the threshold through the key count",
                    ));
                }
                if let Some(out) = entry {
                    if signatures.len() != threshold {
                        return Err(invalid("wrong multisig signature count"));
                    }
                    put_bytes(out, redeem_script, redeem_script.len())?;
                    put_varint(out, threshold as u64)?;
                    for signature in signatures {
                        put_bytes(out, signature, compact)?;
                    }
                }
                let len = field_len(redeem_script.len())
                    + encoded_length_size(threshold)
                    + threshold * field_len(compact);
                Ok((Self::P2sh { checks }, len))
            }
            (
                PlatformAddress::P2pqkh(_),
                AddressWitness::P2pqkh {
                    key_type,
                    public_key,
                    signature,
                    store_public_key,
                },
            ) => {
                let (pk, sig) = sizes(*key_type)?;
                if let Some(out) = entry {
                    if !store_public_key {
                        put_bytes(out, public_key, pk)?;
                    }
                    put_bytes(out, signature, sig)?;
                }
                let len = field_len(sig) + if *store_public_key { 0 } else { field_len(pk) };
                Ok((
                    Self::P2pqkh {
                        key_type: *key_type,
                        public_key_to_store: store_public_key.then(|| public_key.clone()),
                    },
                    len,
                ))
            }
            (
                PlatformAddress::P2pqkh(_),
                AddressWitness::P2pqkhStoredKey {
                    key_type,
                    signature,
                },
            ) => {
                let (_, sig) = sizes(*key_type)?;
                if let Some(out) = entry {
                    put_bytes(out, signature, sig)?;
                }
                Ok((
                    Self::P2pqkhStoredKey {
                        key_type: *key_type,
                    },
                    field_len(sig),
                ))
            }
            (PlatformAddress::P2pqsh(_), AddressWitness::P2pqsh { threshold, keys }) => {
                check_count(keys.len(), platform_version)?;
                let mut signer_counts = BTreeMap::<KeyType, u8>::new();
                let mut key_types = Vec::with_capacity(keys.len());
                for key in keys {
                    key_types.push(key.key_type());
                    *signer_counts.entry(key.key_type()).or_default() += u8::from(key.signs());
                }
                check_set(*threshold, &key_types, &signer_counts, platform_version)?;
                if let Some(out) = entry {
                    for key in keys {
                        out.push(u8::from(key.signs()));
                        match key {
                            P2pqshKeyWitness::Hash { key_hash, .. } => {
                                out.extend_from_slice(key_hash.as_slice())
                            }
                            P2pqshKeyWitness::Signature {
                                key_type,
                                public_key,
                                signature,
                            } => {
                                let (pk, sig) = sizes(*key_type)?;
                                put_bytes(out, public_key, pk)?;
                                put_bytes(out, signature, sig)?;
                            }
                        }
                    }
                }
                // One flag per key, then either a hash or the signer's two fields.
                let mut len =
                    keys.len() + (keys.len() - usize::from(*threshold)) * P2PQSH_HASH_SIZE;
                for (&ty, &count) in &signer_counts {
                    let (pk, sig) = sizes(ty)?;
                    len += usize::from(count) * (field_len(pk) + field_len(sig));
                }
                Ok((
                    Self::P2pqsh {
                        threshold: *threshold,
                        key_types,
                        signer_counts,
                    },
                    len,
                ))
            }
            _ => Err(invalid("address witness does not match input type")),
        }
    }

    pub(super) fn read(
        address: &PlatformAddress,
        input: &mut &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        match (address, byte(input)?) {
            (PlatformAddress::P2pkh(_), 3) => Ok(Self::P2pkh),
            (PlatformAddress::P2sh(_), 4) => {
                let checks = byte(input)?;
                // The legacy bound includes one dummy entry, absent from the split form.
                if checks == 0 || usize::from(checks) >= MAX_P2SH_SIGNATURES {
                    return Err(invalid("invalid multisig check bound"));
                }
                Ok(Self::P2sh { checks })
            }
            (PlatformAddress::P2pqkh(_), kind @ (5 | 7)) => {
                let key_type = read_type(input)?;
                let public_key_to_store = if kind == 7 {
                    Some(read_bytes(input, sizes(key_type)?.0)?)
                } else {
                    None
                };
                Ok(Self::P2pqkh {
                    key_type,
                    public_key_to_store,
                })
            }
            (PlatformAddress::P2pqkh(_), 6) => Ok(Self::P2pqkhStoredKey {
                key_type: read_type(input)?,
            }),
            (PlatformAddress::P2pqsh(_), 8) => {
                let threshold = byte(input)?;
                let k = usize::try_from(varint(input)?)
                    .map_err(|_| invalid("P2PQSH key count overflow"))?;
                check_count(k, platform_version)?;
                let mut key_types = Vec::with_capacity(k);
                let mut signer_counts = BTreeMap::<KeyType, u8>::new();
                for _ in 0..k {
                    let ty = read_type(input)?;
                    key_types.push(ty);
                    *signer_counts.entry(ty).or_default() += 1;
                }
                for count in signer_counts.values_mut() {
                    let signers = varint(input)?;
                    if signers > u64::from(*count) {
                        return Err(invalid("too many P2PQSH signers of this type"));
                    }
                    *count = signers as u8;
                }
                check_set(threshold, &key_types, &signer_counts, platform_version)?;
                Ok(Self::P2pqsh {
                    threshold,
                    key_types,
                    signer_counts,
                })
            }
            _ => Err(invalid("address declaration does not match input type")),
        }
    }

    /// Preserve the signer counts of a validated declaration without retaining
    /// witness data. The first positions of each type stand in for its signers.
    pub fn pruned_p2pqsh_witness(
        threshold: u8,
        key_types: &[KeyType],
        signer_counts: &BTreeMap<KeyType, u8>,
    ) -> AddressWitness {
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
        AddressWitness::P2pqsh { threshold, keys }
    }

    pub(super) fn join(
        &self,
        mut entry: Option<&mut &[u8]>,
    ) -> Result<AddressWitness, ProtocolError> {
        let compact = SignatureScheme::Secp256k1.signature_len();
        Ok(match self {
            Self::P2pkh => AddressWitness::P2pkh {
                signature: read_or_empty(entry, compact)?,
            },
            Self::P2sh { checks } => {
                let mut signatures = Vec::new();
                let mut redeem_script = BinaryData::default();
                if let Some(input) = entry {
                    let len = usize::try_from(varint(input)?)
                        .map_err(|_| invalid("multisig script length overflow"))?;
                    redeem_script = take(input, len)?.to_vec().into();
                    let (threshold, n) = multisig(&redeem_script)?;
                    let m = varint(input)?;
                    if m != threshold as u64 || m > u64::from(*checks) || *checks > n {
                        return Err(invalid(
                            "multisig signature count or check bound differs from script",
                        ));
                    }
                    for _ in 0..m {
                        signatures.push(read_bytes(input, compact)?);
                    }
                }
                AddressWitness::P2sh {
                    signatures,
                    redeem_script,
                }
            }
            Self::P2pqkh {
                key_type,
                public_key_to_store,
            } => {
                let (pk, sig) = sizes(*key_type)?;
                let public_key = match public_key_to_store {
                    Some(key) => key.clone(),
                    None => read_or_empty(entry.as_deref_mut(), pk)?,
                };
                AddressWitness::P2pqkh {
                    key_type: *key_type,
                    public_key,
                    signature: read_or_empty(entry, sig)?,
                    store_public_key: public_key_to_store.is_some(),
                }
            }
            Self::P2pqkhStoredKey { key_type } => AddressWitness::P2pqkhStoredKey {
                key_type: *key_type,
                signature: read_or_empty(entry, sizes(*key_type)?.1)?,
            },
            Self::P2pqsh {
                threshold,
                key_types,
                signer_counts,
            } => {
                let Some(input) = entry else {
                    return Ok(Self::pruned_p2pqsh_witness(
                        *threshold,
                        key_types,
                        signer_counts,
                    ));
                };
                let mut remaining = signer_counts.clone();
                let mut keys = Vec::with_capacity(key_types.len());
                for &key_type in key_types {
                    let count = remaining
                        .get_mut(&key_type)
                        .ok_or_else(|| invalid("missing P2PQSH signer count"))?;
                    let signs = match byte(input)? {
                        0 => false,
                        1 => true,
                        _ => return Err(invalid("invalid P2PQSH signer flag")),
                    };
                    keys.push(if signs {
                        *count = count
                            .checked_sub(1)
                            .ok_or_else(|| invalid("unexpected P2PQSH signer"))?;
                        let (pk, sig) = sizes(key_type)?;
                        P2pqshKeyWitness::Signature {
                            key_type,
                            public_key: read_bytes(input, pk)?,
                            signature: read_bytes(input, sig)?,
                        }
                    } else {
                        let mut hash = [0; P2PQSH_HASH_SIZE];
                        hash.copy_from_slice(take(input, P2PQSH_HASH_SIZE)?);
                        P2pqshKeyWitness::Hash {
                            key_type,
                            key_hash: Bytes32::new(hash),
                        }
                    });
                }
                if remaining.values().any(|&n| n != 0) {
                    return Err(invalid("missing P2PQSH signer"));
                }
                AddressWitness::P2pqsh {
                    threshold: *threshold,
                    keys,
                }
            }
        })
    }
}

fn read_or_empty(input: Option<&mut &[u8]>, size: usize) -> Result<BinaryData, ProtocolError> {
    match input {
        Some(input) => read_bytes(input, size),
        None => Ok(BinaryData::default()),
    }
}

pub(super) fn set_witnesses(
    transition: &mut StateTransition,
    witnesses: Vec<AddressWitness>,
) -> Result<(), ProtocolError> {
    match transition {
        StateTransition::AddressFundsTransfer(st) => st.set_witnesses(witnesses),
        StateTransition::AddressCreditWithdrawal(st) => st.set_witnesses(witnesses),
        StateTransition::IdentityCreateFromAddresses(st) => st.set_witnesses(witnesses),
        StateTransition::IdentityTopUpFromAddresses(st) => st.set_witnesses(witnesses),
        StateTransition::AddressFundingFromAssetLock(st) => st.set_witnesses(witnesses),
        StateTransition::Shield(st) => st.set_witnesses(witnesses),
        _ => return Err(invalid("missing address witness fields")),
    }
    Ok(())
}
