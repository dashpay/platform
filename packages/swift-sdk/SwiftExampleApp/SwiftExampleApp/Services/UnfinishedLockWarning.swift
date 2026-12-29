import Foundation
import SwiftDashSDK

/// A new registration or top-up Rust refused beside unfinished asset locks
/// (`PlatformWalletError.unfinishedAssetLocks`), as the app keeps it until the
/// user has decided. Which locks refuse a payment is Rust's; what follows is
/// the user's: resume one, wait, or pay anyway.
struct UnfinishedLockRefusal: Equatable, Sendable {
    enum Payment: Equatable, Sendable {
        case registration
        case topUp
    }

    let payment: Payment
    let walletId: Data
    /// The locks as the error names them (`<txid>:<vout>`).
    let outPoints: [String]

    /// A lock the user was shown as unfinished has been used. They agreed to a
    /// payment that may still go through, not to one that probably has.
    struct UsedMeanwhile: LocalizedError, Equatable {
        let errorDescription: String? = "An earlier payment is no longer unfinished and may have gone through. "
            + "Look at your identities before you pay again."
    }

    /// Records the user's "pay anyway" for every lock the refusal named.
    ///
    /// A lock that is gone, or no longer the one the refusal named, leaves
    /// nothing to agree to, and the others follow: Rust judges the new payment
    /// afresh and refuses it again if it has to. It does not for a used lock,
    /// so that one throws `UsedMeanwhile`, unless the warning said already
    /// that the lock is finished (`shownAsFinished`). Any other error ends it
    /// too: the new payment would only be refused again.
    static func acknowledge(
        _ outPoints: [String],
        shownAsFinished: Set<String>,
        with acknowledge: @MainActor (AssetLockBuiltOutPoint) async throws -> Void
    ) async throws {
        for text in outPoints {
            guard let outPoint = AssetLockBuiltOutPoint(outPointHex: text) else {
                throw PlatformWalletError.invalidParameter("Not an outpoint: \(text)")
            }
            do {
                try await acknowledge(outPoint)
            } catch PlatformWalletError.assetLockAlreadyConsumed {
                guard shownAsFinished.contains(text) else { throw UsedMeanwhile() }
            } catch PlatformWalletError.assetLockNotTracked {
            }
        }
    }
}

/// One lock of a refusal, as the warning shows it.
struct UnfinishedLockWarning: Equatable, Identifiable {
    enum Step: Equatable {
        /// A flow of this app is paying with the lock, so a resume would run
        /// beside it.
        case wait
        /// Rust says a resume takes the lock further.
        case resume
        /// Nothing takes it further from here.
        case none
        /// The list could not be read, so nothing is known about it.
        case unknown
    }

    let outPoint: String
    /// Rust's row, `nil` when it lists the lock as unfinished no longer or
    /// the list could not be read (`.unknown`).
    let row: UnfinishedAssetLocksModel.Row?
    let step: Step

    var id: String { outPoint }

    /// Whether the warning says that the lock is no longer unfinished.
    var saysFinished: Bool { row == nil && step != .unknown }

    /// The locks `refusal` names, with what Rust's list (`rows`) and the
    /// app's running flows (`isRunning`) say about them now. The refusal
    /// carries neither the amount nor what takes a lock further, and its
    /// class names a lock only for a top-up. After a read that failed
    /// (`readFailed`) a missing row does not say that the lock is finished.
    static func warnings(
        for refusal: UnfinishedLockRefusal,
        rows: [UnfinishedAssetLocksModel.Row],
        readFailed: Bool,
        isRunning: (UnfinishedAssetLocksModel.Row) -> Bool
    ) -> [UnfinishedLockWarning] {
        refusal.outPoints.map { outPoint in
            let row = rows.first {
                $0.walletId == refusal.walletId && $0.lock.outPoint.outPointHex == outPoint
            }
            guard let row else {
                return .init(outPoint: outPoint, row: nil, step: readFailed ? .unknown : .none)
            }
            if isRunning(row) { return .init(outPoint: outPoint, row: row, step: .wait) }
            switch row.lock.action {
            case .registerIdentity, .topUpIdentity:
                return .init(outPoint: outPoint, row: row, step: .resume)
            case .registrationSlotTaken, .loadIdentity, .assignRecipient:
                return .init(outPoint: outPoint, row: row, step: .none)
            }
        }
    }

    /// What the lock is for and what the user can do about it.
    func explanation(identityLabel: (Data) -> String) -> String {
        guard let row else {
            guard step != .unknown else {
                return "What it is for could not be read. It may still go through."
            }
            return "No longer unfinished: its payment may have gone through. Look at your identities before "
                + "you pay again."
        }
        let explanation = UnfinishedAssetLockRow.explanation(row.lock, identityLabel: identityLabel)
        guard step == .wait else { return explanation }
        return explanation + " This app is paying with it right now: wait for that to finish."
    }

    /// Whether every lock of the warning is finished, so that nothing is left
    /// to wait for or to resume.
    static func allFinished(_ warnings: [UnfinishedLockWarning]) -> Bool {
        !warnings.isEmpty && warnings.allSatisfy(\.saysFinished)
    }

    /// `finished`: see `allFinished`, here and below.
    static func title(for refusal: UnfinishedLockRefusal, finished: Bool) -> String {
        let one = refusal.outPoints.count == 1
        let payments: String
        switch refusal.payment {
        case .registration: payments = one ? "An earlier registration" : "Earlier registrations"
        case .topUp:
            payments = one ? "An earlier top-up of this identity" : "Earlier top-ups of this identity"
        }
        guard !finished else { return payments + " may have gone through" }
        return payments + (one ? " is unfinished" : " are unfinished")
    }

    static func consequence(finished: Bool) -> String {
        finished
            ? "This payment was not sent. If the earlier one went through, a new one pays a second time."
            : "Nothing was sent. An unfinished payment may still go through, and then a new one pays a second time."
    }

    /// What to do where the refused registration can only be looked at.
    static func guidance(finished: Bool) -> String {
        finished
            ? "If the identity is still missing, create it again."
            : "Resume it under Resumable Registrations on the Identities tab. To pay anyway, create the "
                + "identity again: this warning then offers it."
    }
}
