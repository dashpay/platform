import Foundation
import SwiftDashSDK

/// What the wallet-owned and the tracked masternode screens share about a
/// masternode's Platform credits: how the claimable balance is read, the
/// amount a withdrawal starts from, and the words for an unknown outcome.
enum MasternodeCredits {
    /// ~0.005 DASH fee headroom kept back from a max withdrawal, in credits.
    static let feeHeadroomCredits: UInt64 = 500_000_000

    /// Prefilled withdrawal amount: the full balance minus the fee headroom.
    static func defaultWithdrawal(ofBalance credits: UInt64) -> UInt64 {
        credits > feeHeadroomCredits ? credits - feeHeadroomCredits : 0
    }

    /// The Platform identity id of a masternode: its proTxHash in display
    /// (reversed) byte order, where the SDK's records carry wire order.
    static func identityId(proTxHash: Data) -> Data {
        Data(proTxHash.reversed())
    }

    /// Read the masternode identity's credit balance. The FFI call blocks,
    /// so it runs off the main actor.
    static func claimable(proTxHash: Data, sdk: SDK) async throws -> UInt64 {
        let identityId = identityId(proTxHash: proTxHash)
        return try await Task.detached(priority: .userInitiated) {
            try sdk.identities.getBalance(id: identityId)
        }.value
    }

    /// Tells "no identity registered" from a transport failure, so the text
    /// is not misleading on a transient network error.
    static func balanceErrorText(for error: Error) -> String {
        if case SDKError.notFound = error {
            return "This masternode has no Platform identity yet."
        }
        return "Couldn't fetch balance (network error). Try Refresh."
    }

    /// Why a typed key is refused after the SDK's local check, `nil` when the
    /// withdrawal goes on. `.unverifiable` goes on: the withdraw call knows
    /// what is missing and says so.
    static func keyRefusalText(
        _ verification: MasternodeKeyVerification, role: MasternodeKeyRole
    ) -> String? {
        switch verification {
        case .matches, .unverifiable:
            return nil
        case .doesNotMatch:
            let name = MasternodeDisplay.roleName(role).lowercased()
            return "This key is not the masternode's \(name) key. Nothing was sent."
        }
    }

    /// Shown when the SDK's local key check itself fails, for example on
    /// text that is not a key. It runs before the withdrawal is submitted.
    static func keyCheckFailedText(for error: Error) -> String {
        "Nothing was sent. \(PlatformRefusalText.describe(error))"
    }

    /// Shown while a withdrawal whose outcome is unknown holds the form.
    static func unconfirmedText(for error: Error) -> String {
        "The withdrawal may have reached the network, but its result couldn't be "
            + "confirmed: it may have gone through. Refresh the balance before trying again."
            + "\n\n\(PlatformRefusalText.detail(for: error))"
    }
}
