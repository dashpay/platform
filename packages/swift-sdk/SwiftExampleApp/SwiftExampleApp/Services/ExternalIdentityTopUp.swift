import Foundation
import SwiftDashSDK

/// A top-up of an identity this wallet need not hold, from a new Core asset
/// lock, as the user asked for it.
struct ExternalTopUpRequest: Equatable {
    let identityId: Data
    let amountDuffs: UInt64
    let accountIndex: UInt32
    /// The highest Core miner fee the lock may pay, nil for no limit.
    let maxFeeDuffs: UInt64?

    /// Nil while the form is not complete. A digit beyond one duff is not
    /// rounded away: the amount then does not read.
    init?(identityId: Data?, amount: String, accountIndex: UInt32?, maxFee: String) {
        guard let identityId, identityId.count == 32, let accountIndex,
              let amountDuffs = Self.duffs(amount), amountDuffs > 0 else { return nil }
        let maxFee = maxFee.trimmingCharacters(in: .whitespacesAndNewlines)
        if maxFee.isEmpty {
            maxFeeDuffs = nil
        } else {
            guard let duffs = Self.duffs(maxFee) else { return nil }
            maxFeeDuffs = duffs
        }
        self.identityId = identityId
        self.amountDuffs = amountDuffs
        self.accountIndex = accountIndex
    }

    private static func duffs(_ text: String) -> UInt64? {
        hasDigitsBeyondPrecision(text, decimals: 8) ? nil : parseTokenAmount(text, decimals: 8)
    }
}

/// The state of the form that tops up someone else's identity. The wallet calls
/// come in as closures, so the steps are tested without the native library.
///
/// The wallet decides whether a top-up may start: it refuses a second one of
/// the same identity while the lock of an earlier one is unfinished, also after
/// a restart.
@MainActor
final class ExternalIdentityTopUp: ObservableObject {
    enum Phase: Equatable {
        case editing
        case running
        /// The identity's proved balance after the top-up, in credits.
        case done(newBalance: UInt64)
        /// Nothing was sent because an earlier top-up of the identity is unfinished.
        case refused(ExternalTopUpRequest, UnfinishedLockRefusal)
        case failed(PaymentFailure)
    }

    @Published private(set) var phase: Phase = .editing

    var canStart: Bool {
        switch phase {
        case .editing, .refused: return true
        case .failed(let failure): return PaymentFailure.permitsFreshPayment(after: failure)
        case .running, .done: return false
        }
    }

    func topUp(
        _ request: ExternalTopUpRequest, walletId: Data, _ call: @MainActor () async throws -> UInt64
    ) async {
        guard canStart else { return }
        phase = .running
        do {
            phase = .done(newBalance: try await call())
        } catch PlatformWalletError.unfinishedAssetLocks(let outPoints, _) {
            phase = .refused(
                request, UnfinishedLockRefusal(payment: .topUp, walletId: walletId, outPoints: outPoints))
        } catch {
            phase = .failed(PaymentFailure(error))
        }
    }

    /// Finishes the earlier top-up instead. After a failure the warning is back,
    /// with the reason, as paying anyway stays possible.
    func resume(_ call: @MainActor () async throws -> UInt64) async -> String? {
        guard case .refused(let request, let refusal) = phase else { return nil }
        phase = .running
        do {
            phase = .done(newBalance: try await call())
            return nil
        } catch {
            phase = .refused(request, refusal)
            return PaymentFailure(error).message
        }
    }

    /// The user checked the payment in the history, or reads the refusal no more.
    func release() {
        guard case .failed = phase else { return }
        phase = .editing
    }
}
