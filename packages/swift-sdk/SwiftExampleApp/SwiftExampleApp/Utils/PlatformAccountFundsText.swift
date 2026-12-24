import Foundation

/// How a funding picker and an amount footer show the credits of one
/// Platform payment account (`PlatformAccountFunds`).
enum PlatformAccountFundsText {
    /// The account's total in DASH, with the post-quantum (`dash1q…`) part
    /// named when it holds any: "0.5 DASH (0.2 post-quantum)".
    static func balance(_ funds: PlatformAccountFunds) -> String {
        let total = KeyLimitsFormatting.dash(funds.total)
        guard funds.postQuantum > 0 else { return total }
        return "\(total) (\(KeyLimitsFormatting.dashNumber(funds.postQuantum)) post-quantum)"
    }
}
