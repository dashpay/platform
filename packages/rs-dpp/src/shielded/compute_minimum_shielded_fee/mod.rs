mod v0;
mod v1;

use crate::fee::Credits;
use crate::shielded::{
    SHIELDED_IDENTITY_TOP_UP_BALANCE_STORAGE_BYTES, SHIELDED_TOKEN_BALANCE_INSERT_STORAGE_BYTES,
    SHIELDED_TOKEN_PURCHASE_OWNER_BALANCE_STORAGE_BYTES,
};
use crate::ProtocolError;
use platform_version::version::PlatformVersion;
use v0::compute_minimum_shielded_fee_v0;
use v0::compute_shielded_identity_balance_write_fee_v0;
use v0::compute_shielded_identity_create_fee_v0;
use v0::compute_shielded_identity_top_up_fee_v0;
use v0::compute_shielded_unshield_fee_v0;
use v0::compute_shielded_verification_fee_v0;
use v0::compute_shielded_withdrawal_fee_v0;
use v1::compute_shielded_withdrawal_fee_v1;

/// Computes the minimum **flat** fee (in credits) for a pool-paid / asset-lock shielded
/// transition.
///
/// Dispatches on the platform-versioned `dpp.methods.compute_minimum_shielded_fee` so the
/// fee formula can evolve across protocol versions without breaking older ones.
///
/// This is the **base** flat shielded fee for the pool-paid / asset-lock transitions whose storage
/// cannot be metered against an address balance. ShieldedTransfer and ShieldFromAssetLock charge
/// exactly this base (ShieldFromAssetLock adds the asset-lock base cost on the asset-lock side); the
/// other two pool-paid transitions add one flat per-transition storage component on top of this
/// base — Unshield via [`compute_shielded_unshield_fee`] (the `AddBalanceToAddress` output write)
/// and ShieldedWithdrawal via [`compute_shielded_withdrawal_fee`] (the Core withdrawal document),
/// which from protocol version 16 also adds the charge for the quorum's threshold signature.
/// For each transition, its SDK builder, its transformer (for the fee actually carved from the
/// pool), and the consensus gate `validate_minimum_shielded_fee` all call the SAME one of these
/// functions, so the carved fee and the validation threshold can never drift.
///
/// The transparent `Shield` is the exception: it meters its note/nullifier storage via GroveDB and
/// adds only the COMPUTE portion via the sibling [`compute_shielded_verification_fee`] (which carries no
/// storage term). Both functions dispatch on the SAME version key, so the flat fee and the compute
/// fee always evolve together and cannot drift.
///
/// # Parameters
/// - `num_actions` — number of Orchard actions in the bundle
/// - `platform_version` — protocol version (determines the formula version and fee constants)
pub fn compute_minimum_shielded_fee(
    num_actions: usize,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    match platform_version.dpp.methods.compute_minimum_shielded_fee {
        0 => compute_minimum_shielded_fee_v0(num_actions, platform_version),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "compute_minimum_shielded_fee".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

/// Computes the **ShieldedWithdrawal** fee (in credits): [`compute_minimum_shielded_fee`] PLUS the
/// flat storage cost of the Core withdrawal document a `ShieldedWithdrawal` inserts and, from
/// protocol version 16, PLUS the charge for the threshold signature the validator quorum makes
/// on the withdrawal's asset unlock transaction
/// (`fee_version.processing.perform_network_threshold_signing`, the number an identity
/// withdrawal and an address withdrawal pay for the same signature).
///
/// A `ShieldedWithdrawal` additionally writes a Core withdrawal document into the withdrawals
/// contract (the document plus its index entries — `AddWithdrawalDocument`), a real,
/// GroveDB-metered insert (≈110M credits, FLAT regardless of action count) that
/// [`compute_minimum_shielded_fee`] does NOT price. This function adds that document cost as a
/// flat `SHIELDED_WITHDRAWAL_DOCUMENT_STORAGE_BYTES`-byte storage component (priced at the same
/// per-byte storage rate the per-action note storage uses).
///
/// Used ONLY by `ShieldedWithdrawal`: its SDK builder, the withdrawal transformer (for the fee
/// carved from the pool), and the consensus gate `validate_minimum_shielded_fee` all call this
/// function, so the carved fee and the validation threshold can never drift. ShieldedTransfer keeps
/// using [`compute_minimum_shielded_fee`], Unshield uses [`compute_shielded_unshield_fee`], and the
/// entry transitions use [`compute_minimum_shielded_fee`] / [`compute_shielded_verification_fee`].
///
/// Dispatches on its own version key, `dpp.methods.compute_shielded_withdrawal_fee`: the
/// withdrawal is the one shielded transition that queues an asset unlock transaction for the
/// quorum to sign, so its formula gained a term the others did not. Each generation builds on
/// the base formula of [`compute_minimum_shielded_fee`], so a change of the base still needs a
/// generation here that follows it.
///
/// The key was `dpp.methods.compute_minimum_shielded_fee` before. Reading the new one is inert
/// for protocol versions 1 to 15: both keys are 0 in every table those versions select, so
/// they run version 0 as before.
///
/// # Parameters
/// - `num_actions` — number of Orchard actions in the bundle
/// - `platform_version` — protocol version (determines the formula version and fee constants)
pub fn compute_shielded_withdrawal_fee(
    num_actions: usize,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    match platform_version.dpp.methods.compute_shielded_withdrawal_fee {
        0 => compute_shielded_withdrawal_fee_v0(num_actions, platform_version),
        1 => compute_shielded_withdrawal_fee_v1(num_actions, platform_version),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "compute_shielded_withdrawal_fee".to_string(),
            known_versions: vec![0, 1],
            received: version,
        }),
    }
}

/// Computes the flat fee for `IdentityTopUpFromShieldedPool` (base minimum plus the flat
/// identity-balance write component).
pub fn compute_shielded_identity_top_up_fee(
    num_actions: usize,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    match platform_version.dpp.methods.compute_minimum_shielded_fee {
        0 => compute_shielded_identity_top_up_fee_v0(num_actions, platform_version),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "compute_shielded_identity_top_up_fee".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

/// Computes the **Unshield** fee (in credits): [`compute_minimum_shielded_fee`] PLUS the flat
/// storage cost of the single `AddBalanceToAddress` write an `Unshield` performs.
///
/// An `Unshield` additionally credits the net (`unshielding_amount − fee`) to the output platform
/// address via `AddBalanceToAddress`, a real, GroveDB-metered write (≈6.24M credits, FLAT
/// regardless of action count) that [`compute_minimum_shielded_fee`] does NOT price. This function
/// adds that address cost as a flat `shielded_unshield_address_storage_bytes`-byte storage
/// component (priced at the same per-byte storage rate the per-action note storage uses).
///
/// Used ONLY by `Unshield`: its SDK builder, the unshield transformer (for the fee carved from the
/// pool), and the consensus gate `validate_minimum_shielded_fee` all call this function, so the
/// carved fee and the validation threshold can never drift. ShieldedTransfer, ShieldedWithdrawal,
/// and the entry transitions keep using [`compute_minimum_shielded_fee`] /
/// [`compute_shielded_withdrawal_fee`] / [`compute_shielded_verification_fee`].
///
/// Dispatches on the SAME version key (`dpp.methods.compute_minimum_shielded_fee`) as
/// [`compute_minimum_shielded_fee`] so the two formulas evolve together across protocol versions.
///
/// # Parameters
/// - `num_actions` — number of Orchard actions in the bundle
/// - `platform_version` — protocol version (determines the formula version and fee constants)
pub fn compute_shielded_unshield_fee(
    num_actions: usize,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    match platform_version.dpp.methods.compute_minimum_shielded_fee {
        0 => compute_shielded_unshield_fee_v0(num_actions, platform_version),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "compute_shielded_unshield_fee".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

/// Computes the conservative **admission floor** (in credits) for `ShieldFromIdentity`:
/// [`compute_minimum_shielded_fee`] plus the versioned per-action and flat
/// identity-write allowances, priced at the per-byte storage rate. The allowances
/// cover the complete execution-event admission estimate, including the estimated
/// note/nullifier and identity writes and the validation context.
///
/// The transition's authoritative fee is metered at execution; this floor stands in for it where
/// state is not yet available, so that an identity that could not pay the complete fee is refused
/// before the expensive Orchard proof verification runs. It is also the client-side estimate of
/// the total fee.
///
/// Dispatches on the SAME version key (`dpp.methods.compute_minimum_shielded_fee`) as
/// [`compute_minimum_shielded_fee`] so the formulas evolve together across protocol versions.
///
/// # Parameters
/// - `num_actions`: number of Orchard actions in the bundle
/// - `platform_version`: protocol version (determines the formula version and fee constants)
pub fn compute_shielded_identity_balance_write_fee(
    num_actions: usize,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    match platform_version.dpp.methods.compute_minimum_shielded_fee {
        0 => compute_shielded_identity_balance_write_fee_v0(num_actions, platform_version),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "compute_shielded_identity_balance_write_fee".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

/// Computes the **compute-only** shielded fee (in credits): the ZK-compute portion (Halo 2 proof
/// verification + per-action spend-auth/nullifier processing) that GroveDB metering cannot see.
///
/// Unlike [`compute_minimum_shielded_fee`] this carries **no storage term**. It is used by the
/// transparent `Shield`, which meters its note/nullifier storage writes via GroveDB and adds only
/// this compute fee on top (as the event's `additional_fixed_fee_cost`), so storage is never
/// double-counted.
///
/// Dispatches on the SAME version key (`dpp.methods.compute_minimum_shielded_fee`) as
/// [`compute_minimum_shielded_fee`] so the two formulas evolve together across protocol versions.
///
/// # Parameters
/// - `num_actions` — number of Orchard actions in the bundle
/// - `platform_version` — protocol version (determines the formula version and fee constants)
pub fn compute_shielded_verification_fee(
    num_actions: usize,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    match platform_version.dpp.methods.compute_minimum_shielded_fee {
        0 => compute_shielded_verification_fee_v0(num_actions, platform_version),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "compute_shielded_verification_fee".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

/// Computes the **IdentityCreateFromShieldedPool** fee (in credits): [`compute_minimum_shielded_fee`]
/// PLUS the variable storage cost of the `AddNewIdentity` write (identity record + balance +
/// revision + N key subtrees), which scales with the number of public keys.
///
/// Unlike the flat per-transition components of [`compute_shielded_unshield_fee`] /
/// [`compute_shielded_withdrawal_fee`], the identity write grows monotonically with the key count.
/// This is the **client-side predictor** + the **cheap floor** the `denomination >= min_fee` gate
/// uses; the authoritative consensus fee is METERED by GroveDB at execution (the transition's
/// `ExecutionEvent` meters its ops and adds only the compute fee via `additional_fixed_fee_cost`).
///
/// Dispatches on the SAME version key (`dpp.methods.compute_minimum_shielded_fee`) as
/// [`compute_minimum_shielded_fee`] so the formulas evolve together across protocol versions.
///
/// # Parameters
/// - `num_actions` — number of Orchard actions in the bundle
/// - `num_keys` — number of public keys the new identity is created with
/// - `platform_version` — protocol version (determines the formula version and fee constants)
pub fn compute_shielded_identity_create_fee(
    num_actions: usize,
    num_keys: usize,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    match platform_version.dpp.methods.compute_minimum_shielded_fee {
        0 => compute_shielded_identity_create_fee_v0(num_actions, num_keys, platform_version),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "compute_shielded_identity_create_fee".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

/// Computes the fee of an identity-less token pool transition (in credits): two bundles are
/// verified and stored, so it is [`compute_minimum_shielded_fee`] of the fee bundle PLUS the
/// same base for the token bundle, plus `extra_storage_bytes` of flat per-transition storage
/// priced at the storage rate (the balance items the transition writes outside the pools).
///
/// The fee bundle's value balance must equal this exactly (plus the agreed price for a
/// purchase); the SDK builders and the minimum-fee validation both use it.
pub fn compute_token_pool_paid_shielded_fee(
    token_actions: usize,
    fee_actions: usize,
    extra_storage_bytes: u64,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    match platform_version.dpp.methods.compute_minimum_shielded_fee {
        0 => v0::compute_token_pool_paid_shielded_fee_v0(
            token_actions,
            fee_actions,
            extra_storage_bytes,
            platform_version,
        ),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "compute_token_pool_paid_shielded_fee".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

/// The fee of a `TokenShieldedTransferWithShieldedFee`: both bundles, nothing written outside
/// the pools.
pub fn compute_token_shielded_transfer_with_shielded_fee_fee(
    token_actions: usize,
    fee_actions: usize,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    compute_token_pool_paid_shielded_fee(token_actions, fee_actions, 0, platform_version)
}

/// The fee of a `TokenUnshieldWithShieldedFee`: both bundles plus the recipient's token
/// balance item, priced as the insert it is for a recipient who has never held this token.
///
/// The recipient only has to be an existing identity, not an existing holder, so the balance item
/// usually does not exist yet and the write creates it. The component is the insert's cost for
/// every recipient alike: `credit_amount` is public and must equal this fee exactly, so a fee that
/// distinguished the two cases would publish whether the recipient is holding this token for the
/// first time. See [`SHIELDED_TOKEN_BALANCE_INSERT_STORAGE_BYTES`].
pub fn compute_token_unshield_with_shielded_fee_fee(
    token_actions: usize,
    fee_actions: usize,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    compute_token_pool_paid_shielded_fee(
        token_actions,
        fee_actions,
        SHIELDED_TOKEN_BALANCE_INSERT_STORAGE_BYTES,
        platform_version,
    )
}

/// The fee of a `TokenPurchaseFromShieldedPool`: both bundles plus the contract owner's credit
/// balance write and the token supply item.
pub fn compute_token_purchase_from_shielded_pool_fee(
    token_actions: usize,
    fee_actions: usize,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    compute_token_pool_paid_shielded_fee(
        token_actions,
        fee_actions,
        SHIELDED_TOKEN_PURCHASE_OWNER_BALANCE_STORAGE_BYTES
            .saturating_add(SHIELDED_IDENTITY_TOP_UP_BALANCE_STORAGE_BYTES),
        platform_version,
    )
}

/// The fee of a `PrivateDocumentCreateFromShieldedPool` (protocol version 15): the bundle's
/// [`compute_minimum_shielded_fee`] plus, for each entry, its bytes and the per-entry overhead
/// of `fee_version.private_document` at the storage rate, and that group's flat entry fee.
///
/// The bundle's value balance must equal this exactly: there is no recipient to take an
/// excess, and an unusual fee would mark the sender. It depends only on the action count, the
/// entry count and the entry size, so a wallet computes it before building the bundle; the SDK
/// builder, the minimum-fee validation and the transformer all use it.
///
/// # Parameters
/// - `num_actions` — number of Orchard actions in the bundle
/// - `entry_count` — number of entries the transition appends
/// - `entry_size` — the bytes each entry takes, the type's `entrySize`
/// - `platform_version` — protocol version (determines the formula version and fee constants)
pub fn compute_private_document_create_from_shielded_pool_fee(
    num_actions: usize,
    entry_count: usize,
    entry_size: u32,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    match platform_version.dpp.methods.compute_minimum_shielded_fee {
        0 => v0::compute_private_document_create_from_shielded_pool_fee_v0(
            num_actions,
            entry_count,
            entry_size,
            platform_version,
        ),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "compute_private_document_create_from_shielded_pool_fee".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

/// The fee of a `PrivateDocumentCreateFromShieldedPool` of version 1 (protocol version 16),
/// which appends to one or several stores under one bundle: the bundle's
/// [`compute_minimum_shielded_fee`] once, plus what each target's entries pay in a transition
/// of their own ([`compute_private_document_create_from_shielded_pool_fee`]). For one target
/// the two functions give the same fee.
///
/// The bundle's value balance must equal this, plus the archive fee where one is charged.
/// It depends only on the action count and on each target's entry count and entry size, so a
/// wallet computes it before building the bundle.
///
/// # Parameters
/// - `num_actions`: number of Orchard actions in the bundle
/// - `targets`: for each target, how many entries it appends and the bytes each takes, the
///   type's `entrySize`
/// - `platform_version`: protocol version (determines the formula version and fee constants)
pub fn compute_private_document_create_targets_fee(
    num_actions: usize,
    targets: &[(usize, u32)],
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    match platform_version.dpp.methods.compute_minimum_shielded_fee {
        0 => v0::compute_private_document_create_targets_fee_v0(
            num_actions,
            targets,
            platform_version,
        ),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "compute_private_document_create_targets_fee".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shielded withdrawal pays for the quorum's threshold signature from protocol version
    /// 16, the number an identity withdrawal pays. Protocol version 15 keeps its fee.
    #[test]
    fn should_add_the_threshold_signing_charge_to_a_shielded_withdrawal_from_protocol_version_16() {
        let before = PlatformVersion::get(15).expect("protocol version 15");
        let latest = PlatformVersion::latest();
        let signing = latest
            .fee_version
            .processing
            .perform_network_threshold_signing;
        assert_eq!(signing, 100_000_000);

        assert_eq!(
            compute_shielded_withdrawal_fee(2, before).expect("fee at 15"),
            226_480_000
        );
        assert_eq!(
            compute_shielded_withdrawal_fee(2, latest).expect("fee at latest"),
            226_480_000 + signing
        );
        // No other formula of the family moved.
        assert_eq!(
            compute_minimum_shielded_fee(2, latest).expect("base fee at latest"),
            compute_minimum_shielded_fee(2, before).expect("base fee at 15")
        );
    }

    /// One bundle pays its base fee once, and each target's entries pay what they pay alone:
    /// one target costs what version 0 costs, and two targets cost two transitions less one
    /// base fee, the saving of sending them together.
    #[test]
    fn should_price_several_targets_as_one_bundle_and_each_targets_entries() {
        let platform_version = PlatformVersion::latest();
        let base = compute_minimum_shielded_fee(2, platform_version).expect("base fee");
        let alone = |entry_count, entry_size| {
            compute_private_document_create_from_shielded_pool_fee(
                2,
                entry_count,
                entry_size,
                platform_version,
            )
            .expect("fee of one target")
        };
        assert_eq!(
            compute_private_document_create_targets_fee(2, &[(1, 1371)], platform_version)
                .expect("fee"),
            alone(1, 1371)
        );
        assert_eq!(
            compute_private_document_create_targets_fee(2, &[(3, 585)], platform_version)
                .expect("fee"),
            alone(3, 585)
        );
        // A key exchange and the first contact request under it
        let together = compute_private_document_create_targets_fee(
            2,
            &[(1, 1371), (1, 784)],
            platform_version,
        )
        .expect("fee");
        assert_eq!(together, alone(1, 1371) + alone(1, 784) - base);
        assert_eq!(base, 114_140_000);
        assert_eq!(together, 194_940_600);
        // No target: the bundle alone
        assert_eq!(
            compute_private_document_create_targets_fee(2, &[], platform_version).expect("fee"),
            base
        );
        assert!(compute_private_document_create_targets_fee(
            2,
            &[(usize::MAX, u32::MAX)],
            platform_version
        )
        .is_err());
    }

    #[test]
    fn should_price_each_private_document_entry_at_its_bytes_and_the_flat_entry_fee() {
        let platform_version = PlatformVersion::latest();
        let storage = &platform_version.fee_version.storage;
        let private_document = &platform_version.fee_version.private_document;
        let per_byte =
            storage.storage_disk_usage_credit_per_byte + storage.storage_processing_credit_per_byte;
        let base = compute_minimum_shielded_fee(2, platform_version).expect("base fee");
        let entry = (585 + private_document.entry_overhead_bytes) * per_byte
            + private_document.entry_processing_fee;
        for entry_count in [1, 2, 16] {
            assert_eq!(
                compute_private_document_create_from_shielded_pool_fee(
                    2,
                    entry_count,
                    585,
                    platform_version
                )
                .expect("private document create fee"),
                base + entry_count as u64 * entry
            );
        }
        assert_eq!(private_document.entry_processing_fee, 10_000_000);
    }

    #[test]
    fn should_refuse_a_private_document_fee_that_overflows() {
        assert!(compute_private_document_create_from_shielded_pool_fee(
            2,
            usize::MAX,
            u32::MAX,
            PlatformVersion::latest()
        )
        .is_err());
    }

    #[test]
    fn should_preserve_token_purchase_fee_when_identity_shield_floor_changes() {
        let platform_version = PlatformVersion::latest();
        for (token_actions, fee_actions) in [(2, 2), (3, 4), (16, 16)] {
            let historical_fee = compute_token_pool_paid_shielded_fee(
                token_actions,
                fee_actions,
                28,
                platform_version,
            )
            .expect("historical token purchase fee");
            assert_eq!(
                compute_token_purchase_from_shielded_pool_fee(
                    token_actions,
                    fee_actions,
                    platform_version,
                )
                .expect("token purchase fee"),
                historical_fee,
                "identity shielding must not change the token purchase allowance"
            );
        }
    }
}
