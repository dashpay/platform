//! Witness length accounting for version 0 split declarations.
use super::bundle::bundles;
use super::{AddressSlot, SlotDeclaration, SplitStateTransitionV0};
use crate::address_funds::{encoded_length_size, scheme_sizes, P2PQSH_HASH_SIZE};
use crate::identity::KeyType;
use crate::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use crate::util::witness_signature::{identity_entry_len, SignatureScheme};
use crate::version::PlatformVersion;
use crate::ProtocolError;

/// The length fixed by the transaction and whether one entry still needs state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeclaredWitnessBytes {
    /// All entries except the identity signature, with P2SH billed at the scheduled length.
    pub without_identity_key: u64,
    /// The signing key type must be resolved from state for this entry.
    pub has_identity_key_slot: bool,
}

fn inconsistent(reason: &str) -> ProtocolError {
    ProtocolError::CorruptedCodeExecution(reason.into())
}

fn add(left: u64, right: u64) -> Result<u64, ProtocolError> {
    left.checked_add(right)
        .ok_or(ProtocolError::Overflow("declared witness length overflow"))
}

/// A variable-length field includes the varint encoding of its length.
fn field(len: usize) -> Result<u64, ProtocolError> {
    add(encoded_length_size(len) as u64, len as u64)
}

impl DeclaredWitnessBytes {
    /// Complete the length with the resolved identity key type, required exactly
    /// when the transaction has an identity key slot.
    pub fn total(&self, signing_key_type: Option<KeyType>) -> Result<u64, ProtocolError> {
        match (self.has_identity_key_slot, signing_key_type) {
            (false, None) => Ok(self.without_identity_key),
            (true, Some(ty)) => {
                let len = identity_entry_len(ty)
                    .ok_or_else(|| inconsistent("identity key has no witness entry"))?;
                add(self.without_identity_key, field(len)?)
            }
            _ => Err(inconsistent(
                "signing key type does not match identity slot presence",
            )),
        }
    }
}

impl SplitStateTransitionV0 {
    /// Count only what the signed transaction declares, even after pruning the witness.
    pub fn declared_witness_bytes(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<DeclaredWitnessBytes, ProtocolError> {
        let mut declared = DeclaredWitnessBytes::default();
        let bundles = bundles(&self.transition);
        for slot in &self.slots {
            let length = match slot {
                SlotDeclaration::IdentityKey { .. } => {
                    if declared.has_identity_key_slot {
                        return Err(inconsistent("multiple identity key slots"));
                    }
                    declared.has_identity_key_slot = true;
                    continue;
                }
                SlotDeclaration::AssetLockKey | SlotDeclaration::Address(AddressSlot::P2pkh) => {
                    field(SignatureScheme::Secp256k1.signature_len())?
                }
                SlotDeclaration::ProofOfPossession { key_index } => {
                    let ty = self
                        .transition
                        .public_keys_in_creation()
                        .get(*key_index)
                        .ok_or_else(|| inconsistent("missing proof of possession key"))?
                        .key_type();
                    let scheme = SignatureScheme::for_key_type(ty)
                        .filter(|_| ty.is_unique_key_type())
                        .ok_or_else(|| inconsistent("key type has no proof of possession"))?;
                    field(scheme.signature_len())?
                }
                SlotDeclaration::Address(AddressSlot::P2sh { .. }) => {
                    platform_version
                        .fee_version
                        .archive
                        .p2sh_witness_entry_billable_bytes
                }
                SlotDeclaration::Address(AddressSlot::P2pqkh {
                    key_type,
                    public_key_to_store,
                }) => pq_entry(*key_type, public_key_to_store.is_none())?,
                SlotDeclaration::Address(AddressSlot::P2pqkhStoredKey { key_type }) => {
                    pq_entry(*key_type, false)?
                }
                SlotDeclaration::Address(AddressSlot::P2pqsh {
                    key_types,
                    signer_counts,
                    ..
                }) => {
                    // Signer positions are prunable. Only the count per type affects the length.
                    let mut remaining = signer_counts.clone();
                    let mut length = key_types.len() as u64; // One flag per key, including repeats.
                    for ty in key_types {
                        let count = remaining
                            .get_mut(ty)
                            .ok_or_else(|| inconsistent("missing signer count"))?;
                        let signed = pq_entry(*ty, true)?;
                        let entry = if *count == 0 {
                            P2PQSH_HASH_SIZE as u64
                        } else {
                            *count -= 1;
                            signed
                        };
                        length = add(length, entry)?;
                    }
                    if remaining.values().any(|&count| count != 0) {
                        return Err(inconsistent("more signers than keys in P2PQSH slot"));
                    }
                    length
                }
                SlotDeclaration::ShieldedBundle { bundle_index, .. } => {
                    let bundle = bundles
                        .get(*bundle_index)
                        .ok_or_else(|| inconsistent("missing shielded bundle"))?;
                    bundle.declared_entry_len() as u64
                }
            };
            declared.without_identity_key = add(declared.without_identity_key, length)?;
        }
        Ok(declared)
    }
}

fn pq_entry(ty: KeyType, carries_key: bool) -> Result<u64, ProtocolError> {
    let (pk, sig) = scheme_sizes(ty).ok_or_else(|| inconsistent("invalid address key type"))?;
    if carries_key {
        add(field(pk)?, field(sig)?)
    } else {
        field(sig)
    }
}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
mod tests {
    use super::*;
    use crate::address_funds::{AddressWitness, P2pqshKeyWitness, PlatformAddress};
    use crate::fee::archive_fee::{archive_fee, ArchiveBytes};
    use crate::state_transition::address_funds_transfer_transition::json_convertible_tests as funds;
    use crate::state_transition::batch_transition::batched_transition::{
        token_shield_transition::json_convertible_tests as shield, BatchedTransition,
        TokenTransition,
    };
    use crate::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
    use crate::state_transition::identity_create_from_addresses_transition::json_convertible_tests as from_addresses;
    use crate::state_transition::identity_create_from_shielded_pool_transition::json_convertible_tests as from_pool;
    use crate::state_transition::identity_create_transition::{
        json_convertible_tests as create, IdentityCreateTransition,
    };
    use crate::state_transition::identity_update_transition::{
        json_convertible_tests as update, IdentityUpdateTransition,
    };
    use crate::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Setters;
    use crate::state_transition::shielded_transfer_transition::{
        json_convertible_tests as transfer, ShieldedTransferTransition,
    };
    use crate::state_transition::split_form::bundle::bundles_mut;
    use crate::state_transition::split_form::{
        DecodedStateTransition, RawStateTransition, SplitStateTransition,
    };
    use crate::state_transition::token_shielded_transfer_with_shielded_fee_transition::{
        json_convertible_tests as double, TokenShieldedTransferWithShieldedFeeTransition,
    };
    use crate::state_transition::{StateTransition, StateTransitionWitnessSigned};
    use crate::version::mocks::v8_test::TEST_PLATFORM_V8;
    use dashcore::blockdata::script::ScriptBuf;
    use platform_value::Bytes32;
    use strum::IntoEnumIterator;

    const ML: KeyType = KeyType::ML_DSA_65;
    const SLH: KeyType = KeyType::SLH_DSA_SHA2_128S;

    fn decode(raw: &RawStateTransition, key: Option<KeyType>) -> SplitStateTransitionV0 {
        let DecodedStateTransition::Split(SplitStateTransition::V0(split)) =
            raw.decode(key, &TEST_PLATFORM_V8).unwrap()
        else {
            panic!("expected split form")
        };
        split
    }

    // Run the real codec in both directions. Pruning removes the proof, scripts,
    // signature bytes and signer positions but must leave the same bill.
    #[track_caller]
    fn lengths(st: StateTransition, key: Option<KeyType>) -> (u64, u64) {
        let mut raw = RawStateTransition::split(&st, key, &TEST_PLATFORM_V8).unwrap();
        let full = decode(&raw, key);
        let declared = full.declared_witness_bytes(&TEST_PLATFORM_V8).unwrap();
        assert_eq!(declared.has_identity_key_slot, key.is_some());
        let actual = raw.witness.take().unwrap().len() as u64;
        let pruned = decode(&raw, key);
        assert!(!pruned.witness_present);
        assert_eq!(
            pruned.declared_witness_bytes(&TEST_PLATFORM_V8).unwrap(),
            declared
        );
        (actual, declared.total(key).unwrap())
    }

    #[track_caller]
    fn assert_exact(st: StateTransition, key: Option<KeyType>) {
        let (actual, declared) = lengths(st, key);
        assert_eq!(actual, declared);
    }

    #[test]
    fn should_measure_identity_signatures_and_proofs_of_possession_for_every_signing_scheme() {
        let template: StateTransition = from_addresses::fixture().into();
        let proof_keys: Vec<_> = KeyType::iter()
            .filter(KeyType::is_unique_key_type)
            .enumerate()
            .map(|(i, ty)| {
                let mut key = template.public_keys_in_creation()[0].clone();
                let scheme = SignatureScheme::for_key_type(ty).unwrap();
                key.set_id(10 + i as u32);
                key.set_type(ty);
                key.set_data(vec![2; scheme.public_key_len()].into());
                key.set_signature(vec![3; scheme.signature_len()].into());
                key
            })
            .collect();
        assert_eq!(proof_keys.len(), 7);
        let mut creation = create::fixture();
        let IdentityCreateTransition::V0(inner) = &mut creation;
        inner.public_keys = proof_keys.clone();
        assert_exact(creation.into(), None);

        for (i, ty) in KeyType::iter()
            .filter(|ty| identity_entry_len(*ty).is_some())
            .enumerate()
        {
            let mut st = update::fixture();
            let IdentityUpdateTransition::V0(inner) = &mut st;
            inner.add_public_keys = proof_keys.iter().cycle().skip(i).take(3).cloned().collect();
            inner.signature = vec![4; identity_entry_len(ty).unwrap()].into();
            assert_exact(st.into(), Some(ty));
        }

        let mut st = from_addresses::fixture();
        st.set_inputs([(PlatformAddress::P2pkh([1; 20]), (1, 1_000_000))].into());
        st.set_witnesses(vec![AddressWitness::P2pkh {
            signature: vec![1; 65].into(),
        }]);
        assert_exact(st.into(), None);
    }

    #[test]
    fn should_only_pin_identity_entry_length_after_key_resolution() {
        let mut st: StateTransition = update::fixture().into();
        st.set_signature(vec![1; 7856].into());
        let raw = RawStateTransition::split(&st, None, &TEST_PLATFORM_V8).unwrap();
        let unresolved = decode(&raw, None);
        let declared = unresolved
            .declared_witness_bytes(&TEST_PLATFORM_V8)
            .unwrap();
        let real = Some(KeyType::ECDSA_SECP256K1);
        assert_eq!(declared.total(real).unwrap(), 66);
        assert_eq!(raw.witness.as_ref().unwrap().len(), 7859);
        assert!(raw.decode(real, &TEST_PLATFORM_V8).is_err());
        assert!(matches!(
            declared.total(None),
            Err(ProtocolError::CorruptedCodeExecution(_))
        ));
        assert!(matches!(
            declared.total(Some(KeyType::BIP13_SCRIPT_HASH)),
            Err(ProtocolError::CorruptedCodeExecution(_))
        ));
        assert!(matches!(
            DeclaredWitnessBytes::default().total(real),
            Err(ProtocolError::CorruptedCodeExecution(_))
        ));
        let huge = DeclaredWitnessBytes {
            without_identity_key: u64::MAX,
            ..declared
        };
        assert!(matches!(huge.total(real), Err(ProtocolError::Overflow(_))));
    }

    #[test]
    fn should_reject_inconsistent_slots() {
        let raw =
            RawStateTransition::split(&update::fixture().into(), None, &TEST_PLATFORM_V8).unwrap();
        let mut split = decode(&raw, None);
        for slot in [
            SlotDeclaration::IdentityKey { signing_key_id: 1 },
            SlotDeclaration::ProofOfPossession { key_index: 0 },
            SlotDeclaration::ShieldedBundle {
                bundle_index: 0,
                proof_hash: [0; 32],
            },
            SlotDeclaration::Address(AddressSlot::P2pqkhStoredKey {
                key_type: KeyType::BLS12_381,
            }),
        ] {
            split.slots.push(slot);
            assert!(matches!(
                split.declared_witness_bytes(&TEST_PLATFORM_V8),
                Err(ProtocolError::CorruptedCodeExecution(_))
            ));
            split.slots.pop();
        }
    }

    #[test]
    fn should_count_the_proof_length_prefix_across_the_u16_boundary() {
        for (n, base) in [(1, 2788), (27, 2788), (28, 2790)] {
            let mut st = transfer::fixture();
            let ShieldedTransferTransition::V0(inner) = &mut st;
            inner.actions.resize(n, inner.actions[0].clone());
            let mut version = TEST_PLATFORM_V8;
            version.system_limits.max_shielded_transition_actions = 28;
            version.system_limits.max_state_transition_size = 112_000;
            let mut transition = StateTransition::from(st);
            for bundle in bundles_mut(&mut transition) {
                *bundle.proof = vec![1; 2720 + 2272 * n];
            }
            let raw = RawStateTransition::split(&transition, None, &version).unwrap();
            let DecodedStateTransition::Split(SplitStateTransition::V0(split)) =
                raw.decode(None, &version).unwrap()
            else {
                panic!("expected split transition")
            };
            let expected = base + 2337 * n as u64;
            assert_eq!(raw.witness.unwrap().len() as u64, expected);
            assert_eq!(
                split
                    .declared_witness_bytes(&version)
                    .unwrap()
                    .without_identity_key,
                expected
            );
        }
    }

    #[test]
    fn should_measure_one_or_two_bundles_from_action_counts_even_after_pruning() {
        let batch = BatchTransition::V1(BatchTransitionV1 {
            transitions: vec![BatchedTransition::Token(TokenTransition::Shield(
                shield::fixture(),
            ))],
            signature_public_key_id: 7,
            signature: vec![1; 65].into(),
            ..Default::default()
        });
        // Distinct action counts catch using the first bundle for both indices.
        let mut pair = double::fixture();
        let TokenShieldedTransferWithShieldedFeeTransition::V0(inner) = &mut pair;
        let mut extra = inner.fee_actions[0].clone();
        extra.nullifier = [0x42; 32];
        inner.fee_actions.push(extra);
        for (mut st, key) in [
            (StateTransition::from(transfer::fixture()), None),
            (pair.into(), None),
            (from_pool::fixture().into(), None),
            (batch.into(), Some(KeyType::ECDSA_SECP256K1)),
        ] {
            for bundle in bundles_mut(&mut st) {
                *bundle.proof = vec![1; 2720 + 2272 * bundle.actions.len()];
            }
            assert_exact(st, key);
        }
    }

    fn address_transfer(inputs: Vec<(PlatformAddress, AddressWitness)>) -> StateTransition {
        let mut st = funds::fixture();
        st.set_inputs(
            inputs
                .iter()
                .map(|(addr, _)| (*addr, (1, 1_000_000)))
                .collect(),
        );
        st.set_witnesses(inputs.into_iter().map(|(_, witness)| witness).collect());
        st.into()
    }

    fn multisig(keys: &[(KeyType, bool)]) -> AddressWitness {
        AddressWitness::P2pqsh {
            threshold: keys.iter().filter(|(_, signs)| *signs).count() as u8,
            keys: keys
                .iter()
                .enumerate()
                .map(|(i, &(key_type, signs))| {
                    let (pk, sig) = scheme_sizes(key_type).unwrap();
                    if signs {
                        P2pqshKeyWitness::Signature {
                            key_type,
                            public_key: vec![i as u8; pk].into(),
                            signature: vec![1; sig].into(),
                        }
                    } else {
                        P2pqshKeyWitness::Hash {
                            key_type,
                            key_hash: Bytes32::new([i as u8; 32]),
                        }
                    }
                })
                .collect(),
        }
    }

    #[test]
    fn should_measure_p2pkh_and_all_pq_address_forms_together() {
        for key_type in [ML, SLH, KeyType::ML_DSA_65_ECDSA_P384] {
            let (pk, sig) = scheme_sizes(key_type).unwrap();
            let carried = |store_public_key| AddressWitness::P2pqkh {
                key_type,
                public_key: vec![1; pk].into(),
                signature: vec![2; sig].into(),
                store_public_key,
            };
            let st = address_transfer(vec![
                (
                    PlatformAddress::P2pkh([1; 20]),
                    AddressWitness::P2pkh {
                        signature: vec![1; 65].into(),
                    },
                ),
                (PlatformAddress::P2pqkh([2; 32]), carried(false)),
                (
                    PlatformAddress::P2pqkh([3; 32]),
                    AddressWitness::P2pqkhStoredKey {
                        key_type,
                        signature: vec![3; sig].into(),
                    },
                ),
                (PlatformAddress::P2pqkh([4; 32]), carried(true)),
                (
                    PlatformAddress::P2pqsh([5; 32]),
                    multisig(&[(key_type, true), (key_type, false)]),
                ),
            ]);
            assert_exact(st, None);
        }
    }

    #[test]
    fn should_count_one_flag_per_p2pqsh_key_including_repeated_types() {
        for n in 0..=3 {
            let keys = [
                (ML, n > 0),
                (ML, n > 1),
                (ML, n > 2),
                (SLH, false),
                (SLH, true),
            ];
            let st = address_transfer(vec![(PlatformAddress::P2pqsh([1; 32]), multisig(&keys))]);
            let expected = 5 + n * 5267 + 7892 + (4 - n) * 32;
            assert_eq!(lengths(st, None), (expected, expected));
        }
    }

    fn script(m: u8, n: u8, push: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0x50 + m];
        for i in 1..=n {
            bytes.extend(push);
            bytes.push(2);
            bytes.extend([i; 32]);
        }
        bytes.extend([0x50 + n, 0xae]);
        bytes
    }

    fn p2sh(m: u8, script: Vec<u8>, inputs: u8) -> StateTransition {
        let entry = AddressWitness::P2sh {
            signatures: vec![vec![1; 65].into(); m.into()],
            redeem_script: script.into(),
        };
        address_transfer(
            (0..inputs)
                .map(|i| (PlatformAddress::P2sh([i; 20]), entry.clone()))
                .collect(),
        )
    }

    #[test]
    fn should_bill_the_flat_p2sh_length_independently_of_threshold_and_script() {
        for (m, n) in [(1, 1), (2, 3), (16, 16)] {
            let (actual, declared) = lengths(p2sh(m, script(m, n, &[33]), 1), None);
            assert_eq!(declared, 1671);
            assert!(actual <= declared);
        }
    }

    #[test]
    fn should_cover_the_longest_multisig_push_accepted_by_the_script_parser() {
        // OP_PUSHDATA4 occupies five bytes. Minimal pushes use one.
        let longest = script(16, 16, &[0x4e, 33, 0, 0, 0]);
        let (script, expected) =
            if PlatformAddress::parse_multisig_script(&ScriptBuf::from_bytes(longest.clone()))
                .is_ok()
            {
                (longest, 1671)
            } else {
                (script(16, 16, &[33]), 1607)
            };
        let (actual, declared) = lengths(p2sh(16, script, 1), None);
        assert_eq!(actual, expected);
        assert!(actual <= declared);
    }

    #[test]
    fn should_price_the_declared_witness_bound_even_when_it_exceeds_the_sidecar() {
        let version = &TEST_PLATFORM_V8;
        let inputs = version.dpp.state_transitions.max_address_inputs;
        assert_eq!(inputs, 16);
        let (actual, declared) = lengths(p2sh(1, script(1, 1, &[33]), inputs as u8), None);
        assert_eq!(actual, 16 * 105);
        assert_eq!(declared, 16 * 1671);
        let pair_limit = version.system_limits.max_state_transition_size;
        let declared_witness_bytes = pair_limit + declared;
        assert_eq!(declared_witness_bytes, 92_271);
        let bytes = ArchiveBytes {
            tx_bytes: pair_limit,
            declared_witness_bytes,
        };
        assert_eq!(
            archive_fee(bytes, version).unwrap(),
            65_535 * 6750 + 92_271 * 844
        );
    }
}
