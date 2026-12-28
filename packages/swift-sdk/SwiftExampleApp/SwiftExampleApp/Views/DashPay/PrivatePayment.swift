import Foundation
import SwiftDashSDK
import SwiftData
import SwiftUI

/// A recipient that the Send form shows by name and does not let the user
/// change: a contact, at the private address of their latest request.
struct FixedShieldedRecipient: Identifiable {
    let id = UUID()
    let name: String
    /// As it was when the form was opened.
    let address: String
    /// The address stored for the contact now, nil when there is none.
    let latest: @MainActor () -> String?

    static let outdatedMessage = "This contact has given a newer private address since this screen was "
        + "opened, so nothing was sent. Open it again to pay the new one."

    static let belowFeeHint = "This is less than the fee of a private payment, so the contact cannot "
        + "spend it on its own."

    /// Why `address` is not to be paid any more, nil while it is the latest.
    @MainActor
    func refusal() -> String? {
        guard let now = latest() else { return "Nothing was sent. \(PrivatePaymentOffer.noAddress.text)" }
        return now == address ? nil : Self.outdatedMessage
    }
}

/// The private address that `contactId` gave `identityId` in their latest
/// request, as it is stored at this moment: a new context reads the store, and
/// no copy of the row that a view holds.
@MainActor
func storedPrivateAddress(
    in container: ModelContainer, of contactId: Data, givenTo identityId: Data, network: Network
) -> String? {
    var descriptor = FetchDescriptor<PersistentDashpayContactRequest>(
        predicate: #Predicate {
            $0.ownerIdentityId == identityId && $0.contactIdentityId == contactId && !$0.isOutgoing
        })
    descriptor.fetchLimit = 1
    let request = try? ModelContext(container).fetch(descriptor).first
    return request?.contactShieldedAddress.flatMap {
        DashPayProfile.paymentAddressString(kind: .shielded, bytes: $0, network: network)
    }
}

/// What a contact's page offers for a payment to their private address.
enum PrivatePaymentOffer: Equatable {
    case pay
    case noAddress
    /// The contact requests were not read to the end since the app started. The
    /// contact may have rotated meanwhile, so the stored address is not paid.
    case unread(ContactRequestReads.State)

    init(reads: ContactRequestReads.State, hasAddress: Bool) {
        if reads == .complete {
            self = hasAddress ? .pay : .noAddress
        } else {
            self = .unread(reads)
        }
    }

    var text: String {
        switch self {
        case .pay:
            return "Paid from this wallet's shielded balance to the private address this contact gave you."
        case .noAddress:
            return "This contact gave no private address, so it cannot be paid privately."
        case .unread(.notRead):
            return "Not read yet. This contact's private address is read with the contact requests, and "
                + "that has not happened since the app was started."
        case .unread(let state):
            return state.text(isListEmpty: true) ?? ""
        }
    }

    /// What stands in place of **Send Dash**, nil where that stands.
    /// `received` is the wallet's answer of the contact's latest request, by which it
    /// refuses a Core payment; nil when it could not say. It names **Pay privately**
    /// only while the page offers that.
    func textInPlaceOfSendDash(for received: LatestContactRequest?) -> String? {
        guard received == .throughKeyExchange else { return nil }
        return "This contact cannot be paid on the Core chain yet: their request came through a key "
            + "exchange and gives no Core address."
            + (self == .pay ? " Pay privately instead." : "")
    }

    /// The control to read the requests, nil where there is none to offer.
    var readControl: String? {
        guard case .unread(let state) = self else { return nil }
        return state.control(isListEmpty: true)
    }

    var tint: Color {
        guard case .unread(let state) = self else { return .secondary }
        return state.mark?.tint ?? .secondary
    }

    /// By which a test finds the text.
    var identifier: String {
        let name = switch self {
        case .pay: "note"
        case .noAddress: "none"
        case .unread(.notRead): "notRead"
        case .unread(.failed): "readFailed"
        case .unread(.incomplete): "incomplete"
        case .unread(.reading), .unread(.complete): "reading"
        }
        return "dashpay.detail.payPrivately.\(name)"
    }
}

/// The rows of `PrivatePaymentOffer` on the contact's page.
struct PrivatePaymentRows: View {
    let offer: PrivatePaymentOffer
    let onPay: () -> Void
    let onRead: () -> Void

    var body: some View {
        if offer == .pay {
            Button(action: onPay) {
                Label("Pay privately", systemImage: "lock.shield.fill")
            }
            .accessibilityIdentifier("dashpay.detail.payPrivately")
        }
        HStack(spacing: 10) {
            if offer == .unread(.reading) { ProgressView() }
            Text(offer.text)
                .font(.caption)
                .foregroundColor(offer.tint)
                .accessibilityIdentifier(offer.identifier)
        }
        if let control = offer.readControl {
            Button(control, action: onRead)
                .font(.caption)
                .accessibilityIdentifier("dashpay.detail.payPrivately.read")
        }
    }
}
