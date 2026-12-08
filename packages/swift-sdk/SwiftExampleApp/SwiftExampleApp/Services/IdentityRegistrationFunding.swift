import Foundation

/// The asset-lock minimum of an identity create, by the number of keys the
/// identity registers.
///
/// Mirrors `IdentityCreateTransition::calculate_min_required_fee_v1` in
/// `rs-dpp`:
///   identity_create_base_cost (2,000,000 credits)
///   + the asset-lock base (200,000 duffs, 200,000,000 credits)
///   + identity_key_in_creation_cost (6,500,000 credits) per key.
/// The per-key cost is the same for every key type. A lock below the
/// minimum is rejected by Platform with
/// `IdentityAssetLockTransactionOutPointNotEnoughBalance`.
///
/// The number of keys a new identity registers is decided by Rust when its
/// keys are derived (`prePersistIdentityKeysForRegistration`), so the full
/// minimum is only known after that call; before it, `minimumDuffs(forKeyCount:)`
/// over the keys the app adds by itself is a lower bound.
enum IdentityRegistrationFunding {
    /// `identity_create_base_cost`, in credits.
    static let identityCreateBaseCostCredits: UInt64 = 2_000_000

    /// The asset-lock base the protocol requires to start processing, in
    /// credits (200,000 duffs).
    static let assetLockBaseCredits: UInt64 = 200_000_000

    /// `identity_key_in_creation_cost`, in credits per key.
    static let identityKeyCreationCostCredits: UInt64 = 6_500_000

    /// Credits per duff.
    static let creditsPerDuff: UInt64 = 1_000

    /// The asset-lock minimum, in duffs, of an identity create registering
    /// `keyCount` keys.
    static func minimumDuffs(forKeyCount keyCount: Int) -> UInt64 {
        let keys = identityKeyCreationCostCredits * UInt64(max(keyCount, 0))
        return (identityCreateBaseCostCredits + assetLockBaseCredits + keys) / creditsPerDuff
    }

    /// What `keyCount` keys add to the asset-lock minimum, in duffs.
    static func keyCreationDuffs(forKeyCount keyCount: Int) -> UInt64 {
        minimumDuffs(forKeyCount: keyCount) - minimumDuffs(forKeyCount: 0)
    }
}
