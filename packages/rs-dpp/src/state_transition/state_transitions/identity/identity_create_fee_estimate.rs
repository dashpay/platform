//! The model a client estimates the fee of an identity create by, before it funds one: an
//! upper bound on what Drive takes, for sizing an asset lock or picking the input that pays.
//!
//! This is not consensus. Drive meters an identity create's fee from the operations it runs
//! (`FeeResult`), which depend on the state the transition meets; nothing here is read by
//! validation or execution. A client needs a number before it funds anything, though, and the
//! processing floor (`StateTransitionEstimatedFeeValidation::calculate_min_required_fee`) is
//! far below the metered fee once keys are large: four `ML_DSA_65` keys store some 10 KB.
//!
//! The model counts the bytes the create stores and prices them with the version's storage
//! schedule (`fee_version.storage`):
//!
//! - the identity itself, besides its keys (its balance, revision, nonce and the trees under
//!   it): [`IDENTITY_STORAGE_BYTES`];
//! - for an asset-lock create, the asset lock's outpoint, marked used:
//!   [`ASSET_LOCK_OUTPOINT_STORAGE_BYTES`];
//! - each key: its serialized form, which is the item Drive stores, and the references and
//!   trees it is reachable through ([`KEY_STORAGE_OVERHEAD_BYTES`]), and for a key bound to a
//!   contract the contract's key trees as well
//!   ([`CONTRACT_BOUND_KEY_STORAGE_OVERHEAD_BYTES`]);
//! - for an address-funded create with an output, the output address's balance entry
//!   ([`NEW_ADDRESS_STORAGE_BYTES`]).
//!
//! Each stored byte is charged `storage_disk_usage_credit_per_byte`, and processing is bounded
//! by [`PROCESSING_CHARGES_PER_STORED_BYTE`] times `storage_processing_credit_per_byte` per
//! stored byte, with the verification of each key's proof of possession on top
//! (`KeyType::proof_of_possession_verify_cost`, what execution charges for it). The user fee
//! increase the create is submitted with raises the processing component by that many percent,
//! as Drive raises it (`FeeResult::apply_user_fee_increase`), and never the storage component.
//! The sum is raised by [`ESTIMATE_MARGIN_PERCENT`], for the state a create meets on a live
//! network (a deeper tree costs more to hash than a fresh test chain) and the few percent a
//! retry adds to the fee increase.
//!
//! The byte counts are this model's own: they describe Drive's layout, which no version table
//! holds, measured at protocol version 16 by the identity create calibration tests in
//! drive-abci (`identity_create` and `identity_create_from_addresses`), which check the
//! estimate against the fee Drive takes for the key sets a wallet registers. A change to
//! Drive's layout that the estimate no longer covers fails those tests. The epoch fee
//! multiplier is taken at its default.

use crate::fee::archive_fee::{archive_fee, ArchiveBytes};
use crate::fee::Credits;
use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use crate::identity::IdentityPublicKey;
use crate::prelude::UserFeeIncrease;
use crate::serialization::PlatformSerializable;
use crate::util::witness_signature::SignatureScheme;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

/// Bytes an identity create stores for the identity itself, besides its keys. Measured: 1,826
/// at protocol version 16.
pub(crate) const IDENTITY_STORAGE_BYTES: u64 = 1_856;

/// Bytes an asset-lock identity create stores to mark its asset lock's outpoint used.
/// Measured: 215 at protocol version 16.
pub(crate) const ASSET_LOCK_OUTPOINT_STORAGE_BYTES: u64 = 224;

/// Bytes a key stores besides its serialized form: the references and trees it is reachable
/// through (by purpose and security level, by its hash). Measured: 497 for a secp256k1 key,
/// 500 for an `ML_DSA_65` key, at protocol version 16.
pub(crate) const KEY_STORAGE_OVERHEAD_BYTES: u64 = 512;

/// Bytes a key bound to a contract stores besides those of an unbound key: the contract's key
/// trees. Measured: 462 for a key bound to DashPay's `contactRequest` documents, at protocol
/// versions 15 and 16.
pub(crate) const CONTRACT_BOUND_KEY_STORAGE_OVERHEAD_BYTES: u64 = 512;

/// Bytes an output to an address that holds nothing yet stores. Measured: 249 for a P2PQKH
/// address at protocol version 16.
pub(crate) const NEW_ADDRESS_STORAGE_BYTES: u64 = 256;

/// How many times `storage_processing_credit_per_byte` the processing of a stored byte is
/// bounded by: writing it, and hashing and loading what it is written under. Measured: under
/// 1.7 at protocol versions 15 and 16, signature verification excluded.
pub(crate) const PROCESSING_CHARGES_PER_STORED_BYTE: u64 = 2;

/// The margin, in percent, the estimate adds to the fee the model counts.
pub(crate) const ESTIMATE_MARGIN_PERCENT: u64 = 10;

/// The bytes an identity create's transaction carries for `key`: the key and, if required, its
/// length-prefixed proof of possession.
pub(crate) fn key_transaction_bytes(key: &IdentityPublicKey) -> Result<u64, ProtocolError> {
    let serialized = key.serialize_to_bytes()?.len() as u64;
    // Identity creation signs unique keys only. Historical verification
    // charges also cover some hash keys that carry no signature.
    if !key.key_type().is_unique_key_type() {
        return Ok(serialized);
    }
    let scheme = SignatureScheme::for_key_type(key.key_type()).ok_or_else(|| {
        ProtocolError::Generic(format!(
            "No proof-of-possession signature scheme for {:?}",
            key.key_type()
        ))
    })?;
    Ok(serialized.saturating_add(scheme.signature_len() as u64 + 3))
}

/// The fee the model counts for an identity create that stores `fixed_bytes` besides `keys`
/// and processes `fixed_processing` credits besides theirs, submitted with
/// `user_fee_increase`, raised by [`ESTIMATE_MARGIN_PERCENT`].
pub(crate) fn estimated_identity_create_fee<'a>(
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
    fixed_bytes: u64,
    mut tx_bytes: u64,
    fixed_processing: Credits,
    user_fee_increase: UserFeeIncrease,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    let mut stored_bytes = IDENTITY_STORAGE_BYTES.saturating_add(fixed_bytes);
    let mut verification: Credits = 0;
    for key in keys {
        let serialized = key.serialize_to_bytes()?.len() as u64;
        stored_bytes = stored_bytes
            .saturating_add(serialized)
            .saturating_add(KEY_STORAGE_OVERHEAD_BYTES);
        if key.contract_bounds().is_some() {
            stored_bytes = stored_bytes.saturating_add(CONTRACT_BOUND_KEY_STORAGE_OVERHEAD_BYTES);
        }
        let cost = key
            .key_type()
            .proof_of_possession_verify_cost(platform_version)?;
        verification = verification.saturating_add(cost);
        tx_bytes = tx_bytes.saturating_add(key_transaction_bytes(key)?);
    }
    let storage = &platform_version.fee_version.storage;
    let storage_fee = stored_bytes.saturating_mul(storage.storage_disk_usage_credit_per_byte);
    let processing_fee = stored_bytes
        .saturating_mul(storage.storage_processing_credit_per_byte)
        .saturating_mul(PROCESSING_CHARGES_PER_STORED_BYTE)
        .saturating_add(verification)
        .saturating_add(fixed_processing);
    let fee = storage_fee.saturating_add(processing_with_user_fee_increase(
        processing_fee,
        user_fee_increase,
    ));
    let archive = archive_fee(ArchiveBytes::legacy(tx_bytes), platform_version)?;
    Ok(fee
        .saturating_add(fee.saturating_mul(ESTIMATE_MARGIN_PERCENT) / 100)
        .saturating_add(archive))
}

/// `processing_fee` raised by `user_fee_increase` percent, the way Drive raises the processing
/// component of a fee before it checks that the payer can afford it
/// (`FeeResult::apply_user_fee_increase`).
fn processing_with_user_fee_increase(
    processing_fee: Credits,
    user_fee_increase: UserFeeIncrease,
) -> Credits {
    let additional = u128::from(processing_fee).saturating_mul(u128::from(user_fee_increase)) / 100;
    processing_fee.saturating_add(Credits::try_from(additional).unwrap_or(Credits::MAX))
}

#[cfg(all(test, feature = "fee-distribution"))]
mod tests {
    use super::*;
    use crate::fee::fee_result::FeeResult;

    /// The processing component is raised exactly as Drive raises it, and saturates where it
    /// does.
    #[test]
    fn should_raise_the_processing_component_as_drive_does() {
        for processing_fee in [0, 1, 99, 3_976_780, u64::MAX / 3, u64::MAX] {
            for user_fee_increase in [0, 1, 7, 100, 2_000, UserFeeIncrease::MAX] {
                let mut drive = FeeResult::default_with_fees(0, processing_fee);
                drive.apply_user_fee_increase(user_fee_increase);
                assert_eq!(
                    processing_with_user_fee_increase(processing_fee, user_fee_increase),
                    drive.processing_fee,
                    "{processing_fee} raised by {user_fee_increase}"
                );
            }
        }
    }
}
