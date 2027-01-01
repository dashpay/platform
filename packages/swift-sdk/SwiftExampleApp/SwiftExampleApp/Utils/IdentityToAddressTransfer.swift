import Foundation
import SwiftDashSDK

/// What a person typed to send an identity's credits to a Platform address,
/// read for `TransferCreditsToAddressView`.
///
/// Only the form is read here: Rust decodes the address, and decides which
/// address types the network credits, the smallest amount and the fee when the
/// transfer is submitted.
struct IdentityToAddressTransferInput: Equatable {
    /// A complete transfer, ready to submit.
    struct Request: Equatable {
        /// The storage bytes of the address to credit.
        let recipient: Data
        let credits: UInt64
    }

    /// Why the typed amount cannot be sent.
    enum AmountProblem: Equatable {
        case notAnAmount
        case aboveBalance

        var message: String {
            switch self {
            case .notAnAmount: return "Enter an amount above zero, with at most 11 decimals."
            case .aboveBalance: return "Amount exceeds this identity's balance."
            }
        }
    }

    var recipientText = ""
    var amountText = ""
    /// Why the wallet offered no address of its own, once asked.
    private(set) var ownAddressNotice: String?

    /// Replace the recipient with Rust's answer to which of the wallet's own
    /// addresses to receive at. The earlier recipient goes as soon as the
    /// wallet is asked, so none stays ready to send when it offers no address.
    mutating func useOwnAddress(_ answer: OwnFundingRecipient<String>) {
        recipientText = ""
        ownAddressNotice = nil
        switch answer {
        case .asking:
            break
        case .postQuantum(let address):
            recipientText = address
        case .classical:
            // The wallet picks its classical address, and no SDK call returns
            // that pick, so this names the screen that shows one.
            ownAddressNotice = "This network has no post-quantum Platform addresses yet. "
                + "Copy this wallet's address from Receive → Platform."
        case .unavailable(let message, _):
            ownAddressNotice = "The wallet has no address to offer: \(message)"
        }
    }

    /// The storage bytes of the typed address, `nil` when the text names no
    /// Platform address on `network`.
    func recipient(on network: Network) -> Data? {
        PlatformRecipientInput.storageBytesOfFullAddress(from: recipientText, network: network)
    }

    /// Whether to say that the typed text is no address: not while it is empty.
    func hasRecipientProblem(on network: Network) -> Bool {
        !Self.isBlank(recipientText) && recipient(on: network) == nil
    }

    /// The typed DASH amount in credits, `nil` when it is not one above zero.
    func credits(locale: Locale = .current) -> UInt64? {
        KeyLimitsFormatting.credits(fromDash: amountText, locale: locale).flatMap { $0 > 0 ? $0 : nil }
    }

    /// What to say about the typed amount; nothing while it is empty.
    /// `balance` is the identity's balance as this device last read it.
    func amountProblem(balance: Int64, locale: Locale = .current) -> AmountProblem? {
        guard !Self.isBlank(amountText) else { return nil }
        guard let credits = credits(locale: locale) else { return .notAnAmount }
        return credits > UInt64(max(balance, 0)) ? .aboveBalance : nil
    }

    /// The transfer to submit, `nil` while an input is missing or has a problem.
    func request(on network: Network, balance: Int64, locale: Locale = .current) -> Request? {
        guard amountProblem(balance: balance, locale: locale) == nil,
              let credits = credits(locale: locale),
              let recipient = recipient(on: network)
        else { return nil }
        return Request(recipient: recipient, credits: credits)
    }

    private static func isBlank(_ text: String) -> Bool {
        text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }
}

/// The running or failed payment of each identity, for one kind of payment
/// an identity's form sends.
///
/// It outlives the sheet that started it: after a payment that may have gone
/// through, the user closes the sheet to check the balance, and a sheet opened
/// again must not offer a second payment. Such a failure stays until the user
/// releases it (`ReleasePaymentHoldButton`) or the app restarts.
///
/// Each kind has its own slots, so a held transfer does not stop a withdrawal,
/// nor a held withdrawal a transfer.
@MainActor
final class IdentityPaymentSlots: ObservableObject {
    /// Transfers to a Platform address (`TransferCreditsToAddressView`).
    static let transfersToAddress = IdentityPaymentSlots()
    /// Withdrawals to a Core address (`WithdrawCreditsView`).
    static let withdrawals = IdentityPaymentSlots()

    @Published private var running: Set<Data> = []
    @Published private var failures: [Data: PaymentFailure] = [:]
    /// The Core transaction of a failed payment, where it has one.
    private var transactions: [Data: Data] = [:]

    func isRunning(_ identityId: Data) -> Bool { running.contains(identityId) }

    func failure(of identityId: Data) -> PaymentFailure? { failures[identityId] }

    /// The transaction to look for while the payment holds its slot.
    func heldTransaction(of identityId: Data) -> Data? {
        failures[identityId]?.holdsSlot == true ? transactions[identityId] : nil
    }

    /// Whether a new payment may start: none runs, and none that may have
    /// gone through waits to be checked.
    func permitsPayment(from identityId: Data) -> Bool {
        !isRunning(identityId) && PaymentFailure.permitsFreshPayment(after: failures[identityId])
    }

    /// Reserve the identity for a payment; `false` when it may not start.
    /// Follow with `succeed` or `fail`.
    func begin(_ identityId: Data) -> Bool {
        guard permitsPayment(from: identityId) else { return false }
        failures[identityId] = nil
        running.insert(identityId)
        return true
    }

    func succeed(_ identityId: Data) {
        running.remove(identityId)
    }

    /// End the payment with `error`, and keep it when it is an SDK error.
    func fail(_ identityId: Data, error: Error, transaction: Data? = nil) {
        running.remove(identityId)
        transactions[identityId] = transaction
        failures[identityId] = PaymentFailure.ofPayment(error)
    }

    /// Drop a failure that sent nothing: it spoke for inputs that changed.
    func clearSettledFailure(of identityId: Data) {
        guard let failure = failures[identityId], !failure.holdsSlot else { return }
        failures[identityId] = nil
    }

    /// The user checked the payment that may have gone through.
    func release(_ identityId: Data) {
        failures[identityId] = nil
    }
}
