import Foundation
import SwiftDashSDK
import SwiftUI

/// What the wallet last said of the private payments an identity received
/// (`PlatformWalletManager.receivedShieldedPayments`). A busy wallet keeps the
/// last answer, to read again, but no failure before it; any other failure takes
/// the place of the answer.
struct ReceivedPaymentsRead: Equatable {
    private(set) var received: ReceivedShieldedPayments?
    private(set) var failure: String?
    private(set) var isBusy = false

    mutating func apply(_ result: Result<ReceivedShieldedPayments, Error>) {
        switch result {
        case .success(let received):
            self = ReceivedPaymentsRead(received: received)
        case .failure(let error):
            if case .shieldedBalanceBusy? = error as? PlatformWalletError {
                isBusy = true
                failure = nil
            } else {
                self = ReceivedPaymentsRead(failure: error.localizedDescription)
            }
        }
    }

    /// Said while the wallet is busy: there is no answer yet, or the last one can be
    /// out of date.
    var busyText: String? { isBusy ? ShieldedTipBalanceState.busyNote : nil }

    /// Whether a payment can be missing from the page of a contact because the
    /// wallet cannot name whose address it was paid to. The contact requests tell.
    var missesAContact: Bool { received.map { $0.isEstablished && !$0.isEveryContactKnown } ?? false }

    /// Whether the page of a contact has every private payment, so that it can say
    /// that there is none. An answer that a busy wallet left standing does not speak
    /// for what arrived since.
    var hasEveryPayment: Bool {
        !isBusy && (received.map { $0.isEstablished && $0.isEveryContactKnown } ?? false)
    }

    /// What the page of a contact can miss of the private payments, nil when nothing is.
    var note: String? {
        if let failure { return "Private payments could not be read: \(failure)" }
        if received?.isEstablished == false {
            return "Private payments are not known yet. A shielded sync reads them."
        }
        if missesAContact { return PrivatePaymentTexts.unknownContact }
        return nil
    }
}

private struct ReceivedPaymentsReader: ViewModifier {
    let identity: PersistentIdentity
    let reload: Int
    @Binding var read: ReceivedPaymentsRead

    @EnvironmentObject private var walletManager: PlatformWalletManager
    /// The one read of the contact requests, whichever screen started it: they tell
    /// whose address a payment was paid to.
    @ObservedObject private var requests = ContactRequestReads.shared
    @State private var syncs = 0
    /// The identity that `read` is of.
    @State private var readIdentity: Data?

    private struct Inputs: Equatable {
        let walletId: Data?
        let identityId: Data
        let requests: ContactRequestReads.State
        /// Before the wallet is bound there is nothing to read yet.
        let isBound: Bool
        let reload: Int
        let syncs: Int
    }

    private var walletId: Data? { identity.wallet?.walletId }

    private var inputs: Inputs {
        Inputs(
            walletId: walletId, identityId: identity.identityId,
            requests: requests.state(of: identity.persistentModelID),
            isBound: walletManager.isShieldedBound(walletId: walletId), reload: reload, syncs: syncs)
    }

    func body(content: Content) -> some View {
        content
            .task(id: inputs) { await readUntilSettled() }
            .onReceive(walletManager.$lastShieldedSyncEvent) { event in
                guard let walletId, ShieldedSyncEventScope.covers(event, walletId: walletId) else { return }
                syncs += 1
            }
    }

    /// Reads, and again after a pause while the wallet is busy. A newer trigger
    /// cancels the task, and a cancelled one applies nothing.
    private func readUntilSettled() async {
        let (walletId, identityId) = (walletId, identity.identityId)
        // One identity's payments never stand for another's
        if readIdentity != identityId { read = ReceivedPaymentsRead() }
        readIdentity = identityId
        guard let walletId else { return }
        repeat {
            let result: Result<ReceivedShieldedPayments, Error>
            do {
                result = .success(
                    try await walletManager.receivedShieldedPayments(walletId: walletId, identityId: identityId))
            } catch {
                result = .failure(error)
            }
            guard !Task.isCancelled else { return }
            read.apply(result)
            if read.isBusy { try? await Task.sleep(for: ShieldedTipBalanceState.busyRetryDelay) }
        } while read.isBusy && !Task.isCancelled
    }
}

extension View {
    /// Keeps `read` at the private payments `identity` received: read when the view
    /// appears, after each shielded sync of its wallet, when its contact requests
    /// were read and when `reload` changes.
    func readsReceivedPayments(
        of identity: PersistentIdentity, reload: Int = 0, into read: Binding<ReceivedPaymentsRead>
    ) -> some View {
        modifier(ReceivedPaymentsReader(identity: identity, reload: reload, read: read))
    }
}

/// One payment on a contact's page: on the Core chain, or a private one the
/// identity received.
enum ContactPayment: Identifiable {
    case core(PersistentDashpayPayment)
    case received(ReceivedShieldedPayment)

    var id: String {
        switch self {
        case .core(let payment): return payment.txid
        case .received(let payment): return "private-" + payment.noteCommitment.toHexString()
        }
    }

    /// Nil when it is not known.
    var date: Date? {
        switch self {
        case .core(let payment): return payment.createdAt
        case .received(let payment): return payment.firstSeen
        }
    }
}

/// The payments with `contactId`, newest first: those on the Core chain, and the
/// private ones paid to the address this contact was given. One whose date is
/// not known, as on a restored wallet, comes last.
func contactPayments(
    core: [PersistentDashpayPayment], received: ReceivedShieldedPayments?, contactId: Data
) -> [ContactPayment] {
    let privately = (received?.payments ?? []).filter { $0.paidTo == .ofContact(contactId) }
    return (core.map(ContactPayment.core) + privately.map(ContactPayment.received))
        .sorted { ($0.date ?? .distantPast) > ($1.date ?? .distantPast) }
}

extension ReceivedShieldedPayments {
    /// Whether the wallet left a payment out, of the list and of the sum of what
    /// contacts paid: it cannot name its contact, and without the proof of the
    /// account nothing else says that it is the identity's.
    var leavesPaymentsOut: Bool { isEstablished && !isAccountProved && !isEveryContactKnown }
}

/// Offers the read of the contact requests where a payment has no known contact.
struct ReadRequestsButton: View {
    let identity: PersistentIdentity
    let identifier: String

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @ObservedObject private var reads = ContactRequestReads.shared

    var body: some View {
        if let read = Self.title(for: reads.state(of: identity.persistentModelID)) {
            Button(read) {
                Task { await refreshContactRequests(of: identity, walletManager: walletManager) }
            }
            .font(.caption)
            .accessibilityIdentifier(identifier)
        }
    }

    /// Also after a read that went to the end: another device can have given the contact
    /// a new address since. Nil while one runs.
    static func title(for state: ContactRequestReads.State) -> String? {
        state == .complete ? "Read again" : state.control(isListEmpty: true)
    }
}

/// The words about private payments that several screens use.
enum PrivatePaymentTexts {
    /// Shown where one can be missing because the wallet cannot name its contact.
    static let unknownContact = "Private payments may be missing here: at least one arrived at an address this "
        + "identity gave a contact, and the contact requests read so far do not say which."

    /// What contacts paid privately and is not spent. Never less than it is without
    /// saying so.
    static func fromContacts(_ received: ReceivedShieldedPayments) -> String {
        let credits = received.unspentFromContacts
        guard received.isEstablished, !received.leavesPaymentsOut || credits > 0 else { return "Not known yet" }
        return (received.leavesPaymentsOut ? "At least " : "") + formatCreditsAsDash(credits)
    }

    static let needsOthers = "This is not more than the fee of a private payment, so it cannot be spent on "
        + "its own."
    static let sentPrivately = "Private payments you sent are listed in Shielded Activity only."
}

/// Where a received private payment arrived, for a row of Shielded Activity.
struct PrivatePaymentOrigin: Equatable {
    let paidTo: PaidShieldedAddress
    /// The identity that received it.
    let identityName: String
    /// The contact, empty where `paidTo` names none.
    let contactName: String

    /// It says whose address was paid. That is not who paid: anyone who knows the
    /// address can.
    var text: String {
        switch paidTo {
        case .ofContact:
            return "At the private address \(identityName) gave \(contactName)"
        case .ofUnknownContact:
            return "At a private address \(identityName) gave a contact. The contact requests read so far do "
                + "not say which."
        case .other:
            return "At the private address of \(identityName)"
        }
    }
}

/// The origin of each private payment that `identities` (id to name) received, by
/// its note commitment. An identity that cannot be read is left out. A busy wallet
/// fails the whole read, to be made again.
@MainActor
func privatePaymentOrigins(
    of identities: [Data: String], read: @MainActor (Data) async throws -> ReceivedShieldedPayments,
    contactName: @MainActor (_ identityId: Data, _ contactId: Data) -> String
) async throws -> [Data: PrivatePaymentOrigin] {
    var origins: [Data: PrivatePaymentOrigin] = [:]
    for (identityId, identityName) in identities {
        do {
            var names: [Data: String] = [:]
            for payment in try await read(identityId).payments {
                var name = ""
                if case .ofContact(let contactId) = payment.paidTo {
                    name = names[contactId] ?? contactName(identityId, contactId)
                    names[contactId] = name
                }
                origins[payment.noteCommitment] = PrivatePaymentOrigin(
                    paidTo: payment.paidTo, identityName: identityName, contactName: name)
            }
        } catch {
            if case .shieldedBalanceBusy? = error as? PlatformWalletError { throw error }
            SDKLogger.error("Could not read the private payments of an identity: \(error.localizedDescription)")
        }
    }
    return origins
}

extension [Data: PrivatePaymentOrigin] {
    /// The origin of the payment that a Shielded Activity row stands for, by its
    /// kind and its concatenated note commitments; nil for any other row. One that
    /// an older version made of several payments has an origin only where that of each
    /// is known and they all have the same.
    func origin(kindTag: Int, noteCmxs: Data) -> PrivatePaymentOrigin? {
        guard kindTag == 2 else { return nil }
        let bytes = Data(noteCmxs)
        let origins = stride(from: 0, to: bytes.count, by: 32)
            .map { self[bytes.subdata(in: $0..<Swift.min($0 + 32, bytes.count))] }
        guard let first = origins.first, origins.allSatisfy({ $0 == first }) else { return nil }
        return first
    }
}

/// A payment to the private address a contact was given, on the contact's page.
struct PrivatePaymentRow: View {
    let payment: ReceivedShieldedPayment

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: "lock.circle.fill")
                .foregroundColor(.green)
            VStack(alignment: .leading, spacing: 2) {
                Text("Received privately")
                    .font(.subheadline)
                    .fontWeight(.medium)
                Text(payment.firstSeen.map { "Seen \(AppDate.formatted($0))" } ?? "Date not known")
                    .font(.caption2)
                    .foregroundColor(.secondary)
                if payment.needsOthersToSpend, !payment.isSpent {
                    Text(PrivatePaymentTexts.needsOthers)
                        .font(.caption2)
                        .foregroundColor(.secondary)
                }
            }
            Spacer()
            VStack(alignment: .trailing, spacing: 2) {
                Text(formatCreditsAsDash(payment.credits))
                    .font(.subheadline.monospacedDigit())
                    .fontWeight(.semibold)
                // Not said of the others that they are not: a payment that is not
                // settled may be spending one
                if payment.isSpent {
                    Text("Spent")
                        .font(.caption2)
                        .foregroundColor(.secondary)
                }
            }
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("dashpay.detail.privatePayment")
    }
}
