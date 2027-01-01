import Foundation
import SwiftDashSDK

/// What the Signed Payment screen asks the wallet to build.
struct SignedPaymentRequest: Equatable, Sendable {
    let address: String
    let amountDuffs: UInt64
    /// The text of an OP_RETURN output after the payment; empty for none.
    var opReturnText = ""
    var preservesOutputOrder = false
    var sendsChangeToFirstInput = false

    /// The plain payment is the SDK's one call; anything else needs its builder.
    var isPlain: Bool { opReturnText.isEmpty && !preservesOutputOrder && !sendsChangeToFirstInput }
}

/// A payment that is signed and not sent, and the two things to do with it.
struct SignedPayment {
    /// What was signed, whatever the form holds by now.
    let request: SignedPaymentRequest
    let txid: String
    let feeDuffs: UInt64
    let rawTransaction: Data
    let broadcast: @Sendable () async throws -> String
    let release: @Sendable () async throws -> Void
}

/// The signed payment of one wallet: built now, and broadcast or released
/// later (CORE-39, CORE-40).
///
/// It is kept outside the screen, one for each wallet, because the coins of a
/// signed payment stay reserved until it is broadcast or released, and because
/// a broadcast whose outcome is unknown must not be forgotten by leaving the
/// screen. It lasts as long as the app's process, as the reservation does.
@MainActor
final class SignedPaymentModel: ObservableObject {
    enum Stage: Equatable {
        case none
        case signed
        case released
        case sent
        /// The broadcast sent nothing and used the payment up.
        case notSent
        /// The broadcast may have reached the network.
        case unconfirmed
    }

    enum Work: Equatable { case building, broadcasting, releasing }

    @Published private(set) var payment: SignedPayment?
    @Published private(set) var stage = Stage.none
    @Published private(set) var work: Work?
    @Published private(set) var errorText: String?
    /// Blocks a new payment until the person confirmed what became of this one.
    @Published private(set) var failure: PaymentFailure?

    private static var byWallet: [Data: SignedPaymentModel] = [:]

    /// The signed payment of a wallet, the same object each time.
    static func of(_ walletId: Data) -> SignedPaymentModel {
        if let model = byWallet[walletId] { return model }
        let model = SignedPaymentModel()
        byWallet[walletId] = model
        return model
    }

    /// Forget the signed payment of a deleted wallet, and give its coins back:
    /// the same wallet imported again has the same id. One that may have been
    /// sent stays, since the imported wallet could pay a second time.
    /// Work still running is waited for first, by the work itself.
    static func forget(_ walletId: Data) async {
        guard let model = byWallet[walletId] else { return }
        model.walletWasDeleted = true
        await model.forgetIfWalletWasDeleted()
    }

    private var walletWasDeleted = false

    private func forgetIfWalletWasDeleted() async {
        guard walletWasDeleted, work == nil else { return }
        walletWasDeleted = false
        guard failure == nil else { return }
        if let entry = Self.byWallet.first(where: { $0.value === self }) { Self.byWallet[entry.key] = nil }
        if stage == .signed { await release() }
    }

    private func run(_ kind: Work, _ body: () async -> Void) async {
        work = kind
        errorText = nil
        await body()
        work = nil
        await forgetIfWalletWasDeleted()
    }

    /// A signed payment is broadcast or released before the next is built.
    var canBuild: Bool {
        work == nil && stage != .signed && PaymentFailure.permitsFreshPayment(after: failure)
    }

    /// Also offered after a broadcast and a release: the payment is used up
    /// then, and the wallet refuses it without sending anything.
    var canBroadcast: Bool {
        work == nil && payment != nil && [.signed, .released, .sent].contains(stage)
    }

    var canRelease: Bool {
        work == nil && payment != nil && [.signed, .released].contains(stage)
    }

    var statusText: String {
        switch work {
        case .building: return "Signing…"
        case .broadcasting: return "Broadcasting…"
        case .releasing: return "Releasing…"
        case nil: break
        }
        switch stage {
        case .none: return "No signed payment"
        case .signed: return "Signed, not sent. Its coins are reserved."
        case .released: return "Released. Its coins can be spent again."
        case .sent: return "Broadcast"
        case .notSent: return "Not sent. Build the payment again."
        case .unconfirmed: return failure?.message ?? "The broadcast is not confirmed."
        }
    }

    func build(_ perform: @escaping () async throws -> SignedPayment) async {
        guard canBuild else { return }
        await run(.building) {
            do {
                payment = try await perform()
                stage = .signed
            } catch {
                // Building sends nothing.
                payment = nil
                stage = .none
                errorText = "Nothing was signed. \(error.localizedDescription)"
            }
        }
    }

    func broadcast() async {
        guard canBroadcast, let payment else { return }
        let wasSigned = stage == .signed
        await run(.broadcasting) {
            do {
                _ = try await payment.broadcast()
                stage = .sent
            } catch {
                guard wasSigned else {
                    errorText = "Refused. \(error.localizedDescription)"
                    return
                }
                let failure = PaymentFailure(error)
                self.failure = failure.holdsSlot ? failure : nil
                stage = failure.holdsSlot ? .unconfirmed : .notSent
                errorText = failure.holdsSlot ? nil : failure.message
            }
        }
    }

    func release() async {
        guard canRelease, let payment else { return }
        await run(.releasing) {
            do {
                try await payment.release()
                stage = .released
            } catch {
                errorText = "The coins could not be released: \(error.localizedDescription)"
            }
        }
    }

    /// The person checked the history and confirmed it.
    func releaseHold() {
        guard work == nil else { return }
        failure = nil
        payment = nil
        errorText = nil
        stage = .none
    }
}

extension ManagedPlatformWallet {
    /// Sign `request` and reserve its coins, off the main thread. Nothing is
    /// broadcast.
    func signPayment(_ request: SignedPaymentRequest, network: Network) async throws -> SignedPayment {
        try await Task.detached(priority: .userInitiated) { [self] in
            let signed: SignedCoreTransaction
            if request.isPlain {
                signed = try buildSignedPayment(
                    recipients: [(address: request.address, amountDuffs: request.amountDuffs)],
                    network: network)
            } else {
                let builder = try CoreTransactionBuilder(network: network)
                try builder.addOutput(address: request.address, amountDuffs: request.amountDuffs)
                if !request.opReturnText.isEmpty {
                    try builder.addOpReturn(Data(request.opReturnText.utf8))
                }
                if request.preservesOutputOrder { try builder.preserveOutputOrder() }
                if request.sendsChangeToFirstInput { try builder.changeToFirstInput() }
                signed = try builder.finalizeSignedPayment(
                    wallet: self, accountType: .allSpendable, accountIndex: 0)
            }
            let held = HeldPayment(wallet: self, transaction: signed)
            return SignedPayment(
                request: request,
                txid: signed.txidHex,
                feeDuffs: signed.feeDuffs,
                rawTransaction: signed.rawTxBytes,
                broadcast: { try await held.broadcast() },
                release: { try await held.release() })
        }.value
    }
}

/// The one owner of the SDK's signed transaction, which is not thread safe:
/// the actor runs its calls one at a time.
private actor HeldPayment {
    private let wallet: ManagedPlatformWallet
    private let transaction: SignedCoreTransaction

    init(wallet: ManagedPlatformWallet, transaction: sending SignedCoreTransaction) {
        self.wallet = wallet
        self.transaction = transaction
    }

    func broadcast() throws -> String { try wallet.broadcastSigned(transaction) }
    func release() throws { try wallet.releaseReservation(transaction) }
}
