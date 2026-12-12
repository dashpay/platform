import Foundation

/// The amount the Core-funded create screen fills in, from the minimum Rust
/// gives for the keys the new identity will register
/// (`ManagedPlatformWallet.newIdentityFundingMinimumCredits(includeDashPayKeys:)`).
///
/// The app does not work the minimum out: Rust estimates it at the network's
/// protocol version, and Rust refuses a lock below it before anything is built
/// (`PlatformWalletError.identityFundingBelowMinimum`). This only turns Rust's
/// figure into duffs and the amount to fill in.
enum IdentityRegistrationFunding {
    /// The amount filled in when Rust's minimum is below it, in duffs.
    static let defaultCoreFundingDuffs: UInt64 = 250_000

    /// Credits per duff.
    static let creditsPerDuff: UInt64 = 1_000

    /// Duffs per DASH.
    static let duffsPerDash: UInt64 = 100_000_000

    /// `credits` in duffs, rounded up: the smallest asset lock that holds
    /// `credits`.
    static func duffs(roundingUpCredits credits: UInt64) -> UInt64 {
        credits / creditsPerDuff + (credits % creditsPerDuff == 0 ? 0 : 1)
    }

    /// The amount to fill in, in duffs: the default, or Rust's minimum when it
    /// is higher.
    static func prefillDuffs(minimumDuffs: UInt64) -> UInt64 {
        max(defaultCoreFundingDuffs, minimumDuffs)
    }

    /// `duffs` as a DASH amount for the amount field, exact to the duff
    /// ("0.00434954", "0.0025", "1"), so parsing it back gives `duffs`.
    static func dashText(duffs: UInt64) -> String {
        let whole = duffs / duffsPerDash
        let fraction = duffs % duffsPerDash
        guard fraction > 0 else { return String(whole) }
        var digits = String(fraction)
        digits = String(repeating: "0", count: 8 - digits.count) + digits
        while digits.hasSuffix("0") { digits.removeLast() }
        return "\(whole).\(digits)"
    }
}
