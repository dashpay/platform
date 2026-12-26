import Combine
import Foundation

/// Each wallet's shielded transfer that runs, or that may have gone through.
///
/// Not state of the Send form: after an uncertain transfer the user closes the
/// form to check it, and the wallet does not refuse a second transfer to the
/// same address. So no form of that wallet offers one, whichever screen opened
/// it, until the user releases the first (`ReleasePaymentHoldButton`) or the app
/// restarts.
@MainActor
final class ShieldedTransfers: ObservableObject {
    static let shared = ShieldedTransfers()

    private enum State {
        case running
        /// The failure holds its slot (`PaymentFailure.holdsSlot`).
        case held(PaymentFailure)
    }

    @Published private var states: [Data: State] = [:]

    func isRunning(_ walletId: Data) -> Bool {
        if case .running? = states[walletId] { return true }
        return false
    }

    /// Why no other transfer may start, once one ended uncertain.
    func failure(of walletId: Data) -> PaymentFailure? {
        if case .held(let failure)? = states[walletId] { return failure }
        return nil
    }

    func permitsTransfer(from walletId: Data) -> Bool { states[walletId] == nil }

    /// Runs `transfer` as the only one of `walletId`. Returns false, without
    /// running it, while another one runs or may have gone through.
    func run(from walletId: Data, _ transfer: () async throws -> Void) async throws -> Bool {
        guard permitsTransfer(from: walletId) else { return false }
        states[walletId] = .running
        do {
            try await transfer()
        } catch {
            let failure = PaymentFailure.ofPayment(error)
            states[walletId] = failure?.holdsSlot == true ? failure.map(State.held) : nil
            throw error
        }
        states[walletId] = nil
        return true
    }

    /// The user checked the transfer that may have gone through.
    func release(_ walletId: Data) {
        guard failure(of: walletId) != nil else { return }
        states[walletId] = nil
    }
}
