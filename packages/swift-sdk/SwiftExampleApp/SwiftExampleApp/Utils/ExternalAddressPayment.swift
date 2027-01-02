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
    /// The locked amount in credits, to compare with what it has to pay.
    private let lockCredits: UInt64

    /// Nil while a field is empty or does not read. An amount with more digits
    /// than it can carry is not rounded: it does not read.
    init?(address: String, amount: String, lock: String, network: Network) {
        guard let recipient = PlatformRecipientInput.storageBytesOfFullAddress(from: address, network: network),
              !hasDigitsBeyondPrecision(amount, decimals: 11), !hasDigitsBeyondPrecision(lock, decimals: 8),
              let credits = parseTokenAmount(amount, decimals: 11), credits > 0,
              let lockDuffs = parseTokenAmount(lock, decimals: 8), lockDuffs > 0,
              let lockCredits = parseTokenAmount(lock, decimals: 11)
        else { return nil }
        self.recipient = recipient
        self.credits = credits
        self.lockDuffs = lockDuffs
        self.lockCredits = lockCredits
    }

    /// Whether the lock is plainly too small for the payment and the reserve Rust
    /// names for the fee. Without a reserve nothing is said: Rust judges it.
    func isLockTooSmall(feeReserve: UInt64?) -> Bool {
        guard let feeReserve else { return false }
        let (least, overflow) = credits.addingReportingOverflow(feeReserve)
        return overflow || lockCredits < least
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

/// The unfinished payments of a wallet to an address. Rust refuses another
/// payment beside one. The slot of a running payment ends with the app, so the
/// form asks the wallet whom each unfinished lock pays and warns before it starts
/// another.
enum UnfinishedExternalPayments {
    /// The outpoints among `locks` that pay `recipient`, or whose payees `read`
    /// cannot give: such a lock may pay the same address. The remainder, which has
    /// no amount, is the wallet's own change.
    static func paying(
        _ recipient: Data, among locks: [String],
        read: (String) throws -> [PlatformAddressDestinationFunding]?
    ) -> [String] {
        locks.filter { lock in
            guard let payees = (try? read(lock)) ?? nil else { return true }
            return payees.contains { $0.credits != nil && $0.destination.storageBytes == recipient }
        }
    }

    /// Runs `pay` for a user who agreed to pay beside the locks in `shown`.
    ///
    /// Rust takes that word only for a lock it has refused a payment for, so the
    /// first try may be refused: then each lock it names is acknowledged, and the
    /// payment runs again. A refusal that names any other lock is thrown with
    /// nothing acknowledged, because the user has not seen that one. So is the
    /// refusal when a lock cannot be acknowledged, for example because it was used
    /// meanwhile: nothing was sent, and the user decides again.
    @MainActor
    static func pay(
        beside shown: [String],
        acknowledge: @MainActor (AssetLockBuiltOutPoint) async throws -> Void,
        pay: () async throws -> Void
    ) async throws {
        do {
            try await pay()
        } catch let refusal as PlatformWalletError {
            guard case .unfinishedAssetLocks(let locks, _) = refusal, Set(locks).isSubset(of: shown) else {
                throw refusal
            }
            do {
                try await UnfinishedLockRefusal.acknowledge(locks, shownAsFinished: [], with: acknowledge)
            } catch {
                throw refusal
            }
            try await pay()
        }
    }
}
