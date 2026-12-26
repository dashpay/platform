//! Operations on the curve BLS12-381, on compressed points.
//!
//! Every point has to be on the curve, in its subgroup and not the point at infinity.

use crate::smart_contract::refusal::ContractRequestRefusal;
use blst::min_pk::{AggregatePublicKey, PublicKey, SecretKey, Signature};
use blst::{blst_fp12, BLST_ERROR};
use dashvm_abi::host::{Bls12381Operation, G1Point, G2Point, HostResponse};
use thiserror::Error;

/// The longest domain RFC 9380 hashes as it is.
const MAX_DOMAIN_BYTES: usize = 255;

/// The bytes are no point these operations take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("it is not a point of the subgroup, or the point at infinity")]
pub struct InvalidPoint;

impl From<BLST_ERROR> for InvalidPoint {
    fn from(_: BLST_ERROR) -> Self {
        Self
    }
}

/// Whether an operation can be priced and computed. It costs nothing to ask.
pub fn check(operation: &Bls12381Operation) -> Result<(), ContractRequestRefusal> {
    match operation {
        Bls12381Operation::HashToG2 { domain, .. } if domain.len() > MAX_DOMAIN_BYTES => {
            Err(ContractRequestRefusal::TooLong)
        }
        _ => Ok(()),
    }
}

/// Does what a contract asks for.
pub fn compute(operation: Bls12381Operation) -> Result<HostResponse, ContractRequestRefusal> {
    check(&operation)?;
    let refused = |_: InvalidPoint| ContractRequestRefusal::InvalidPoint;
    Ok(match operation {
        Bls12381Operation::SumG1 { points } => {
            HostResponse::Point(sum_g1(&points).map_err(refused)?.to_vec())
        }
        Bls12381Operation::HashToG2 { message, domain } => {
            HostResponse::Point(hash_to_g2(&message, &domain).map_err(refused)?.to_vec())
        }
        Bls12381Operation::CheckPairing { pairs } => {
            HostResponse::Flag(is_pairing_product_one(&pairs).map_err(refused)?)
        }
    })
}

/// The sum of points of G1, which can be the point at infinity. No points have no sum.
pub fn sum_g1(points: &[G1Point]) -> Result<G1Point, InvalidPoint> {
    let points = points
        .iter()
        .map(|point| PublicKey::key_validate(point))
        .collect::<Result<Vec<_>, _>>()?;
    let points: Vec<_> = points.iter().collect();
    let sum = AggregatePublicKey::aggregate(&points, false)?;
    Ok(sum.to_public_key().compress())
}

/// Hashes a message to G2 as the suite `BLS12381G2_XMD:SHA-256_SSWU_RO_` of RFC 9380 does.
pub fn hash_to_g2(message: &[u8], domain: &[u8]) -> Result<G2Point, InvalidPoint> {
    // The signature of a message is its hash multiplied by the key, which is one here.
    let mut one = [0; 32];
    one[31] = 1;
    let key = SecretKey::from_bytes(&one)?;
    Ok(key.sign(message, domain, &[]).compress())
}

/// Whether the product of the pairings of all pairs is one. The product of none is.
pub fn is_pairing_product_one(pairs: &[(G1Point, G2Point)]) -> Result<bool, InvalidPoint> {
    let mut product = blst_fp12::default();
    for (g1, g2) in pairs {
        let g1 = PublicKey::key_validate(g1)?;
        let g2 = Signature::sig_validate(g2, true)?;
        product *= blst_fp12::miller_loop((&g2).into(), (&g1).into());
    }
    Ok(product.final_exp() == blst_fp12::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOMAIN: &[u8] = b"BLS_SIG_BLS12381G2_XMD:SHA-256_SSWU_RO_POP_";

    fn key(seed: u8) -> SecretKey {
        SecretKey::key_gen(&[seed; 32], &[]).expect("expected a key")
    }

    fn negated(mut point: G1Point) -> G1Point {
        point[0] ^= 0x20;
        point
    }

    fn generator() -> G1Point {
        let mut one = [0; 32];
        one[31] = 1;
        let key = SecretKey::from_bytes(&one).expect("expected a key");
        key.sk_to_pk().compress()
    }

    #[test]
    fn should_check_an_aggregate_signature() {
        let keys = [key(1), key(2), key(3)];
        let signatures = keys.each_ref().map(|key| key.sign(b"block", DOMAIN, &[]));
        let signature = blst::min_pk::AggregateSignature::aggregate(&signatures.each_ref(), false)
            .expect("expected a signature")
            .to_signature()
            .compress();
        let public = keys.each_ref().map(|key| key.sk_to_pk().compress());
        let signer = sum_g1(&public).expect("expected a sum");
        let holds = |signer, message: &[u8]| {
            let message = hash_to_g2(message, DOMAIN).expect("expected a point");
            is_pairing_product_one(&[(negated(generator()), signature), (signer, message)])
        };
        assert_eq!(holds(signer, b"block"), Ok(true));
        assert_eq!(holds(signer, b"other"), Ok(false));
        assert_eq!(holds(public[0], b"block"), Ok(false));

        let without_the_last = sum_g1(&[signer, negated(public[2])]);
        assert_eq!(without_the_last, sum_g1(&public[..2]));
    }

    #[test]
    fn should_hash_as_rfc_9380_does() {
        let domain = b"QUUX-V01-CS02-with-BLS12381G2_XMD:SHA-256_SSWU_RO_";
        let point = hash_to_g2(b"abc", domain).expect("expected a point");
        assert_eq!(
            hex::encode(point),
            concat!(
                "939cddbccdc5e91b9623efd38c49f81a6f83f175e80b06fc374de9eb4b41dfe4",
                "ca3a230ed250fbe3a2acf73a41177fd8",
                "02c2d18e033b960562aae3cab37a27ce00d80ccd5ba4b7fe0e7a210245129dbe",
                "c7780ccc7954725f4168aff2787776e6"
            )
        );
    }

    #[test]
    fn should_refuse_what_is_no_point_of_the_subgroup() {
        let mut infinity = [0; 48];
        infinity[0] = 0xc0;
        let mut uncompressed = generator();
        uncompressed[0] &= 0x7f;
        // On the curve, but not in the subgroup.
        let mut outside = [0; 48];
        outside[0] = 0x80;
        outside[47] = 4;
        for point in [infinity, uncompressed, outside, [0xff; 48], [0; 48]] {
            assert_eq!(sum_g1(&[generator(), point]), Err(InvalidPoint));
        }
        assert_eq!(sum_g1(&[]), Err(InvalidPoint));

        let mut infinity = [0; 96];
        infinity[0] = 0xc0;
        // Nearly no point of the curve is in the subgroup.
        let outside = (1..=u8::MAX)
            .map(|x| {
                let mut point = [0; 96];
                point[0] = 0x80;
                point[95] = x;
                point
            })
            .find(|point| Signature::uncompress(point).is_ok())
            .expect("expected a point of the curve");
        for point in [infinity, outside, [0; 96], [0xff; 96]] {
            let pairs = [(generator(), point)];
            assert_eq!(is_pairing_product_one(&pairs), Err(InvalidPoint));
        }
        assert_eq!(is_pairing_product_one(&[]), Ok(true));
    }
}
