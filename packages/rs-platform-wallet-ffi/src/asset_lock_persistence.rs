//! FFI types for forwarding
//! [`AssetLockChangeSet`](platform_wallet::changeset::AssetLockChangeSet)
//! out of [`FFIPersister`](crate::persistence::FFIPersister) to Swift.
//!
//! Mirrors the shape of the asset-lock changeset emitted by the
//! [`AssetLockManager`](platform_wallet::wallet::asset_lock::AssetLockManager)
//! at every status transition (Built → Broadcast → InstantSendLocked →
//! ChainLocked) and on consumption. Swift maps each upsert onto a
//! `PersistentAssetLock` row keyed by the outpoint and deletes rows
//! for each removed outpoint.
//!
//! ## Ownership
//!
//! [`AssetLockEntryFFI`] points at Rust-owned byte buffers for the
//! consensus-encoded transaction and the proof recovery data. Both
//! live in [`AssetLockEntryStorage`] for the callback window only —
//! Swift must copy whatever bytes it needs before the callback
//! returns. The storage Vec is dropped right after the FFI call, which
//! releases the buffers.

use bincode::config;
use dashcore::consensus::Encodable;
use dpp::prelude::AssetLockProof;
use platform_wallet::changeset::AssetLockEntry;
use platform_wallet::AssetLockStatus;

/// Flat C mirror of one [`AssetLockEntry`].
///
/// The transaction is consensus-encoded. Hosts store and return the
/// optional proof recovery data verbatim, including before finality. Both byte
/// slices are Rust-owned for the lifetime of the callback and live in
/// the matching [`AssetLockEntryStorage`].
/// This unversioned row's layout is frozen. Operation UUIDs travel through
/// the size-negotiated persistence extension, never by changing this stride.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AssetLockEntryFFI {
    /// Outpoint identifying this credit output: 32-byte txid (raw
    /// internal byte order) followed by 4-byte little-endian vout.
    /// Matches the serialization used by `PersistentTxo.outpoint`.
    pub out_point: [u8; 36],
    /// Consensus-encoded asset-lock transaction. Rust-owned, valid only
    /// for the callback window.
    pub transaction_bytes: *const u8,
    pub transaction_bytes_len: usize,
    /// Family-independent source index of the pooled funding (BIP44 and
    /// BIP32 at this index plus DashPay receiving accounts; change
    /// returns to BIP44). Not a BIP44-only selector.
    pub account_index: u32,
    /// Discriminant of [`key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType`]:
    /// 0 = IdentityRegistration, 1 = IdentityTopUp, 2 = IdentityTopUpNotBound,
    /// 3 = IdentityInvitation, 4 = AssetLockAddressTopUp,
    /// 5 = AssetLockShieldedAddressTopUp.
    pub funding_type: u8,
    /// Identity index used during creation. `u32::MAX` when it is not known
    /// (`platform_wallet::UNKNOWN_REGISTRATION_SLOT`): a registration lock
    /// rebuilt from the chain that no resume took a slot for yet. Store it and
    /// give it back unchanged.
    pub identity_index: u32,
    /// Locked amount in duffs (1 DASH = 1e8 duffs).
    pub amount_duffs: u64,
    /// Discriminant of [`AssetLockStatus`]:
    /// 0 = Built, 1 = Broadcast, 2 = InstantSendLocked, 3 = ChainLocked,
    /// 4 = Consumed, 5 = RecoveredFromChain, 6 = DrainCompleted (lock proved fully used),
    /// 7 = Refunded (the recorded Platform-address recipients were not paid and the
    /// value went back to this wallet). 4, 6 and 7 are terminal; a host store keeps a
    /// 6 or a 7 over any later status, 4 included.
    pub status: u8,
    /// Opaque Rust-owned recovery data. A wallet drain can carry its
    /// confirmed minimum here before a proof exists. Null and zero length
    /// when neither a proof nor a minimum is present.
    pub proof_bytes: *const u8,
    pub proof_bytes_len: usize,
}

// SAFETY: All pointer fields are Rust-owned and lifetime-scoped to the
// FFI callback. Sending the struct itself is fine; the receiver must
// not retain pointers beyond the callback window.
unsafe impl Send for AssetLockEntryFFI {}
unsafe impl Sync for AssetLockEntryFFI {}

/// Owned byte buffers backing one [`AssetLockEntryFFI`]'s pointer
/// fields. Kept alive by the callback dispatcher for the callback
/// window via a `Vec<AssetLockEntryStorage>` parallel to the
/// `Vec<AssetLockEntryFFI>`.
pub struct AssetLockEntryStorage {
    pub transaction_bytes: Vec<u8>,
    pub proof_bytes: Option<Vec<u8>>,
}

// SwiftData and Room pass this buffer through verbatim. A legacy proof
// starts with a bincode enum discriminant, which can never start with 0xff.
// Only drains with a confirmed minimum need the versioned encoding.
const DRAIN_V1: &[u8] = b"\xffDL\x01";

pub(crate) fn decode_lock_recovery(
    bytes: &[u8],
) -> Result<(Option<AssetLockProof>, Option<u64>), bincode::error::DecodeError> {
    if let Some(payload) = bytes.strip_prefix(DRAIN_V1) {
        let ((minimum, proof), used) = bincode::decode_from_slice::<
            (u64, Option<AssetLockProof>),
            _,
        >(payload, config::standard())?;
        if used != payload.len() {
            return Err(bincode::error::DecodeError::Other(
                "trailing drain recovery data",
            ));
        }
        Ok((proof, Some(minimum)))
    } else {
        let (proof, _) = bincode::decode_from_slice(bytes, config::standard())?;
        Ok((Some(proof), None))
    }
}

/// Build a `(Vec<AssetLockEntryFFI>, Vec<AssetLockEntryStorage>)` pair
/// from the changeset entries. The storage Vec MUST live at least as
/// long as the FFI Vec.
pub fn build_asset_lock_entries(
    entries: &[&AssetLockEntry],
) -> (Vec<AssetLockEntryFFI>, Vec<AssetLockEntryStorage>) {
    let mut storage: Vec<AssetLockEntryStorage> = Vec::with_capacity(entries.len());
    let mut ffi: Vec<AssetLockEntryFFI> = Vec::with_capacity(entries.len());

    for entry in entries {
        let mut transaction_bytes: Vec<u8> = Vec::new();
        // `Transaction::consensus_encode` returns `io::Result<usize>` and
        // never fails when writing to a `Vec<u8>`; an Err here would
        // mean a logic bug in `dashcore`, not bad input.
        entry
            .transaction
            .consensus_encode(&mut transaction_bytes)
            .expect("consensus_encode to Vec is infallible");

        let proof_bytes = if let Some(minimum) = entry.minimum_recipient_credits {
            let mut bytes = DRAIN_V1.to_vec();
            bincode::encode_into_std_write((minimum, &entry.proof), &mut bytes, config::standard())
                .expect("encoding drain recovery data to Vec is infallible");
            Some(bytes)
        } else {
            entry.proof.as_ref().map(|proof| {
                bincode::encode_to_vec(proof, config::standard())
                    .expect("bincode encoding AssetLockProof is infallible")
            })
        };

        let funding_type = funding_type_to_u8(entry.funding_type);
        let status = status_to_u8(&entry.status);

        storage.push(AssetLockEntryStorage {
            transaction_bytes,
            proof_bytes,
        });

        // Compute the pointers AFTER the storage push, then build the
        // FFI entry referencing the just-pushed storage slot. Two
        // Vecs grow independently so we cannot mix order — borrow the
        // storage slot via index right after the push.
        let slot = storage.last().expect("just pushed");
        let (proof_ptr, proof_len) = match &slot.proof_bytes {
            Some(bytes) => (bytes.as_ptr(), bytes.len()),
            None => (std::ptr::null(), 0usize),
        };

        ffi.push(AssetLockEntryFFI {
            out_point: outpoint_to_bytes(&entry.out_point),
            transaction_bytes: slot.transaction_bytes.as_ptr(),
            transaction_bytes_len: slot.transaction_bytes.len(),
            account_index: entry.account_index,
            funding_type,
            identity_index: entry.identity_index,
            amount_duffs: entry.amount_duffs,
            status,
            proof_bytes: proof_ptr,
            proof_bytes_len: proof_len,
        });
    }

    (ffi, storage)
}

/// Encode an [`OutPoint`](dashcore::OutPoint) as 36 bytes: 32-byte raw
/// txid followed by 4-byte little-endian vout. Matches the encoding
/// used by `PersistentTxo.outpoint`.
pub fn outpoint_to_bytes(outpoint: &dashcore::OutPoint) -> [u8; 36] {
    let mut bytes = [0u8; 36];
    bytes[..32].copy_from_slice(outpoint.txid.as_ref());
    bytes[32..].copy_from_slice(&outpoint.vout.to_le_bytes());
    bytes
}

fn funding_type_to_u8(
    funding_type: key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType,
) -> u8 {
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
    match funding_type {
        AssetLockFundingType::IdentityRegistration => 0,
        AssetLockFundingType::IdentityTopUp => 1,
        AssetLockFundingType::IdentityTopUpNotBound => 2,
        AssetLockFundingType::IdentityInvitation => 3,
        AssetLockFundingType::AssetLockAddressTopUp => 4,
        AssetLockFundingType::AssetLockShieldedAddressTopUp => 5,
    }
}

fn status_to_u8(status: &AssetLockStatus) -> u8 {
    match status {
        AssetLockStatus::Built => 0,
        AssetLockStatus::Broadcast => 1,
        AssetLockStatus::InstantSendLocked => 2,
        AssetLockStatus::ChainLocked => 3,
        AssetLockStatus::Consumed => 4,
        AssetLockStatus::RecoveredFromChain => 5,
        AssetLockStatus::DrainCompleted => 6,
        AssetLockStatus::Refunded => 7,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_read_legacy_proofs_and_reject_incomplete_drain_recovery_data() {
        let proof = AssetLockProof::default();
        let bytes = bincode::encode_to_vec(&proof, config::standard()).unwrap();
        assert_eq!(decode_lock_recovery(&bytes).unwrap(), (Some(proof), None));
        assert!(decode_lock_recovery(DRAIN_V1).is_err());
    }

    #[test]
    fn should_keep_the_published_asset_lock_row_layout() {
        // A host compiled before drain UUID support still allocates and indexes
        // this exact shape. Sidecars must not move any field or grow its stride.
        #[repr(C)]
        struct LegacyAssetLockEntry {
            out_point: [u8; 36],
            transaction_bytes: *const u8,
            transaction_bytes_len: usize,
            account_index: u32,
            funding_type: u8,
            identity_index: u32,
            amount_duffs: u64,
            status: u8,
            proof_bytes: *const u8,
            proof_bytes_len: usize,
        }
        assert_eq!(
            std::mem::size_of::<AssetLockEntryFFI>(),
            std::mem::size_of::<LegacyAssetLockEntry>()
        );
        assert_eq!(
            std::mem::align_of::<AssetLockEntryFFI>(),
            std::mem::align_of::<LegacyAssetLockEntry>()
        );
        macro_rules! same_offset {
            ($($field:ident),+) => { $(assert_eq!(std::mem::offset_of!(AssetLockEntryFFI, $field), std::mem::offset_of!(LegacyAssetLockEntry, $field));)+ };
        }
        same_offset!(
            out_point,
            transaction_bytes,
            transaction_bytes_len,
            account_index,
            funding_type,
            identity_index,
            amount_duffs,
            status,
            proof_bytes,
            proof_bytes_len
        );
    }
}
