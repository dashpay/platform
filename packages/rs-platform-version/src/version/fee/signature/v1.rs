use crate::version::fee::signature::FeeSignatureVersion;

pub const FEE_SIGNATURE_VERSION1: FeeSignatureVersion = FeeSignatureVersion {
    verify_signature_ecdsa_secp256k1: 15_000,
    verify_signature_bls12_381: 300_000,
    verify_signature_ecdsa_hash160: 15_500,
    verify_signature_bip13_script_hash: 300_000,
    verify_signature_eddsa25519_hash160: 3_500,
    // Reading the 1,952 byte key and verifying takes about 6.5 times the processor time of an
    // ECDSA_SECP256K1 check (90 against 14 microseconds on the machine that measured both),
    // rounded up. Unread before protocol version 16, where no ML_DSA_65 key exists.
    verify_signature_ml_dsa_65: 100_000,
    // Nearly all of a check is SHA-256, so its cost follows the processor: with SHA-256
    // instructions it takes about 4.7 times the processor time of an ECDSA_SECP256K1 check (66
    // against 14 microseconds on the machine that measured both), and with those instructions
    // left unused about 18 times (255 microseconds, same machine). The fee is the first figure,
    // rounded up: processors with the instructions are the common case (AMD since 2017, Intel
    // servers since 2021, 64-bit ARM servers), and a validator on an older one does more work
    // for the fee than it is paid for. Unread before protocol version 16, where no
    // SLH_DSA_SHA2_128S key exists.
    verify_signature_slh_dsa_sha2_128s: 75_000,
    // The ML_DSA_65 check plus one SHA-256 over the 1,952 byte key the signature carries, which
    // adds about 3.5% to it (4.4 against 125 microseconds on the machine that measured both),
    // rounded up. Unread before protocol version 16, where no ML_DSA_65_HASH256 key exists.
    verify_signature_ml_dsa_65_hash256: 105_000,
    // Reading the compressed point and verifying takes about 25 times the processor time of an
    // ECDSA_SECP256K1 check (390 against 16 microseconds on the machine that measured both),
    // and four times that of an ML_DSA_65 check (97 microseconds, same machine): the curve is
    // half as large again as secp256k1, and no implementation of it is tuned as that curve's
    // is. The fee is that time at the rate the entries above are priced at, rounded up. Unread
    // before protocol version 16, where no ECDSA_P384 key exists.
    verify_signature_ecdsa_p384: 400_000,
    // Both halves of the composite: an ML_DSA_65 check and an ECDSA_P384 check over the same
    // message representative, which costs one SHA-512 more. A check took 437 microseconds, an
    // ML_DSA_65 check alone 90 and an ECDSA_P384 check alone 381 (same machine, same message).
    // The fee is the sum of the two entries above, which is that time at the rate they are
    // priced at, rounded up. Unread before protocol version 16, where no ML_DSA_65_ECDSA_P384
    // key exists.
    verify_signature_ml_dsa_65_ecdsa_p384: 500_000,
    // Reading the 1,312 byte key and verifying takes about 0.58 times the processor time of an
    // ML_DSA_65 check (63 against 109 microseconds on the machine that measured both, same
    // message): the matrix a key expands into has 16 polynomials where that of ML-DSA-65 has
    // 30. The fee is that share of the ML_DSA_65 entry, rounded up. Unread before protocol
    // version 16, where no ML_DSA_44 key exists.
    verify_signature_ml_dsa_44: 60_000,
    // The ML_DSA_65_ECDSA_P384 check plus one SHA-256 over the 2,001 byte key the signature
    // carries, which adds about 0.8% to it (3.5 against 440 microseconds on the machine that
    // measured both), 4,000 credits at the rate that check is priced at, rounded up to the next
    // 5,000 as the ML_DSA_65_HASH256 entry is. Unread before protocol version 16, where no
    // ML_DSA_65_ECDSA_P384_HASH256 key exists.
    verify_signature_ml_dsa_65_ecdsa_p384_hash256: 505_000,
};
