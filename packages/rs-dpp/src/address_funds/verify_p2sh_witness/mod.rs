use crate::address_funds::verify_p2sh_witness::v0::verify_p2sh_witness_v0;
use crate::address_funds::verify_p2sh_witness::v1::verify_p2sh_witness_v1;
use crate::address_funds::AddressWitnessVerificationOperations;
use crate::ProtocolError;
use platform_value::BinaryData;
use platform_version::version::PlatformVersion;

mod v0;
mod v1;

/// Verifies a P2SH witness against its address. Every generation checks that the redeem script
/// hashes to the address, reads it as a standard `OP_M <keys> OP_N OP_CHECKMULTISIG` script, and
/// walks its keys in order matching the signatures; they differ in which `signatures` they take.
///
/// # Parameters
///
/// - `script_hash`: the HASH160 of the redeem script, the address's payload.
/// - `signatures`: the witness's signature entries.
/// - `redeem_script`: the witness's redeem script.
/// - `signable_bytes`: the data that was signed, double-SHA256 hashed here.
/// - `platform_version`: selects the rule through
///   `dpp.state_transition_method_versions.verify_p2sh_witness`. 0 skips empty and `[0x00]`
///   entries and never reads an entry past the last key tried (protocol versions 1 to 15); 1
///   takes exactly `threshold` entries, each a 65-byte compact signature in its one form, so the
///   witness of a script whose keys are distinct has one encoding.
///
/// # Returns
///
/// The operations the verification performed when the witness verifies,
/// `Err(ProtocolError::AddressWitnessError)` or another witness error when it does not, and
/// `Err(ProtocolError::UnknownVersionMismatch)` for a version this build does not know.
pub(in crate::address_funds) fn verify_p2sh_witness(
    script_hash: &[u8; 20],
    signatures: &[BinaryData],
    redeem_script: &BinaryData,
    signable_bytes: &[u8],
    platform_version: &PlatformVersion,
) -> Result<AddressWitnessVerificationOperations, ProtocolError> {
    match platform_version
        .dpp
        .state_transition_method_versions
        .verify_p2sh_witness
    {
        0 => verify_p2sh_witness_v0(script_hash, signatures, redeem_script, signable_bytes),
        1 => verify_p2sh_witness_v1(script_hash, signatures, redeem_script, signable_bytes),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "verify_p2sh_witness".to_string(),
            known_versions: vec![0, 1],
            received: version,
        }),
    }
}
