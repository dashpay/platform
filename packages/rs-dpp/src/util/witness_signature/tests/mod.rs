mod classical;
mod post_quantum;

use super::{identity_entry_len, SignatureScheme};
use crate::identity::KeyType::{self, *};

#[test]
fn should_size_identity_entries_and_full_keys_independently() {
    let supported = [
        (ECDSA_SECP256K1, 33, 65, 65),
        (ECDSA_HASH160, 33, 65, 65),
        (BLS12_381, 48, 96, 96),
        (ECDSA_P384, 49, 96, 96),
        (ML_DSA_44, 1312, 2420, 2420),
        (ML_DSA_65, 1952, 3309, 3309),
        (ML_DSA_65_HASH256, 1952, 3309, 5261),
        (ML_DSA_65_ECDSA_P384, 2001, 3405, 3405),
        (ML_DSA_65_ECDSA_P384_HASH256, 2001, 3405, 5406),
        (SLH_DSA_SHA2_128S, 32, 7856, 7856),
    ];
    for ty in KeyType::all_key_types() {
        if let Some(&(_, pk, sig, entry)) = supported.iter().find(|row| row.0 == ty) {
            let scheme = SignatureScheme::for_key_type(ty).expect("signing scheme");
            assert_eq!(scheme.public_key_len(), pk, "{ty:?}");
            assert_eq!(scheme.signature_len(), sig, "{ty:?}");
            assert_eq!(identity_entry_len(ty), Some(entry), "{ty:?}");
        } else {
            assert_eq!(SignatureScheme::for_key_type(ty), None, "{ty:?}");
            assert_eq!(identity_entry_len(ty), None, "{ty:?}");
        }
    }
}

fn wrong_lengths(bytes: &[u8]) -> [Vec<u8>; 2] {
    [bytes[..bytes.len() - 1].to_vec(), [bytes, &[0]].concat()]
}
