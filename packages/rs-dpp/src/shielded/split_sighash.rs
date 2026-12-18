//! The digest the signatures of a shielded bundle sign in the split form of a state transition.

use sha2::{Digest, Sha256};

/// Domain separator of the split-form bundle sighash. It differs from the legacy domain
/// `DashPlatformSighash`, so a digest of one form never equals a digest of the other.
const SPLIT_SIGHASH_DOMAIN: &[u8] = b"DashPlatformSplitSighashV0";

/// Domain separator of the digest the bundle of a group action signs in the split form.
const SPLIT_GROUP_SIGHASH_DOMAIN: &[u8] = b"DashPlatformSplitGroupSighashV0";

/// The digest that the spend authorization signatures and the binding signature of one
/// shielded bundle sign in the split form of a state transition:
///
/// `SHA-256("DashPlatformSplitSighashV0" || u8(bundle_index) || SHA-256(signed_part))`
///
/// `signed_part` is the transaction without its witness hash: both envelope tag bytes, the
/// body version, the content and every slot declaration, the SHA-256 hash of each bundle's
/// proof included (`split_signed_part`). `bundle_index` is the position of the bundle's slot
/// among the shielded bundle slots of the transaction, in the order the content lists the
/// bundles: 0 for the only bundle of a single-bundle kind; 0 for the token bundle and 1 for
/// the credit fee bundle of a kind that carries both.
///
/// Unlike the legacy [`compute_platform_sighash`](super::compute_platform_sighash) it takes
/// neither the Orchard bundle commitment nor per-kind extra data. Every input of the
/// commitment is in the signed part (the actions without their signatures, the anchor, the
/// value balance, and the flags, which follow from the kind and the slot), and so is every
/// transparent field the legacy extra data binds. Signing a digest of the signed part binds
/// all of them, and with them the kind, the declarations (the proof included) and the form.
/// The index keeps the two bundles of one transaction from signing the same digest, so their
/// signatures cannot be exchanged.
pub fn split_bundle_sighash(signed_part: &[u8], bundle_index: u8) -> [u8; 32] {
    let signed_part_hash = Sha256::digest(signed_part);
    let mut hasher = Sha256::new();
    hasher.update(SPLIT_SIGHASH_DOMAIN);
    hasher.update([bundle_index]);
    hasher.update(signed_part_hash);
    hasher.finalize().into()
}

/// The digest that the spend authorization signatures and the binding signature of the bundle
/// of a group action sign in the split form: a `MintToPool` or `BurnFromPool` token transition
/// of a batch that carries group information, for the proposer and every other signer alike.
///
/// `SHA-256("DashPlatformSplitGroupSighashV0" || bundle_commitment || action_id || proof_hash)`
///
/// `bundle_commitment` is the Orchard commitment of the bundle
/// ([`orchard_bundle_commitment`](super::orchard_bundle_commitment)): its actions without their
/// signatures, its flags, its value balance and its anchor. `action_id` is the id of the group
/// action, computed by the proposer from that commitment, and `proof_hash` is the SHA-256 hash
/// of the bundle's proof, the hash its slot declares.
///
/// Nothing in it differs between the signers of one action, so the proposer's bundle, proved
/// and signed once, verifies unchanged in the transaction of every other signer. The action id
/// commits to the proposer, the proposer's nonce, the token, the amount and the bundle, so the
/// bundle verifies for no other action; the proof hash keeps a signer from attaching another
/// proof to the proposer's signatures.
pub fn split_group_bundle_sighash(
    bundle_commitment: &[u8; 32],
    action_id: &[u8; 32],
    proof_hash: &[u8; 32],
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(SPLIT_GROUP_SIGHASH_DOMAIN);
    hasher.update(bundle_commitment);
    hasher.update(action_id);
    hasher.update(proof_hash);
    hasher.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shielded::compute_platform_sighash;

    /// The preimage spelled out byte by byte, independently of the implementation.
    fn expected(signed_part: &[u8], bundle_index: u8) -> [u8; 32] {
        let mut preimage = b"DashPlatformSplitSighashV0".to_vec();
        preimage.push(bundle_index);
        preimage.extend_from_slice(&Sha256::digest(signed_part));
        Sha256::digest(&preimage).into()
    }

    #[test]
    fn should_hash_the_domain_the_bundle_index_and_the_signed_part_hash() {
        let signed_part: Vec<u8> = (0..=255u8).cycle().take(1000).collect();
        for bundle_index in [0, 1, 2, 255] {
            assert_eq!(
                split_bundle_sighash(&signed_part, bundle_index),
                expected(&signed_part, bundle_index)
            );
        }
        assert_eq!(split_bundle_sighash(&[], 0), expected(&[], 0));
    }

    #[test]
    fn should_match_the_pinned_golden_vectors() {
        let cases: [(&[u8], u8, &str); 4] = [
            (
                b"",
                0,
                "dbc781b7591e49de9667cbda860992741fe5a5778777944e8c423337a5761278",
            ),
            (
                b"",
                1,
                "021824db21f0840f8b0473a2dc51ab8b0f79202cee24c2aa076a3c910584a47b",
            ),
            (
                &[0xff, 0x01, 0x00],
                0,
                "de71936aca6183a5e09298b7526a9f9da5c0c055aca3cf058bda8c97533d8751",
            ),
            (
                &[0xff, 0x01, 0x00],
                1,
                "56921fb9a14f3c313647f30e7a38a339ae5a634b3ceead1c8433dfbf57acd246",
            ),
        ];
        for (signed_part, bundle_index, sighash) in cases {
            assert_eq!(
                hex::encode(split_bundle_sighash(signed_part, bundle_index)),
                sighash,
                "{} / {bundle_index}",
                hex::encode(signed_part)
            );
        }
    }

    #[test]
    fn should_separate_the_bundle_indices_and_the_legacy_domain() {
        let signed_part = [0xff, 0x01, 0x00, 0x10, 0x00];
        let first = split_bundle_sighash(&signed_part, 0);
        assert_ne!(first, split_bundle_sighash(&signed_part, 1));
        // The legacy digest of the same 32 bytes and no extra data is another digest.
        let inner: [u8; 32] = Sha256::digest(signed_part).into();
        assert_ne!(first, compute_platform_sighash(&inner, &[]));
        assert_ne!(first, compute_platform_sighash(&inner, &[0]));
    }

    #[test]
    fn should_hash_the_group_domain_the_commitment_the_action_id_and_the_proof_hash() {
        let commitment = [0x11; 32];
        let action_id = [0x22; 32];
        let proof_hash = [0x33; 32];
        let mut preimage = b"DashPlatformSplitGroupSighashV0".to_vec();
        preimage.extend_from_slice(&commitment);
        preimage.extend_from_slice(&action_id);
        preimage.extend_from_slice(&proof_hash);
        let expected: [u8; 32] = Sha256::digest(&preimage).into();
        let sighash = split_group_bundle_sighash(&commitment, &action_id, &proof_hash);
        assert_eq!(sighash, expected);
        assert_eq!(
            hex::encode(sighash),
            "81f9cb7d9f46340b8258df87323edee38929d4e7150e1999b656b8fcc173b52c"
        );
    }

    #[test]
    fn should_change_the_group_sighash_with_every_input_byte() {
        let inputs = [[0x11u8; 32], [0x22; 32], [0x33; 32]];
        let digest =
            |inputs: &[[u8; 32]; 3]| split_group_bundle_sighash(&inputs[0], &inputs[1], &inputs[2]);
        let original = digest(&inputs);
        for input in 0..3 {
            for position in 0..32 {
                let mut changed = inputs;
                changed[input][position] ^= 0x01;
                assert_ne!(digest(&changed), original, "{input} at {position}");
            }
        }
        // The inputs are not interchangeable, and the domain separates it from the split
        // sighash of the same bytes.
        assert_ne!(digest(&[inputs[1], inputs[0], inputs[2]]), original);
        assert_ne!(digest(&[inputs[0], inputs[2], inputs[1]]), original);
        let concatenated: Vec<u8> = inputs.concat();
        assert_ne!(split_bundle_sighash(&concatenated, 0), original);
    }

    #[test]
    fn should_change_with_every_byte_of_the_signed_part() {
        let signed_part: Vec<u8> = (0..64u8).collect();
        let original = split_bundle_sighash(&signed_part, 0);
        for position in 0..signed_part.len() {
            for flip in [0x01, 0x80] {
                let mut changed = signed_part.clone();
                changed[position] ^= flip;
                assert_ne!(split_bundle_sighash(&changed, 0), original, "{position}");
            }
        }
        let mut longer = signed_part.clone();
        longer.push(0);
        assert_ne!(split_bundle_sighash(&longer, 0), original);
        assert_ne!(
            split_bundle_sighash(&signed_part[..signed_part.len() - 1], 0),
            original
        );
    }
}
