use crate::address_funds::{AddressWitnessVerificationOperations, PlatformAddress};
use crate::util::ecdsa;
use crate::ProtocolError;
use dashcore::blockdata::script::ScriptBuf;
use dashcore::hashes::sha256d;
use dashcore::{sign_message, PublicKey};
use platform_value::BinaryData;

/// Generation 0, protocol versions 1 to 15. The empty and `[0x00]` entries of `signatures` are
/// skipped, and the walk stops only when every entry has matched a key or every key has been
/// tried; the witness verifies when `threshold` entries matched. Once they have, an entry the
/// walk still reaches must parse as a signature but need not match, and an entry past the last
/// key tried is never read: when the last match is at the script's last key (a 1-of-1 spend), the
/// witness verifies whatever the number (up to `MAX_P2SH_SIGNATURES`) and size of the entries
/// after it.
pub(super) fn verify_p2sh_witness_v0(
    script_hash: &[u8; 20],
    signatures: &[BinaryData],
    redeem_script: &BinaryData,
    signable_bytes: &[u8],
) -> Result<AddressWitnessVerificationOperations, ProtocolError> {
    // First verify the redeem script hashes to the address
    let script = ScriptBuf::from_bytes(redeem_script.to_vec());
    let computed_hash = script.script_hash();
    if computed_hash.as_byte_array() != script_hash {
        return Err(ProtocolError::AddressWitnessError(format!(
            "Script hash {} does not match address hash {}",
            hex::encode(computed_hash.as_byte_array()),
            hex::encode(script_hash)
        )));
    }

    // Parse the redeem script to extract public keys and threshold
    // Expected format for multisig: OP_M <pubkey1> <pubkey2> ... <pubkeyN> OP_N OP_CHECKMULTISIG
    let (threshold, pubkeys) = PlatformAddress::parse_multisig_script(&script)?;

    // Filter out empty signatures (OP_0 placeholders for CHECKMULTISIG bug)
    let valid_signatures: Vec<_> = signatures
        .iter()
        .filter(|sig| !sig.is_empty() && sig.as_slice() != [0x00])
        .collect();

    if valid_signatures.len() < threshold {
        return Err(ProtocolError::AddressWitnessError(format!(
            "Not enough signatures: got {}, need {}",
            valid_signatures.len(),
            threshold
        )));
    }

    // Verify signatures against public keys
    // In standard multisig, signatures must match public keys in order
    let mut sig_idx = 0;
    let mut pubkey_idx = 0;
    let mut matched = 0;
    let mut signature_verifications: u16 = 0;

    let signable_bytes_hash = sha256d::Hash::hash(signable_bytes).to_byte_array();

    while sig_idx < valid_signatures.len() && pubkey_idx < pubkeys.len() {
        signature_verifications += 1;

        let sig = sign_message::from_slice(valid_signatures[sig_idx].as_slice())
            .and_then(|signature| signature.signature().map_err(Into::into))
            .map_err(|e| {
                ProtocolError::AddressWitnessError(format!("Invalid signature format: {}", e))
            })?;

        let pub_key = PublicKey::from_slice(&pubkeys[pubkey_idx]).map_err(|e| {
            ProtocolError::AddressWitnessError(format!("Invalid public key: {}", e))
        })?;

        if ecdsa::verify_digest(&pub_key.inner, &signable_bytes_hash, sig).is_ok() {
            matched += 1;
            sig_idx += 1;
        }
        pubkey_idx += 1;
    }

    if matched >= threshold {
        Ok(AddressWitnessVerificationOperations::for_p2sh_multisig(
            signature_verifications,
            signable_bytes.len(),
        ))
    } else {
        Err(ProtocolError::AddressWitnessError(format!(
            "Not enough valid signatures: verified {}, need {}",
            matched, threshold
        )))
    }
}
