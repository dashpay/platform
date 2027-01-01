import Foundation
import SwiftDashSDK

/// A payment from Core to someone else's Platform address, as the form
/// describes it: what the recipient gets, and the larger amount that is locked
/// for it. The rest, less the fee, comes back to an address of this wallet. Who
/// can be paid and how large the lock must be is Rust's to judge.
struct ExternalAddressPayment: Equatable {
    /// The recipient's address as storage bytes.
    let recipient: Data
    let credits: UInt64
    let lockDuffs: UInt64

    /// Nil while a field is empty or does not read. An amount with more digits
    /// than it can carry is not rounded: it does not read.
    init?(address: String, amount: String, lock: String, network: Network) {
        guard let recipient = PlatformRecipientInput.storageBytesOfFullAddress(from: address, network: network),
              !hasDigitsBeyondPrecision(amount, decimals: 11), !hasDigitsBeyondPrecision(lock, decimals: 8),
              let credits = parseTokenAmount(amount, decimals: 11), credits > 0,
              let lockDuffs = parseTokenAmount(lock, decimals: 8), lockDuffs > 0
        else { return nil }
        self.recipient = recipient
        self.credits = credits
        self.lockDuffs = lockDuffs
    }

    /// Both outputs as Rust takes them: the payment, and `change`, which gets
    /// the rest.
    func destinations(change: PlatformAddressDestination) -> [PlatformAddressDestinationFunding] {
        [
            PlatformAddressDestinationFunding(
                destination: PlatformAddressDestination(storageBytes: recipient), credits: credits),
            PlatformAddressDestinationFunding(destination: change, credits: nil),
        ]
    }

    /// The least that has to be locked for `credits`: with the reserve Rust
    /// names for the fee. Nil without an amount or a reserve.
    static func leastLock(amount: String, feeReserve: UInt64?) -> String? {
        guard let feeReserve, let credits = parseTokenAmount(amount, decimals: 11), credits > 0 else { return nil }
        let (total, overflow) = credits.addingReportingOverflow(feeReserve)
        return overflow ? nil : formatCreditsAsDash(total)
    }
}
