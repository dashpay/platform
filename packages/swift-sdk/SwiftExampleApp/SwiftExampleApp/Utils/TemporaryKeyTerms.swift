import Foundation
import SwiftDashSDK

/// Words the bounds the network holds a temporary classical key to, as
/// `ManagedPlatformWallet.temporaryClassicalKeyBounds()` reports them, and
/// turns the lifetime bound into the latest date a picker offers. Rust
/// reports the bounds and judges the key; nothing is decided here.
enum TemporaryKeyBoundsText {
    /// "This network holds a temporary key (ECDSA P-384 above MEDIUM, with an
    /// expiry) to at most 14 days and 10 DASH." with whichever bounds the
    /// network has; `nil` when it has none (before protocol version 16).
    /// The sentence names the key type because the bounds hold no other: an
    /// ECDSA secp256k1 key with an expiry is not held to them.
    static func sentence(maxLifetimeMilliseconds: UInt64?, maxTotalBudget: UInt64?) -> String? {
        var parts: [String] = []
        if let maxLifetimeMilliseconds {
            parts.append(lifetime(milliseconds: maxLifetimeMilliseconds))
        }
        if let maxTotalBudget {
            parts.append(KeyLimitsFormatting.dash(maxTotalBudget))
        }
        guard !parts.isEmpty else { return nil }
        return "This network holds a temporary key (ECDSA P-384 above MEDIUM, with an expiry) "
            + "to at most \(parts.joined(separator: " and "))."
    }

    static func sentence(_ bounds: ManagedPlatformWallet.TemporaryClassicalKeyBounds) -> String? {
        sentence(
            maxLifetimeMilliseconds: bounds.maxLifetimeMilliseconds,
            maxTotalBudget: bounds.maxTotalBudget
        )
    }

    /// A lifetime in whole days, hours and minutes: "14 days", "1 day 12 hours".
    static func lifetime(milliseconds: UInt64) -> String {
        let minutes = milliseconds / 60_000
        let units: [(UInt64, String)] = [
            (minutes / 1_440, "day"),
            ((minutes % 1_440) / 60, "hour"),
            (minutes % 60, "minute"),
        ]
        let parts: [String] = units.compactMap { count, unit in
            guard count > 0 else { return nil }
            return count == 1 ? "1 \(unit)" : "\(count) \(unit)s"
        }
        return parts.isEmpty ? "less than a minute" : parts.joined(separator: " ")
    }

    /// The latest expiry a date picker offers at `now`: `now` plus the
    /// lifetime bound. `nil` without a bound. The network counts the lifetime
    /// from the block that adds the key, so it still judges the picked date.
    static func latestExpiry(maxLifetimeMilliseconds: UInt64?, now: Date) -> Date? {
        guard let maxLifetimeMilliseconds else { return nil }
        return now.addingTimeInterval(TimeInterval(maxLifetimeMilliseconds) / 1000)
    }
}

/// The lifetimes and spend limits `ShareLoginKeyView` offers for a browser's
/// login key: those of its fixed options that are within the bounds the
/// network sets for a temporary key. The login key is an ECDSA secp256k1 key,
/// which the network holds to neither bound: keeping it within them is the
/// app's own choice. A `nil` bound leaves every option of that kind.
struct LoginKeyTermOptions: Equatable {
    let lifetimes: [ShareLoginKeyView.Lifetime]
    let budgets: [ShareLoginKeyView.Budget]

    init(maxLifetimeMilliseconds: UInt64?, maxTotalBudget: UInt64?) {
        lifetimes = ShareLoginKeyView.Lifetime.allCases.filter { option in
            maxLifetimeMilliseconds.map { option.milliseconds <= $0 } ?? true
        }
        budgets = ShareLoginKeyView.Budget.allCases.filter { option in
            maxTotalBudget.map { option.credits <= $0 } ?? true
        }
    }

    init(_ bounds: ManagedPlatformWallet.TemporaryClassicalKeyBounds) {
        self.init(
            maxLifetimeMilliseconds: bounds.maxLifetimeMilliseconds,
            maxTotalBudget: bounds.maxTotalBudget
        )
    }

    /// Whether a key can be offered at all: one lifetime and one limit fit.
    var isEmpty: Bool { lifetimes.isEmpty || budgets.isEmpty }

    /// `preferred` when it is offered, else the longest offered lifetime;
    /// `nil` when none is.
    func lifetime(preferring preferred: ShareLoginKeyView.Lifetime) -> ShareLoginKeyView.Lifetime? {
        lifetimes.contains(preferred) ? preferred : lifetimes.max { $0.milliseconds < $1.milliseconds }
    }

    /// `preferred` when it is offered, else the highest offered limit; `nil`
    /// when none is.
    func budget(preferring preferred: ShareLoginKeyView.Budget) -> ShareLoginKeyView.Budget? {
        budgets.contains(preferred) ? preferred : budgets.max { $0.credits < $1.credits }
    }
}
