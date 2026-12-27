use super::*;
use crate::address_funds::{AddressWitness, P2pqshKeyWitness, PlatformAddress};
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::state_transition::address_funds_transfer_transition::json_convertible_tests as funds;
use crate::state_transition::errors::StateTransitionError;
use crate::state_transition::StateTransitionWitnessSigned;
use platform_value::{BinaryData, Bytes32};

fn assert_size(error: ProtocolError, actual: u64, limit: u64) {
    let ProtocolError::ConsensusError(error) = error else {
        panic!("expected a consensus error, got {error}")
    };
    let ConsensusError::BasicError(BasicError::StateTransitionMaxSizeExceededError(size)) = *error
    else {
        panic!("expected a size error, got {error}")
    };
    assert_eq!(size.actual_size_bytes(), actual);
    assert_eq!(size.max_size_bytes(), limit);
}

#[test]
fn should_preserve_typed_size_errors_on_both_paths() {
    let st = transfer();
    let raw = split(&st);
    let witness = raw.witness.as_ref().unwrap().len() as u64;
    let total = raw.transaction.len() as u64 + witness;
    for (actual, limit) in [(total, total - 1), (witness, witness - 1)] {
        let mut version = TEST_PLATFORM_V8;
        if actual == total {
            version.system_limits.max_state_transition_size = limit;
        } else {
            version.system_limits.max_witness_size = Some(limit);
        }
        assert_size(raw.decode(None, &version).unwrap_err(), actual, limit);
        assert_size(
            RawStateTransition::split(&st, None, &version).unwrap_err(),
            actual,
            limit,
        );
    }
}

#[test]
fn should_preserve_typed_inactive_errors() {
    let st = transfer();
    let raw = split(&st);
    let version = PlatformVersion::get(15).unwrap();
    assert!(matches!(
        raw.decode(None, version),
        Err(ProtocolError::ConsensusError(err))
            if matches!(*err, ConsensusError::BasicError(BasicError::UnsupportedFeatureError(ref feature))
                if feature.feature() == "split form" && feature.current_protocol_version() == version.protocol_version)
    ));
    for error in [
        RawStateTransition::split(&st, None, version).unwrap_err(),
        split_signed_part(&st, version).unwrap_err(),
    ] {
        assert!(
            matches!(error, ProtocolError::UnsupportedVersionMismatch { .. }),
            "{error}"
        );
    }
    let mut unknown = raw;
    unknown.transaction[34] = 1;
    assert!(matches!(
        unknown.decode(None, &TEST_PLATFORM_V8),
        Err(ProtocolError::PlatformDeserializationError(_))
    ));
    assert!(matches!(
        unknown.decode(None, version),
        Err(ProtocolError::PlatformDeserializationError(_))
    ));
    let mut version = TEST_PLATFORM_V8;
    version.protocol_version = 13;
    let (_, st) = every_kind_and_generation()
        .into_iter()
        .find(|(name, _)| *name == "DataContractCreate V1")
        .unwrap();
    for error in [
        split(&st).decode(None, &version).unwrap_err(),
        RawStateTransition::split(&st, None, &version).unwrap_err(),
        split_signed_part(&st, &version).unwrap_err(),
    ] {
        assert!(
            matches!(
                error,
                ProtocolError::StateTransitionError(
                    StateTransitionError::StateTransitionIsNotActiveError { .. }
                )
            ),
            "{error}"
        );
    }
}

const ML: KeyType = KeyType::ML_DSA_65;
const SLH: KeyType = KeyType::SLH_DSA_SHA2_128S;
const COMPOSITE: KeyType = KeyType::ML_DSA_65_ECDSA_P384;

fn script() -> Vec<u8> {
    // 2 of 3 compressed keys.
    let mut bytes = vec![0x52];
    for key in 1..=3 {
        bytes.extend([33, 2]);
        bytes.extend([key; 32]);
    }
    bytes.extend([0x53, 0xae]);
    bytes
}

fn signers(first: bool) -> AddressWitness {
    let ml = P2pqshKeyWitness::Signature {
        key_type: ML,
        public_key: vec![0x81; 1952].into(),
        signature: vec![0x82; 3309].into(),
    };
    let hash = P2pqshKeyWitness::Hash {
        key_type: ML,
        key_hash: Bytes32::new([0x83; 32]),
    };
    let (left, right) = if first { (ml, hash) } else { (hash, ml) };
    AddressWitness::P2pqsh {
        threshold: 2,
        keys: vec![
            P2pqshKeyWitness::Signature {
                key_type: COMPOSITE,
                public_key: vec![0x84; 2001].into(),
                signature: vec![0x85; 3405].into(),
            },
            left,
            P2pqshKeyWitness::Hash {
                key_type: SLH,
                key_hash: Bytes32::new([0x86; 32]),
            },
            right,
        ],
    }
}

pub(super) fn addresses() -> Vec<(PlatformAddress, AddressWitness)> {
    vec![
        (
            PlatformAddress::P2pkh([1; 20]),
            AddressWitness::P2pkh {
                signature: vec![0x31; 65].into(),
            },
        ),
        (
            PlatformAddress::P2sh([2; 20]),
            AddressWitness::P2sh {
                signatures: vec![vec![0x41; 65].into(), vec![0x42; 65].into()],
                redeem_script: script().into(),
            },
        ),
        (
            PlatformAddress::P2pqkh([3; 32]),
            AddressWitness::P2pqkh {
                key_type: ML,
                public_key: vec![0x51; 1952].into(),
                signature: vec![0x52; 3309].into(),
                store_public_key: false,
            },
        ),
        (
            PlatformAddress::P2pqkh([4; 32]),
            AddressWitness::P2pqkhStoredKey {
                key_type: SLH,
                signature: vec![0x61; 7856].into(),
            },
        ),
        (
            PlatformAddress::P2pqkh([5; 32]),
            AddressWitness::P2pqkh {
                key_type: COMPOSITE,
                public_key: vec![0x71; 2001].into(),
                signature: vec![0x72; 3405].into(),
                store_public_key: true,
            },
        ),
        (PlatformAddress::P2pqsh([6; 32]), signers(true)),
    ]
}

pub(super) fn populate(
    st: &mut impl StateTransitionWitnessSigned,
    inputs: Vec<(PlatformAddress, AddressWitness)>,
) {
    st.set_inputs(
        inputs
            .iter()
            .rev()
            .map(|(address, _)| (*address, (1, 1000)))
            .collect(),
    );
    st.set_witnesses(inputs.into_iter().map(|(_, witness)| witness).collect());
}

fn single(index: usize) -> StateTransition {
    let mut st = funds::fixture();
    populate(&mut st, vec![addresses().remove(index)]);
    st.into()
}

// Explicit big-endian length prefixes pin these vectors independently of the codec.
pub(super) fn field(bytes: &mut Vec<u8>, len: u16, fill: u8) {
    if len < 251 {
        bytes.push(len as u8);
    } else {
        bytes.push(251);
        bytes.extend(len.to_be_bytes());
    }
    bytes.extend(vec![fill; usize::from(len)]);
}

pub(super) fn vector(prefix: Option<(u8, u8)>) -> (Vec<u8>, Vec<u8>) {
    let mut declarations = vec![6 + u8::from(prefix.is_some())];
    let mut entries = Vec::new();
    if let Some((kind, fill)) = prefix {
        declarations.push(kind);
        field(&mut entries, 65, fill);
    }
    declarations.extend([3, 4, 3, 5, 5, 6, 8, 7, 11]);
    field(&mut declarations, 2001, 0x71);
    declarations.extend([8, 2, 4, 11, 5, 8, 5, 1, 0, 1]);
    field(&mut entries, 65, 0x31);
    entries.push(105);
    entries.extend(script());
    entries.push(2);
    field(&mut entries, 65, 0x41);
    field(&mut entries, 65, 0x42);
    field(&mut entries, 1952, 0x51);
    field(&mut entries, 3309, 0x52);
    field(&mut entries, 7856, 0x61);
    field(&mut entries, 3405, 0x72);
    entries.push(1);
    field(&mut entries, 2001, 0x84);
    field(&mut entries, 3405, 0x85);
    entries.push(1);
    field(&mut entries, 1952, 0x81);
    field(&mut entries, 3309, 0x82);
    entries.push(0);
    entries.extend([0x86; 32]);
    entries.push(0);
    entries.extend([0x83; 32]);
    (declarations, entries)
}

#[test]
fn should_join_all_address_slots_in_content_order_and_keep_declarations_when_pruned() {
    let mut covered = 0;
    for (label, mut st) in every_kind_and_generation() {
        let prefix = match &mut st {
            StateTransition::AddressFundsTransfer(t) => {
                populate(t, addresses());
                None
            }
            StateTransition::AddressCreditWithdrawal(t) => {
                populate(t, addresses());
                None
            }
            StateTransition::IdentityTopUpFromAddresses(t) => {
                populate(t, addresses());
                None
            }
            StateTransition::IdentityCreateFromAddresses(t) => {
                populate(t, addresses());
                Some((2, 0xcd))
            }
            StateTransition::AddressFundingFromAssetLock(t) => {
                populate(t, addresses());
                Some((1, 0xd4))
            }
            _ => continue,
        };
        covered += 1;
        let (declarations, witness) = vector(prefix);
        let mut raw = split(&st);
        assert_eq!(
            raw,
            raw_with_declarations(&st, &declarations, Some(witness)),
            "{label}"
        );
        let full = decoded(&raw);
        assert_eq!(full.transition, st, "{label}");
        assert!(full.witness_present);
        assert_eq!(
            full.signed_part,
            split_signed_part(&st, &TEST_PLATFORM_V8).unwrap()
        );
        raw.witness = None;
        let pruned = decoded(&raw);
        assert!(!pruned.witness_present);
        assert_eq!(pruned.slots, full.slots);
        assert_eq!(pruned.signed_part, full.signed_part);
        assert!(pruned
            .transition
            .public_keys_in_creation()
            .iter()
            .all(|key| key.signature().is_empty()));
        assert!(pruned
            .transition
            .signature()
            .is_none_or(BinaryData::is_empty));
        let empty = BinaryData::default();
        assert_eq!(
            pruned.transition.address_witnesses(),
            [
                AddressWitness::P2pkh {
                    signature: empty.clone()
                },
                AddressWitness::P2sh {
                    signatures: vec![],
                    redeem_script: empty.clone()
                },
                AddressWitness::P2pqkh {
                    key_type: ML,
                    public_key: empty.clone(),
                    signature: empty.clone(),
                    store_public_key: false
                },
                AddressWitness::P2pqkhStoredKey {
                    key_type: SLH,
                    signature: empty.clone()
                },
                AddressWitness::P2pqkh {
                    key_type: COMPOSITE,
                    public_key: vec![0x71; 2001].into(),
                    signature: empty.clone(),
                    store_public_key: true
                },
                AddressWitness::P2pqsh {
                    threshold: 2,
                    keys: vec![
                        P2pqshKeyWitness::Signature {
                            key_type: COMPOSITE,
                            public_key: empty.clone(),
                            signature: empty.clone()
                        },
                        P2pqshKeyWitness::Signature {
                            key_type: ML,
                            public_key: empty.clone(),
                            signature: empty
                        },
                        P2pqshKeyWitness::Hash {
                            key_type: SLH,
                            key_hash: Bytes32::default()
                        },
                        P2pqshKeyWitness::Hash {
                            key_type: ML,
                            key_hash: Bytes32::default()
                        },
                    ]
                },
            ]
        );
    }
    assert_eq!(covered, 5);
}

#[test]
fn should_allow_asset_lock_funding_without_address_inputs() {
    let (_, mut st) = every_kind_and_generation()
        .into_iter()
        .find(|(_, st)| matches!(st, StateTransition::AddressFundingFromAssetLock(_)))
        .unwrap();
    let StateTransition::AddressFundingFromAssetLock(t) = &mut st else {
        panic!()
    };
    populate(t, vec![]);
    let full = decoded(&split(&st));
    assert_eq!(full.slots, [SlotDeclaration::AssetLockKey]);
    assert_eq!(full.transition, st);
}

#[test]
fn should_bind_counts_to_types_and_leave_signer_positions_in_the_witness() {
    let first = single(5);
    let mut second = first.clone();
    let StateTransition::AddressFundsTransfer(t) = &mut second else {
        panic!()
    };
    t.set_witnesses(vec![signers(false)]);
    let mut a = split(&first);
    let mut b = split(&second);
    assert_ne!(a.witness, b.witness);
    assert_ne!(a.id(), b.id());
    assert_eq!(decoded(&b).transition, second);
    assert_eq!(decoded(&a).signed_part, decoded(&b).signed_part);
    a.witness = None;
    b.witness = None;
    assert_eq!(decoded(&a).transition, decoded(&b).transition);
    assert_eq!(
        split_signed_part(&decoded(&a).transition, &TEST_PLATFORM_V8).unwrap(),
        decoded(&a).signed_part
    );
}

#[test]
fn should_reject_invalid_address_slot_kinds_and_counts() {
    for (i, (address, _)) in addresses().into_iter().enumerate() {
        let st = single(i);
        for kind in 0..=9 {
            if kind != (i as u8 + 3)
                && !(matches!(address, PlatformAddress::P2pqkh(_)) && matches!(kind, 5..=7))
            {
                assert_refused(&st, &[1, kind, 5], None);
            }
        }
        let StateTransition::AddressFundsTransfer(mut t) = st else {
            panic!()
        };
        for witnesses in [vec![], vec![signers(true), signers(false)]] {
            t.set_witnesses(witnesses);
            assert_write_error(RawStateTransition::split(
                &t.clone().into(),
                None,
                &TEST_PLATFORM_V8,
            ));
        }
    }
    let mut t = funds::fixture();
    populate(&mut t, vec![]);
    assert_write_error(RawStateTransition::split(
        &t.into(),
        None,
        &TEST_PLATFORM_V8,
    ));
}

#[test]
fn should_accept_tighter_multisig_bounds_and_reject_invalid_script_or_signature_shapes() {
    let st = single(1);
    let bytes = split(&st).witness.unwrap();
    let tighter = raw_with_declarations(&st, &[1, 4, 2], Some(bytes.clone()));
    assert_eq!(decoded(&tighter).transition, st);
    assert_eq!(
        decoded(&tighter).slots,
        [SlotDeclaration::Address(AddressSlot::P2sh { checks: 2 })]
    );
    for checks in [0, 1, 4, 17] {
        assert_refused(&st, &[1, 4, checks], Some(bytes.clone()));
    }
    for checks in [0, 17] {
        assert_refused(&st, &[1, 4, checks], None);
    }
    let count = 1 + script().len();
    for m in [0, 1, 3] {
        let mut wrong = bytes[..count].to_vec();
        wrong.push(m);
        for _ in 0..m {
            field(&mut wrong, 65, 1);
        }
        assert_refused(&st, &[1, 4, 3], Some(wrong));
    }
    for script in [vec![0], vec![1, 0xff]] {
        assert_refused(
            &st,
            &[1, 4, 3],
            Some([script, bytes[count..].to_vec()].concat()),
        );
    }
    for len in [0, 1, 64, 66] {
        let mut wrong = bytes[..=count].to_vec();
        field(&mut wrong, len, 0);
        field(&mut wrong, 65, 1);
        assert_refused(&st, &[1, 4, 3], Some(wrong));
    }
    let mut nonminimal = bytes;
    nonminimal.splice(count..=count, [251, 0, 2]);
    assert_refused(&st, &[1, 4, 3], Some(nonminimal));
}

#[test]
fn should_reject_invalid_p2pqsh_declarations_before_reading_entries() {
    let st = single(5);
    for declaration in [
        vec![1, 8, 0, 1, 5, 0],
        vec![1, 8, 1, 0],
        vec![1, 8, 2, 1, 5, 1],
        vec![1, 8, 1, 1, 0, 1],
        vec![1, 8, 1, 1, 12, 1],
        vec![1, 8, 1, 1, 255, 1],
        vec![1, 8, 2, 2, 5, 8, 0, 2],
        vec![1, 8, 2, 2, 5, 8, 1, 0],
        vec![1, 8, 1, 2, 5, 8, 1, 1],
        vec![1, 8, 1, 2, 5, 8, 1],
        vec![1, 8, 1, 1, 5, 1, 0],
        vec![1, 8, 1, 251, 0, 1, 5, 1],
        vec![1, 8, 1, 1, 5, 251, 0, 1],
        vec![1, 8, 1, 253, 255, 255, 255, 255, 255, 255, 255, 255],
    ] {
        assert_refused(&st, &declaration, None);
    }
    let mut version = TEST_PLATFORM_V8;
    version.system_limits.max_p2pqsh_keys = Some(3);
    let mut raw = split(&st);
    raw.witness = None;
    assert!(raw.decode(None, &version).is_err());
    assert_write_error(split_signed_part(&st, &version));
    // Nine SLH signers would exceed the legacy transition limit.
    let mut too_large = vec![1, 8, 9, 9];
    too_large.extend([8; 9]);
    too_large.push(9);
    assert_refused(&st, &too_large, None);
}

#[test]
fn should_require_exact_p2pqsh_entries_and_per_type_counts() {
    let st = single(5);
    let declaration = [1, 8, 2, 4, 11, 5, 8, 5, 1, 0, 1];
    let bytes = split(&st).witness.unwrap();
    for counts in [[1, 1, 0], [0, 1, 1], [2, 0, 0]] {
        let mut wrong = declaration;
        wrong[8..].copy_from_slice(&counts);
        assert!(raw_with_declarations(&st, &wrong, None)
            .decode(None, &TEST_PLATFORM_V8)
            .is_ok());
        assert_refused(&st, &wrong, Some(bytes.clone()));
    }
    let mut missing = vec![0];
    missing.extend([0x77; 32]);
    missing.extend_from_slice(&bytes[1 + 3 + 2001 + 3 + 3405..]);
    assert_refused(&st, &declaration, Some(missing));
    for i in [0, 3, 1 + 3 + 2001 + 2] {
        let mut wrong = bytes.clone();
        if i == 0 {
            wrong[i] = 2;
        } else {
            wrong[i] -= 1;
            wrong.remove(i + 1);
        }
        assert_refused(&st, &declaration, Some(wrong));
    }
    assert_refused(&st, &declaration, Some(bytes[..bytes.len() - 1].to_vec()));
    let mut trailing = bytes;
    trailing.push(0);
    assert_refused(&st, &declaration, Some(trailing));
}

#[test]
fn should_require_exact_key_and_signature_lengths_for_single_key_addresses() {
    for (i, kind, key_type) in [(0, 3, 0), (2, 5, 5), (3, 6, 8), (4, 7, 11)] {
        let st = single(i);
        let raw = split(&st);
        let mut declaration = vec![1, kind];
        if kind != 3 {
            declaration.push(key_type);
            for bad in [0, 6, 9, 10, 12, 255] {
                let mut invalid = vec![1, kind, bad];
                if kind == 7 {
                    field(&mut invalid, 2001, 0x71);
                }
                assert_refused(&st, &invalid, None);
            }
        }
        if kind == 7 {
            let mut short = declaration.clone();
            field(&mut short, 2000, 0x71);
            assert_refused(&st, &short, None);
            field(&mut declaration, 2001, 0x71);
        }
        let mut entry = raw.witness.unwrap();
        if kind == 5 {
            let mut short = entry.clone();
            short[2] -= 1;
            short.remove(3);
            assert_refused(&st, &declaration, Some(short));
        }
        let sig = match kind {
            3 => 0,
            5 => 3 + 1952 + 2,
            _ => 2,
        };
        entry[sig] -= 1;
        entry.pop();
        assert_refused(&st, &declaration, Some(entry));
    }
}

#[test]
fn should_reject_inconsistent_witnesses_on_write_and_allow_unsigned_templates() {
    for (address, mut witness) in addresses() {
        let mut st = funds::fixture();
        populate(&mut st, vec![(address, witness.clone())]);
        let len = split(&st.clone().into()).witness.unwrap().len() as u64;
        match &mut witness {
            AddressWitness::P2sh { signatures, .. } => signatures.clear(),
            AddressWitness::P2pkh { signature }
            | AddressWitness::P2pqkh { signature, .. }
            | AddressWitness::P2pqkhStoredKey { signature, .. } => {
                *signature = BinaryData::default()
            }
            AddressWitness::P2pqsh { keys, .. } => {
                for key in keys {
                    if let P2pqshKeyWitness::Signature { signature, .. } = key {
                        *signature = BinaryData::default();
                    }
                }
            }
        }
        populate(&mut st, vec![(address, witness)]);
        let st = st.into();
        let mut version = TEST_PLATFORM_V8;
        version.system_limits.max_witness_size = Some(len);
        assert!(split_signed_part(&st, &version).is_ok());
        version.system_limits.max_witness_size = Some(len - 1);
        assert_size(split_signed_part(&st, &version).unwrap_err(), len, len - 1);
        assert_write_error(RawStateTransition::split(&st, None, &TEST_PLATFORM_V8));
    }
    let mut st = funds::fixture();
    let address = PlatformAddress::P2pqkh([3; 32]);
    for witness in [
        signers(true),
        AddressWitness::P2pqkhStoredKey {
            key_type: KeyType::ECDSA_P384,
            signature: vec![1; 96].into(),
        },
        AddressWitness::P2pqkh {
            key_type: ML,
            public_key: vec![1; 1951].into(),
            signature: vec![1; 3309].into(),
            store_public_key: true,
        },
    ] {
        populate(&mut st, vec![(address, witness)]);
        assert_write_error(split_signed_part(&st.clone().into(), &TEST_PLATFORM_V8));
    }
}

#[test]
fn should_write_asymmetric_counts_in_ascending_key_type_order() {
    let mut st = funds::fixture();
    let mut witness = signers(true);
    let AddressWitness::P2pqsh { keys, threshold } = &mut witness else {
        panic!()
    };
    *threshold = 3;
    keys[3] = P2pqshKeyWitness::Signature {
        key_type: ML,
        public_key: vec![0x91; 1952].into(),
        signature: vec![0x92; 3309].into(),
    };
    populate(&mut st, vec![(PlatformAddress::P2pqsh([6; 32]), witness)]);
    let st = st.into();
    let raw = split(&st);
    // Types in order of first occurrence are 11, 5, 8. The counts are for 5, 8, 11.
    assert!(raw
        .transaction
        .ends_with(&[1, 8, 3, 4, 11, 5, 8, 5, 2, 0, 1]));
    assert_eq!(decoded(&raw).transition, st);
}

#[test]
fn should_bound_address_inputs_and_match_each_slot_to_its_own_input() {
    let mut st = funds::fixture();
    populate(&mut st, addresses());
    let st = st.into();
    let mut version = TEST_PLATFORM_V8;
    version.dpp.state_transitions.max_address_inputs = 5;
    assert_write_error(split_signed_part(&st, &version));
    let raw = split(&st);
    assert!(raw.decode(None, &version).is_err());
    let (mut declarations, witness) = vector(None);
    // These two declarations have valid independent shapes but are out of input order.
    declarations[1..4].copy_from_slice(&[4, 3, 3]);
    for entry in [None, Some(witness)] {
        assert_refused(&st, &declarations, entry);
    }
}

#[test]
fn should_refuse_oversized_stored_key_inputs_before_signing() {
    let mut st = funds::fixture();
    populate(
        &mut st,
        (0..9)
            .map(|i| {
                (
                    PlatformAddress::P2pqkh([i; 32]),
                    AddressWitness::P2pqkhStoredKey {
                        key_type: SLH,
                        signature: BinaryData::default(),
                    },
                )
            })
            .collect(),
    );
    let st = st.into();
    assert_size_error(split_signed_part(&st, &TEST_PLATFORM_V8));
}
