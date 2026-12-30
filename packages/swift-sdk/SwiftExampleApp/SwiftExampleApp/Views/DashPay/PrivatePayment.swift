import Foundation
import SwiftDashSDK
import SwiftUI

/// A recipient that the Send form shows by name and does not let the user
/// change: a contact, at the private address of their latest request.
struct FixedShieldedRecipient: Identifiable {
    let id = UUID()
    let name: String
    /// As it was when the form was opened.
    let address: String
    /// The contact's address now (`confirmedPrivateAddress`).
    let latest: @MainActor () throws -> String?

    static let belowFeeHint = "This is less than the fee of a private payment, so the contact cannot "
        + "spend it on its own."

    /// Why `address` is not to be paid any more, nil while it is the latest.
    @MainActor
    func refusal() -> PrivateAddressRefusal? {
        do {
            guard let now = try latest() else { return .noAddress }
            return now == address ? nil : .changed
        } catch {
            return .notKnown
        }
    }
}

/// Why a contact is not paid at the address the form was opened with. Nothing was
/// sent. `changed` and `notKnown` read the same in KotlinExampleApp.
enum PrivateAddressRefusal: String {
    case changed = "addressChanged"
    case noAddress = "addressGone"
    /// The wallet could not say, or the last read of the requests did not go to the
    /// end.
    case notKnown = "addressNotKnown"

    var text: String {
        switch self {
        case .changed:
            return "This contact has given a newer private address since this screen was opened, so nothing "
                + "was sent. Open it again to pay the new one."
        case .noAddress:
            return "Nothing was sent. \(PrivatePaymentOffer.noAddress.text)"
        case .notKnown:
            return "This contact's private address is not known right now, so nothing was sent. Open the "
                + "contact and read it again."
        }
    }

    var identifier: String { "dashpay.detail.payPrivately.\(rawValue)" }
}

/// Nobody could say which private address a contact gave.
struct PrivateAddressUnknown: Error {}

/// The private address `contactId` gave `identityId` in their latest request, as text,
/// nil when that request gave none.
///
/// The wallet says it, and no stored row: a wallet belongs to one network, but the app
/// keeps one row for an identity. Where the same two identities exist on two networks,
/// the wallets of both write the same contact row.
@MainActor
func privateAddress(
    of contactId: Data, givenTo identityId: Data, by wallet: ManagedPlatformWallet?, network: Network
) throws -> String? {
    guard let wallet else { throw PrivateAddressUnknown() }
    let identity = try wallet.managedIdentity(identityId: identityId)
    guard let bytes = try latestPrivateAddress(of: contactId, in: identity) else { return nil }
    guard let text = DashPayProfile.paymentAddressString(kind: .shielded, bytes: bytes, network: network) else {
        throw PrivateAddressUnknown()
    }
    return text
}

func latestPrivateAddress(of contactId: Data, in identity: ManagedIdentity) throws -> Data? {
    try latestPrivateAddress(try identity.privateContact(contactId: contactId)) {
        try identity.getEstablishedContact(contactId: contactId)?.getShieldedAddress()
    }
}

/// The wallet keeps the address of a request that came privately, of either kind, apart
/// from the one of a public request (`ofPublicRequest`), and says which the latest is.
func latestPrivateAddress(
    _ contact: PrivateContactInfo?, ofPublicRequest: () throws -> Data?
) rethrows -> Data? {
    guard let contact, contact.receivedPrivately else { return try ofPublicRequest() }
    return contact.shieldedAddress
}

/// What `read` gives, where `reads`, the last read of the requests in this run of the
/// app, went to the end: only that confirms an address.
func confirmedPrivateAddress(
    _ reads: ContactRequestReads.State, _ read: () throws -> String?
) throws -> String? {
    guard reads == .complete else { throw PrivateAddressUnknown() }
    return try read()
}

/// What a contact's page offers for a payment to their private address.
enum PrivatePaymentOffer: Equatable {
    case pay
    case noAddress
    /// The contact requests were not read to the end since the app started. The
    /// contact may have rotated meanwhile, so an address from before is not paid.
    case unread(ContactRequestReads.State)

    /// `address`: what the wallet says of it now (`privateAddress`).
    init(reads: ContactRequestReads.State, address: Result<String?, Error>) {
        guard reads == .complete else {
            self = .unread(reads)
            return
        }
        switch address {
        case .success(let address): self = address == nil ? .noAddress : .pay
        case .failure: self = .unread(.failed(Self.notKnownMessage))
        }
    }

    static let notKnownMessage = "This contact's private address is not known right now."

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
