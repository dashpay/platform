//! Canonicalize public signature bytes before checking them against the slot's key.

use super::invalid_signature;
use crate::identity::KeyType;
use crate::util::ml_dsa_65;
use crate::util::ml_dsa_65_ecdsa_p384;
use crate::ProtocolError;
use dashcore_crypto::ecdsa::ECDSA_REC_SIG_LEN;

// Group orders (SEC 2, secp256k1 and secp384r1), big endian.
const SECP256K1_ORDER: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfe,
    0xba, 0xae, 0xdc, 0xe6, 0xaf, 0x48, 0xa0, 0x3b, 0xbf, 0xd2, 0x5e, 0x8c, 0xd0, 0x36, 0x41, 0x41,
];
const P384_ORDER: [u8; 48] = [
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xc7, 0x63, 0x4d, 0x81, 0xf4, 0x37, 0x2d, 0xdf,
    0x58, 0x1a, 0x0d, 0xb2, 0x48, 0xb0, 0xa7, 0x7a, 0xec, 0xec, 0x19, 0x6a, 0xcc, 0xc5, 0x29, 0x73,
];

/// Replace s by min(s, n - s) and report whether the nonce point was negated.
/// Only public scalars are compared. The slot verifier checks r and the signature.
fn lower_s<const N: usize>(rs: &mut [u8], order: [u8; N]) -> Result<bool, ProtocolError> {
    let (_, s) = rs.split_at_mut_checked(N).ok_or_else(invalid_signature)?;
    if s.len() != N || s.iter().all(|&b| b == 0) || &*s >= order.as_slice() {
        return Err(invalid_signature());
    }
    let mut negated = order;
    let mut borrow = 0i16;
    for (digit, &byte) in negated.iter_mut().zip(s.iter()).rev() {
        let difference = i16::from(*digit) - i16::from(byte) - borrow;
        *digit = difference.rem_euclid(256) as u8;
        borrow = i16::from(difference < 0);
    }
    let high = negated.as_slice() < &*s;
    if high {
        s.copy_from_slice(&negated);
    }
    Ok(high)
}

pub(super) fn secp256k1(sig: &mut [u8], compressed: bool) -> Result<(), ProtocolError> {
    if sig.len() != ECDSA_REC_SIG_LEN {
        return Err(invalid_signature());
    }
    let (header, rs) = sig.split_first_mut().ok_or_else(invalid_signature)?;
    let mut recid = match *header {
        27..=30 => *header - 27,
        31..=34 => *header - 31,
        _ => return Err(invalid_signature()),
    };
    if lower_s(rs, SECP256K1_ORDER)? {
        // R and -R have the same x coordinate but opposite y parity.
        recid ^= 1;
    }
    *header = (if compressed { 31 } else { 27 }) + recid;
    Ok(())
}

pub(super) fn p384(ty: KeyType, sig: &mut [u8]) -> Result<(), ProtocolError> {
    let rs = match ty {
        KeyType::ECDSA_P384 => sig,
        KeyType::ML_DSA_65_ECDSA_P384 => sig
            .get_mut(ml_dsa_65::SIGNATURE_SIZE..)
            .ok_or_else(invalid_signature)?,
        // The public key stands in front of the composite signature.
        KeyType::ML_DSA_65_ECDSA_P384_HASH256 => sig
            .get_mut(ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE + ml_dsa_65::SIGNATURE_SIZE..)
            .ok_or_else(invalid_signature)?,
        _ => return Ok(()),
    };
    lower_s(rs, P384_ORDER)?;
    Ok(())
}
