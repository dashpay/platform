import Foundation

/// The optional "Fee reserve (DASH)" field of a top-up from an account's
/// Platform addresses, as the credits handed to Rust. Rust keeps at least
/// the protocol's minimum whatever is passed, so a blank field is 0 and no
/// default lives here.
enum FeeReserveInput {
    /// Credits for `text`: 0 when blank, `nil` when it is not a DASH amount
    /// (`KeyLimitsFormatting.credits(fromDash:)`).
    static func credits(from text: String, locale: Locale = .current) -> UInt64? {
        if text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return 0 }
        return KeyLimitsFormatting.credits(fromDash: text, locale: locale)
    }

    /// Why `text` cannot be sent as written, or `nil`.
    static func problem(_ text: String, locale: Locale = .current) -> String? {
        guard credits(from: text, locale: locale) == nil else { return nil }
        return "Enter the fee reserve as a DASH amount with at most 11 decimal places, or leave it blank."
    }
}
