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

    /// Records the user's "pay anyway" for every lock the refusal named.
    ///
    /// A lock used meanwhile, or no longer the one the refusal named, leaves
    /// nothing to agree to, and the others follow: Rust judges the new payment
    /// afresh and refuses it again if it has to. Any other error ends it: the
    /// new payment would only be refused again.
    static func acknowledge(
        _ outPoints: [String],
        with acknowledge: @MainActor (AssetLockBuiltOutPoint) async throws -> Void
    ) async throws {
        for text in outPoints {
            guard let outPoint = AssetLockBuiltOutPoint(outPointHex: text) else {
                throw PlatformWalletError.invalidParameter("Not an outpoint: \(text)")
            }
            do {
                try await acknowledge(outPoint)
            } catch PlatformWalletError.assetLockAlreadyConsumed {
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

    static func title(for refusal: UnfinishedLockRefusal) -> String {
        let one = refusal.outPoints.count == 1
        switch refusal.payment {
        case .registration:
            return one ? "An earlier registration is unfinished" : "Earlier registrations are unfinished"
        case .topUp:
            return one
                ? "An earlier top-up of this identity is unfinished"
                : "Earlier top-ups of this identity are unfinished"
        }
    }

    static let consequence = "Nothing was sent. An unfinished payment may still go through, and then a new one "
        + "pays a second time."
}
