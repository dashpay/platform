import Foundation
import SwiftDashSDK

/// What the wallet-owned and the tracked masternode screens share about a
/// masternode's Platform credits: how the claimable balance is read, which
/// typed amounts can be withdrawn, and the words for an unknown outcome.
enum MasternodeCredits {
    /// `credits` when it is an amount the SDK says can be withdrawn, else
    /// `nil`, which keeps the form's submit button off: the node refuses any
    /// other amount only after it was signed and sent, and that holds the form.
    static func withdrawable(
        _ credits: UInt64?, within amounts: IdentityWithdrawalAmounts?
    ) -> UInt64? {
        guard let credits, let amounts, let maximum = amounts.maximum,
              credits >= amounts.minimum, credits <= maximum
        else { return nil }
        return credits
    }

    /// What a form says about `amounts` while no amount in them is typed.
    static func amountNote(_ amounts: IdentityWithdrawalAmounts) -> String {
        let minimum = KeyLimitsFormatting.dash(amounts.minimum)
        guard let maximum = amounts.maximum else {
            return "The balance is too small to withdraw. It has to cover the smallest withdrawal, "
                + "\(minimum), and \(KeyLimitsFormatting.dash(amounts.feeReserve)) for the fee."
        }
        return "Enter an amount from \(minimum) to \(KeyLimitsFormatting.dash(maximum))."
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

    /// Shown when the SDK's local key check itself fails, for example on
    /// text that is not a key. It runs before the withdrawal is submitted.
    static func keyCheckFailedText(for error: Error) -> String {
        "Nothing was sent. \(PlatformRefusalText.describe(error))"
    }

    /// Shown while a withdrawal whose outcome is unknown holds the form.
    static func unconfirmedText(for error: Error) -> String {
        PlatformRefusalText.maybeSentMessage(
            "The withdrawal may have reached the network, but its result couldn't be "
                + "confirmed: it may have gone through. Refresh the balance before trying again.",
            for: error
        )
    }
}
