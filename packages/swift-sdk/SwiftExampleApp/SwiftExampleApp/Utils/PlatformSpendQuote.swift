import Foundation
import SwiftDashSDK

/// What Rust's preflight said about one Platform → Platform transfer, as
/// plain values a screen shows and a test can build. Every figure is Rust's
/// (`ManagedPlatformAddressWallet.preflightTransferWithP2pqkh`); nothing here
/// plans a transfer.
struct PlatformTransferQuote: Equatable {
    /// The transfer a quote was asked for. A quote speaks only for the
    /// request it carries: another account, recipient or amount has none.
    struct Request: Equatable {
        let accountIndex: UInt32
        /// The recipient address's storage bytes.
        let destination: Data
        let credits: UInt64

        var destinations: [PlatformAddressDestinationCredit] {
            [
                PlatformAddressDestinationCredit(
                    destination: PlatformAddressDestination(storageBytes: destination),
                    credits: credits
                )
            ]
        }
    }

    let request: Request
    let canTransfer: Bool
    /// The most the transfer can be charged: shown as the fee and passed as
    /// the transfer's fee limit.
    let feeReserve: UInt64
    /// The most the account could send to this recipient, `nil` when Rust
    /// could not work it out.
    let maxSendable: UInt64?
    /// Rust's reason when `canTransfer` is false.
    let reason: String?

    init(
        request: Request,
        canTransfer: Bool,
        feeReserve: UInt64,
        maxSendable: UInt64? = nil,
        reason: String? = nil
    ) {
        self.request = request
        self.canTransfer = canTransfer
        self.feeReserve = feeReserve
        self.maxSendable = maxSendable
        self.reason = reason
    }

    init(request: Request, preflight: ManagedPlatformAddressWallet.TransferPreflight) {
        self.init(
            request: request,
            canTransfer: preflight.canTransfer,
            feeReserve: preflight.feeReserve,
            maxSendable: preflight.maxSendable,
            reason: preflight.reason
        )
    }

    /// The fee limit a send may use, `nil` when the transfer cannot go.
    var feeLimit: UInt64? { canTransfer ? feeReserve : nil }

    /// What to show when the transfer cannot go.
    var refusalText: String? {
        guard !canTransfer else { return nil }
        return reason ?? "This account cannot fund the transfer."
    }
}

/// What Rust's preflight said about shielding from one Platform payment
/// account (`PlatformWalletManager.shieldedShieldPreflightWithP2pqkh`), as
/// plain values.
struct PlatformShieldQuote: Equatable {
    let paymentAccount: UInt32
    let canShield: Bool
    /// What the paying address keeps for the fee.
    let feeReserveCredits: UInt64
    /// The most one shield from the account can carry.
    let maxShieldableCredits: UInt64
    /// Rust's reason when `canShield` is false.
    let reason: String?

    init(
        paymentAccount: UInt32,
        canShield: Bool,
        feeReserveCredits: UInt64,
        maxShieldableCredits: UInt64,
        reason: String? = nil
    ) {
        self.paymentAccount = paymentAccount
        self.canShield = canShield
        self.feeReserveCredits = feeReserveCredits
        self.maxShieldableCredits = maxShieldableCredits
        self.reason = reason
    }

    init(paymentAccount: UInt32, preflight: PlatformWalletManager.ShieldedShieldPreflight) {
        self.init(
            paymentAccount: paymentAccount,
            canShield: preflight.canShield,
            feeReserveCredits: preflight.feeReserveCredits,
            maxShieldableCredits: preflight.maxShieldableCredits,
            reason: preflight.reason
        )
    }

    /// Why a shield of `credits` must not be sent, `nil` when the preflight
    /// allows it. Compares the amount to Rust's maximum; decides no input.
    func refusal(forAmount credits: UInt64) -> String? {
        guard canShield else {
            return reason ?? "This Platform account cannot shield right now."
        }
        guard credits <= maxShieldableCredits else {
            return "The most this Platform account can shield now is "
                + "\(KeyLimitsFormatting.dash(maxShieldableCredits))."
        }
        return nil
    }
}
