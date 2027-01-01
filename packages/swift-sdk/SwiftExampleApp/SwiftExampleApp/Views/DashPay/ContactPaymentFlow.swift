import Foundation
import SwiftDashSDK

/// What the sheet shows of a payment the wallet signed and has not sent.
protocol SignedContactPayment: AnyObject {
    var amountDuffs: UInt64 { get }
    var feeDuffs: UInt64 { get }
    var totalDuffs: UInt64 { get }
    var txid: Data { get }
}

extension PreparedDashPayPayment: SignedContactPayment {}

extension IdentityPaymentSlots {
    /// Core payments to a DashPay contact, by `contactPaymentSlot`.
    static let contactPayments = IdentityPaymentSlots()

    /// One slot for each contact of an identity: a payment that may have gone
    /// through holds off the next one to the same contact, and no other.
    static func contactPaymentSlot(from identityId: Data, to contactId: Data) -> Data { identityId + contactId }
}

/// A Core payment to a contact in two steps: the wallet signs it, the user reads
/// the exact fee, and only then it is sent or dropped. The wallet calls come in
/// as closures, so the steps are tested without the native library.
///
/// The wallet holds the coins of a signed payment, so it is always sent or
/// dropped: `leave` drops one the user walked away from.
@MainActor
final class ContactPaymentFlow<Payment: SignedContactPayment>: ObservableObject {
    struct Actions {
        /// `ManagedPlatformWallet.prepareDashPayPayment`.
        var sign: @MainActor (UInt64) async throws -> Payment
        /// `ManagedPlatformWallet.sendPreparedDashPayPayment`.
        var send: @MainActor (Payment) async throws -> Void
        /// `ManagedPlatformWallet.abandonPreparedDashPayPayment`.
        var drop: @MainActor (Payment) async throws -> Void
    }

    enum Phase {
        case editing
        case signing
        case signed(Payment)
        case sending(Payment)
        case sent(txid: Data)
    }

    @Published private(set) var phase: Phase = .editing
    /// Why the last step did not go through, nil after one that did.
    @Published private(set) var problem: String?
    /// The transaction of a payment that may have gone through, to look for.
    @Published private(set) var unsettledTxid: Data?

    private let slots: IdentityPaymentSlots
    private let slot: Data

    init(slot: Data, slots: IdentityPaymentSlots? = nil) {
        self.slot = slot
        self.slots = slots ?? .contactPayments
    }

    var isBusy: Bool {
        switch phase {
        case .signing, .sending: return true
        case .editing, .signed, .sent: return false
        }
    }

    var isEditing: Bool {
        if case .editing = phase { return true }
        return false
    }

    /// The signed payment, while it waits for the user or is sent.
    var payment: Payment? {
        switch phase {
        case .signed(let payment), .sending(let payment): return payment
        case .editing, .signing, .sent: return nil
        }
    }

    /// Signs a payment of `amountDuffs`. Nothing is sent, whatever comes of it.
    func sign(_ amountDuffs: UInt64, _ actions: Actions) async {
        guard isEditing, slots.permitsPayment(from: slot) else { return }
        phase = .signing
        problem = nil
        do {
            phase = .signed(try await actions.sign(amountDuffs))
        } catch {
            problem = "Nothing was sent. \(PlatformRefusalText.detail(for: error))"
            phase = .editing
        }
    }

    /// Sends the payment that is shown, once.
    func send(_ actions: Actions) async {
        guard case .signed(let payment) = phase, slots.begin(slot) else { return }
        phase = .sending(payment)
        problem = nil
        do {
            try await actions.send(payment)
            slots.succeed(slot)
            phase = .sent(txid: payment.txid)
        } catch {
            slots.fail(slot, error: error)
            let failure = slots.failure(of: slot)
            problem = failure?.message ?? error.localizedDescription
            unsettledTxid = failure?.holdsSlot == true ? payment.txid : nil
            phase = .editing
        }
    }

    /// Drops the payment that is shown, which gives its coins back.
    func drop(_ actions: Actions) async {
        guard case .signed(let payment) = phase else { return }
        phase = .editing
        do {
            try await actions.drop(payment)
        } catch {
            problem = "The coins of the dropped payment could not be given back yet: \(error.localizedDescription)"
        }
    }

    /// The user checked the payment that may have gone through.
    func release() {
        slots.release(slot)
        problem = nil
        unsettledTxid = nil
    }
}
