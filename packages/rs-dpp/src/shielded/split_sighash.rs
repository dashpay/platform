//! The digest the signatures of a shielded bundle sign in the split form of a state transition.

use sha2::{Digest, Sha256};

/// Domain separator of the split-form bundle sighash. It differs from the legacy domain
/// `DashPlatformSighash`, so a digest of one form never equals a digest of the other.
const SPLIT_SIGHASH_DOMAIN: &[u8] = b"DashPlatformSplitSighash";

/// The digest that the spend authorization signatures and the binding signature of one
/// shielded bundle sign in the split form of a state transition:
///
/// `SHA-256("DashPlatformSplitSighash" || u8(bundle_index) || SHA-256(signed_part))`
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shielded::compute_platform_sighash;

    /// The preimage spelled out byte by byte, independently of the implementation.
    fn expected(signed_part: &[u8], bundle_index: u8) -> [u8; 32] {
        let mut preimage = b"DashPlatformSplitSighash".to_vec();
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
                "12950bfa2dcfcc9810b647a4b320493ea781c2afb6e0ad19858670ffb0c31f4e",
            ),
            (
                b"",
                1,
                "2341b18d05c1e96672388d04a2db05f17493c693c9ec26c559a092190c64fb39",
            ),
            (
                &[0xff, 0x01, 0x00],
                0,
                "6fa88d3b3ef8d1b3618120174d83d4b4e0e7c3d93c732d43d6a3905ef492c81e",
            ),
            (
                &[0xff, 0x01, 0x00],
                1,
                "0abd80d65ba6e32109404ea83b7b0824aebe3d5f3480b977392d62299f97a12a",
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
