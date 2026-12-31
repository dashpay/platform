use crate::address_funds::{AddressWitnessVerificationOperations, PlatformAddress};
use crate::util::witness_signature::{verify_secp256k1, Secp256k1Signer};
use crate::ProtocolError;
use dashcore::blockdata::script::ScriptBuf;
use dashcore::hashes::sha256d;
use dashcore::PublicKey;
use dashcore_crypto::ecdsa::ECDSA_REC_SIG_LEN;
use platform_value::BinaryData;

/// Generation 1, from protocol version 16: the witness of a script whose keys are distinct has
/// one encoding. Witnesses are not signed, so whatever the check leaves free anyone relaying a transition can rewrite, and
/// generation 0 leaves free entries it never reads (padding a 1-of-1 spend to the largest state
/// transition) and the header byte of each signature. So:
///
/// - `signatures` holds exactly `threshold` entries, in the order of the keys that made them.
///   No entry is a placeholder: `OP_CHECKMULTISIG` pops one extra stack item, but nothing here
///   runs a script, and a placeholder, even one leading one, is an entry a third party could
///   add or remove.
/// - Each entry is a 65-byte compact recoverable signature whose header names a compressed key
///   and the recovery id that recovers the script key it matches, and whose S is in the lower
///   half of the curve order: the one form the signer produces. `verify_secp256k1` recovers the
///   key and compares its serialization with the script's, so a header naming another recovery
///   id or an uncompressed key, or a high S, matches no key.
///
/// The redeem script needs nothing more: it must hash to the address, and
/// `parse_multisig_script` refuses any byte after `OP_CHECKMULTISIG`.
///
/// A script that names one key twice (`OP_2 <K1> <K2> <K1> OP_3 OP_CHECKMULTISIG`) is the bounded
/// exception: its witness still has a few orderings that verify (`[s1, s2]`, `[s1, s1]` and
/// `[s2, s1]` there), each exactly `threshold` 65-byte signatures in their one form, and the walk
/// tries at most the script's `N` keys. Such a script is only an address funded before protocol
/// version 16, since a P2SH address can no longer be credited, so no further rule is added for it.
///
/// A witness the signers make verifies here as in generation 0, with the same number of keys
/// tried, so the same operations: the key walk stops at the last signature's key.
pub(super) fn verify_p2sh_witness_v1(
    script_hash: &[u8; 20],
    signatures: &[BinaryData],
    redeem_script: &BinaryData,
    signable_bytes: &[u8],
) -> Result<AddressWitnessVerificationOperations, ProtocolError> {
    // The shape before any hashing: an entry of another size is refused for its length.
    if let Some((index, entry)) = signatures
        .iter()
        .enumerate()
        .find(|(_, entry)| entry.len() != ECDSA_REC_SIG_LEN)
    {
        return Err(ProtocolError::AddressWitnessError(format!(
            "P2SH signature {} is {} bytes, a P2SH signature is a {}-byte compact signature",
            index,
            entry.len(),
            ECDSA_REC_SIG_LEN
        )));
    }

    let script = ScriptBuf::from_bytes(redeem_script.to_vec());
    let computed_hash = script.script_hash();
    if computed_hash.as_byte_array() != script_hash {
        return Err(ProtocolError::AddressWitnessError(format!(
            "Script hash {} does not match address hash {}",
            hex::encode(computed_hash.as_byte_array()),
            hex::encode(script_hash)
        )));
    }

    let (threshold, pubkeys) = PlatformAddress::parse_multisig_script(&script)?;

    if signatures.len() < threshold {
        return Err(ProtocolError::AddressWitnessError(format!(
            "Not enough signatures: got {}, need {}",
            signatures.len(),
            threshold
        )));
    }
    if signatures.len() > threshold {
        return Err(ProtocolError::AddressWitnessError(format!(
            "Too many signatures: got {}, the script takes exactly {}",
            signatures.len(),
            threshold
        )));
    }

    let signable_bytes_hash = sha256d::Hash::hash(signable_bytes).to_byte_array();
    let mut keys = pubkeys.iter();
    let mut signature_verifications: u16 = 0;

    for (index, signature) in signatures.iter().enumerate() {
        // The keys after the previous signature's, in order, until one made this signature.
        loop {
            let Some(key) = keys.next() else {
                return Err(ProtocolError::AddressWitnessError(format!(
                    "P2SH signature {} was not made by any remaining key of the script, \
                     in the order of its keys",
                    index
                )));
            };
            signature_verifications += 1;
            // A key that is not a point stops the walk, as in generation 0.
            PublicKey::from_slice(key).map_err(|e| {
                ProtocolError::AddressWitnessError(format!("Invalid public key: {}", e))
            })?;
            if verify_secp256k1(
                &signable_bytes_hash,
                signature.as_slice(),
                Secp256k1Signer::PublicKey(key),
            )
            .is_ok()
            {
                break;
            }
        }
    }

    Ok(AddressWitnessVerificationOperations::for_p2sh_multisig(
        signature_verifications,
        signable_bytes.len(),
    ))
}

#[cfg(test)]
mod tests {
    use crate::address_funds::{
        AddressWitness, AddressWitnessVerificationOperations, PlatformAddress, MAX_P2SH_SIGNATURES,
    };
    use crate::tests::utils::{high_s_twin, uncompressed_header_twin};
    use crate::ProtocolError;
    use assert_matches::assert_matches;
    use dashcore::blockdata::opcodes::all::{OP_CHECKMULTISIG, OP_PUSHNUM_1};
    use dashcore::blockdata::script::ScriptBuf;
    use dashcore::signer::sign;
    use dashcore::{Network, PrivateKey, PublicKey};
    use platform_value::BinaryData;
    use platform_version::version::PlatformVersion;

    const SIGNABLE_BYTES: &[u8] =
        b"the signable bytes of a transition spending from a P2SH address";

    /// An `M`-of-`N` multisig address and the secrets of its keys, in script order.
    struct Multisig {
        address: PlatformAddress,
        redeem_script: Vec<u8>,
        secrets: Vec<[u8; 32]>,
    }

    impl Multisig {
        fn new(threshold: u8, key_count: u8) -> Self {
            let secrets: Vec<[u8; 32]> = (0..key_count).map(|i| [0x41 + i; 32]).collect();
            let redeem_script = Self::script(threshold, &secrets, &[]);
            let address = Self::address_of(&redeem_script);
            Self {
                address,
                redeem_script,
                secrets,
            }
        }

        /// `OP_M <keys> OP_N OP_CHECKMULTISIG`, then `trailing`.
        fn script(threshold: u8, secrets: &[[u8; 32]], trailing: &[u8]) -> Vec<u8> {
            let mut script = vec![OP_PUSHNUM_1.to_u8() + threshold - 1];
            for secret in secrets {
                let key = PrivateKey::from_byte_array(secret, Network::Testnet)
                    .expect("a valid secret")
                    .public_key()
                    .to_bytes();
                script.push(key.len() as u8);
                script.extend_from_slice(&key);
            }
            script.push(OP_PUSHNUM_1.to_u8() + secrets.len() as u8 - 1);
            script.push(OP_CHECKMULTISIG.to_u8());
            script.extend_from_slice(trailing);
            script
        }

        fn address_of(redeem_script: &[u8]) -> PlatformAddress {
            PlatformAddress::P2sh(
                *ScriptBuf::from_bytes(redeem_script.to_vec())
                    .script_hash()
                    .as_byte_array(),
            )
        }

        /// The signature the key at `index` of the script makes over `SIGNABLE_BYTES`: low S,
        /// and a header of `31 + recovery id`.
        fn signature(&self, index: usize) -> Vec<u8> {
            sign(SIGNABLE_BYTES, &self.secrets[index])
                .expect("signs")
                .to_vec()
        }

        fn signatures(&self, indexes: &[usize]) -> Vec<Vec<u8>> {
            indexes.iter().map(|index| self.signature(*index)).collect()
        }

        fn verify(
            &self,
            signatures: Vec<Vec<u8>>,
            platform_version: &PlatformVersion,
        ) -> Result<AddressWitnessVerificationOperations, ProtocolError> {
            self.address.verify_bytes_against_witness(
                &AddressWitness::P2sh {
                    signatures: signatures.into_iter().map(BinaryData::new).collect(),
                    redeem_script: BinaryData::new(self.redeem_script.clone()),
                },
                None,
                SIGNABLE_BYTES,
                platform_version,
            )
        }
    }

    fn protocol_version_15() -> &'static PlatformVersion {
        PlatformVersion::get(15).expect("expected protocol version 15")
    }

    fn assert_refused(result: Result<AddressWitnessVerificationOperations, ProtocolError>) {
        assert_matches!(result, Err(ProtocolError::AddressWitnessError(_)));
    }

    /// The witness of a 1-of-1 spend with 16 entries of 4 KB after its signature, the most a
    /// witness holds (`MAX_P2SH_SIGNATURES`): generation 0 never reads them, so it verifies,
    /// and a 65,535-byte transition executed for the fee of its size. Anyone relaying the
    /// transition can append them, as witnesses are not signed. Protocol version 16 refuses
    /// it; protocol version 15 keeps accepting it, for replay.
    #[test]
    fn should_refuse_unread_trailing_entries_from_protocol_version_16_and_accept_them_at_15() {
        let multisig = Multisig::new(1, 1);
        let mut padded = multisig.signatures(&[0]);
        padded.extend((1..MAX_P2SH_SIGNATURES).map(|i| vec![i as u8; 4096]));
        assert_eq!(padded.len(), MAX_P2SH_SIGNATURES);

        assert_refused(multisig.verify(padded.clone(), PlatformVersion::latest()));
        assert_eq!(
            multisig
                .verify(padded, protocol_version_15())
                .expect("protocol version 15 verifies the padded witness"),
            AddressWitnessVerificationOperations::for_p2sh_multisig(1, SIGNABLE_BYTES.len())
        );
    }

    /// More signatures than the threshold, valid or not: entries past the threshold are not
    /// needed, so anyone holding one more signature or none could add them.
    #[test]
    fn should_refuse_more_signatures_than_the_threshold() {
        let two_of_three = Multisig::new(2, 3);
        let all_three = two_of_three.signatures(&[0, 1, 2]);
        assert_refused(two_of_three.verify(all_three.clone(), PlatformVersion::latest()));
        assert!(two_of_three
            .verify(all_three, protocol_version_15())
            .is_ok());

        let one_of_one = Multisig::new(1, 1);
        let mut with_junk = one_of_one.signatures(&[0]);
        with_junk.push(vec![0x1f; 65]);
        assert_refused(one_of_one.verify(with_junk.clone(), PlatformVersion::latest()));
        assert!(one_of_one.verify(with_junk, protocol_version_15()).is_ok());

        let mut twice = one_of_one.signatures(&[0, 0]);
        assert_refused(one_of_one.verify(twice.clone(), PlatformVersion::latest()));
        twice.truncate(1);
        assert!(one_of_one.verify(twice, PlatformVersion::latest()).is_ok());
    }

    /// An entry of any other size than a 65-byte compact signature, a valid signature with a
    /// byte added or taken away included.
    #[test]
    fn should_refuse_an_entry_that_is_not_65_bytes() {
        let multisig = Multisig::new(1, 1);
        let signature = multisig.signature(0);
        let mut longer = signature.clone();
        longer.push(0);
        for entry in [
            signature[..64].to_vec(),
            signature[1..].to_vec(),
            longer,
            vec![0x30; 72],
            vec![0x07; 4096],
        ] {
            assert_refused(multisig.verify(vec![entry], PlatformVersion::latest()));
        }
    }

    /// No placeholder: neither the empty entry nor `[0x00]`, before, between or after the
    /// signatures. Generation 0 skips them wherever they are, so each is an entry anyone could
    /// add or take away; a leading one included, since nothing here runs `OP_CHECKMULTISIG`.
    #[test]
    fn should_refuse_every_placeholder_from_protocol_version_16_and_skip_them_at_15() {
        let multisig = Multisig::new(2, 3);
        let [first, second]: [Vec<u8>; 2] = multisig
            .signatures(&[0, 2])
            .try_into()
            .expect("two signatures");
        for placeholder in [vec![], vec![0x00]] {
            for signatures in [
                vec![placeholder.clone(), first.clone(), second.clone()],
                vec![first.clone(), placeholder.clone(), second.clone()],
                vec![first.clone(), second.clone(), placeholder.clone()],
                vec![
                    first.clone(),
                    second.clone(),
                    placeholder.clone(),
                    placeholder.clone(),
                ],
            ] {
                assert_refused(multisig.verify(signatures.clone(), PlatformVersion::latest()));
                assert!(multisig.verify(signatures, protocol_version_15()).is_ok());
            }
        }
    }

    /// A signature in another form than its signer makes, each of which verifies with the
    /// same key: generation 0 reads neither the header nor checks the recovery id, so a
    /// relayer could rewrite it. A high S is refused at every version.
    #[test]
    fn should_refuse_a_signature_in_another_form_than_its_signer_makes() {
        let multisig = Multisig::new(1, 1);
        let signature = multisig.signature(0);
        assert!((31..=34).contains(&signature[0]));

        let uncompressed_header = uncompressed_header_twin(&signature);
        let mut other_recovery_id = signature.clone();
        other_recovery_id[0] = 31 + ((signature[0] - 31) ^ 1);
        for twin in [uncompressed_header, other_recovery_id] {
            assert_refused(multisig.verify(vec![twin.clone()], PlatformVersion::latest()));
            assert!(multisig.verify(vec![twin], protocol_version_15()).is_ok());
        }

        let high_s = high_s_twin(&signature);
        assert_refused(multisig.verify(vec![high_s.clone()], PlatformVersion::latest()));
        assert_refused(multisig.verify(vec![high_s], protocol_version_15()));
    }

    /// Fewer signatures than the threshold, signatures out of their keys' order, and a
    /// signature of a key outside the script are refused, as at protocol version 15.
    #[test]
    fn should_refuse_missing_misordered_and_foreign_signatures() {
        let multisig = Multisig::new(2, 3);
        let foreign = Multisig::new(1, 1);
        let mut foreign_secret = foreign.secrets[0];
        foreign_secret[0] ^= 0xff;
        let foreign_signature = sign(SIGNABLE_BYTES, &foreign_secret)
            .expect("signs")
            .to_vec();
        for signatures in [
            multisig.signatures(&[0]),
            multisig.signatures(&[2, 0]),
            vec![multisig.signature(0), foreign_signature],
            vec![],
        ] {
            for platform_version in [PlatformVersion::latest(), protocol_version_15()] {
                assert_refused(multisig.verify(signatures.clone(), platform_version));
            }
        }
    }

    /// The witnesses the signers make: exactly the threshold signatures, in the order of their
    /// keys. They verify at both versions with the same operations, one ECDSA verification for
    /// each key tried up to the last signature's key.
    #[test]
    fn should_verify_the_witnesses_signers_make_with_the_operations_of_protocol_version_15() {
        let cases: [(u8, u8, &[usize], u16); 6] = [
            (1, 1, &[0], 1),
            (2, 3, &[0, 1], 2),
            (2, 3, &[0, 2], 3),
            (2, 3, &[1, 2], 3),
            (3, 3, &[0, 1, 2], 3),
            (1, 3, &[2], 3),
        ];
        for (threshold, key_count, signers, keys_tried) in cases {
            let multisig = Multisig::new(threshold, key_count);
            let signatures = multisig.signatures(signers);
            let expected = AddressWitnessVerificationOperations::for_p2sh_multisig(
                keys_tried,
                SIGNABLE_BYTES.len(),
            );
            for platform_version in [PlatformVersion::latest(), protocol_version_15()] {
                assert_eq!(
                    multisig
                        .verify(signatures.clone(), platform_version)
                        .expect("the signers' witness verifies"),
                    expected,
                    "{threshold}-of-{key_count} signed by {signers:?} at protocol version {}",
                    platform_version.protocol_version
                );
            }
        }
    }

    /// The redeem script is strict at every version: it hashes to the address, so every byte
    /// is committed, and `parse_multisig_script` refuses anything after `OP_CHECKMULTISIG`.
    #[test]
    fn should_refuse_a_redeem_script_with_bytes_after_op_checkmultisig() {
        let mut multisig = Multisig::new(1, 1);
        multisig.redeem_script = Multisig::script(1, &multisig.secrets, &[0x00]);
        multisig.address = Multisig::address_of(&multisig.redeem_script);
        let signatures = multisig.signatures(&[0]);
        for platform_version in [PlatformVersion::latest(), protocol_version_15()] {
            assert_refused(multisig.verify(signatures.clone(), platform_version));
        }
    }

    /// A generation this build does not know is an error of its own, which callers pass on
    /// rather than read as a witness that does not verify.
    #[test]
    fn should_refuse_an_unknown_generation_as_a_version_mismatch() {
        let multisig = Multisig::new(1, 1);
        let mut platform_version = PlatformVersion::latest().clone();
        platform_version
            .dpp
            .state_transition_method_versions
            .verify_p2sh_witness = 2;
        assert_matches!(
            multisig.verify(multisig.signatures(&[0]), &platform_version),
            Err(ProtocolError::UnknownVersionMismatch { received: 2, .. })
        );
    }

    /// A script key the walk reaches must be a point: a 1-of-2 script whose first key is a
    /// 33-byte push that is not a compressed secp256k1 point is refused, at both versions,
    /// although its second key made the signature. The walk tries the keys in order and stops
    /// at the first that does not parse.
    #[test]
    fn should_refuse_a_script_key_that_is_not_a_point_before_the_signing_key_at_15_and_16() {
        let signing_secret = [0x71; 32];
        let signing_key = PrivateKey::from_byte_array(&signing_secret, Network::Testnet)
            .expect("a valid secret")
            .public_key()
            .to_bytes();
        // Prefix 0x05 names no point encoding, so this push cannot parse as a key.
        let malformed_key = [0x05; 33];
        assert!(PublicKey::from_slice(&malformed_key).is_err());

        let mut redeem_script = vec![OP_PUSHNUM_1.to_u8()];
        for key in [malformed_key.as_slice(), signing_key.as_slice()] {
            redeem_script.push(key.len() as u8);
            redeem_script.extend_from_slice(key);
        }
        redeem_script.push(OP_PUSHNUM_1.to_u8() + 1);
        redeem_script.push(OP_CHECKMULTISIG.to_u8());
        let multisig = Multisig {
            address: Multisig::address_of(&redeem_script),
            redeem_script,
            // No secret makes the malformed key, and only the second key signs.
            secrets: vec![[0; 32], signing_secret],
        };

        for platform_version in [protocol_version_15(), PlatformVersion::latest()] {
            assert_matches!(
                multisig.verify(multisig.signatures(&[1]), platform_version),
                Err(ProtocolError::AddressWitnessError(message))
                    if message.starts_with("Invalid public key")
            );
        }
    }

    /// A legacy script naming one key twice, `OP_2 <K1> <K2> <K1> OP_3 OP_CHECKMULTISIG`, is the
    /// bounded exception to one encoding: `[s1, s2]`, `[s1, s1]` and `[s2, s1]` all verify, each
    /// exactly the threshold of 65-byte signatures in their one form, and the walk tries at most
    /// the script's three keys. Padding, a third signature and a second `s2` are still refused.
    /// No rule is added for such a script: it is only an address funded before protocol
    /// version 16, which credits no P2SH address.
    #[test]
    fn should_accept_the_orderings_a_script_naming_one_key_twice_allows_and_nothing_more() {
        let [first, second] = [[0x61; 32], [0x62; 32]];
        let secrets = vec![first, second, first];
        let redeem_script = Multisig::script(2, &secrets, &[]);
        let multisig = Multisig {
            address: Multisig::address_of(&redeem_script),
            redeem_script,
            secrets,
        };
        // Index 0 and index 2 are the same key, so their signatures are the same bytes.
        assert_eq!(multisig.signature(0), multisig.signature(2));
        for (signers, keys_tried) in [(&[0, 1], 2), (&[0, 0], 3), (&[1, 0], 3)] {
            assert_eq!(
                multisig
                    .verify(multisig.signatures(signers), PlatformVersion::latest())
                    .expect("the ordering verifies"),
                AddressWitnessVerificationOperations::for_p2sh_multisig(
                    keys_tried,
                    SIGNABLE_BYTES.len()
                ),
                "signed by {signers:?}"
            );
        }
        for signatures in [
            multisig.signatures(&[1, 1]),
            multisig.signatures(&[0, 1, 0]),
            vec![
                multisig.signature(0),
                multisig.signature(1),
                vec![0x07; 4096],
            ],
            vec![vec![], multisig.signature(0), multisig.signature(1)],
        ] {
            assert_refused(multisig.verify(signatures, PlatformVersion::latest()));
        }
    }
}
