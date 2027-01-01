import Foundation
import SwiftDashSDK
import SwiftUI

/// The Core address of a contact that a withdrawal pays.
///
/// The wallet gives one address for each reservation, and a reserved one is used
/// up for good. So it is reserved only once the user submits, and kept for the
/// next try while nothing was sent to it.
@MainActor
final class ContactPayoutAddress: ObservableObject {
    private var kept: (contactId: Data, address: String)?

    /// `reserve` is `ManagedPlatformWallet.reserveDashPayPaymentAddress`.
    func address(
        of contactId: Data, reserve: @MainActor (Data) async throws -> String
    ) async throws -> String {
        if let kept, kept.contactId == contactId { return kept.address }
        let address = try await reserve(contactId)
        kept = (contactId, address)
        return address
    }

    /// A withdrawal went to the address, or may have: the next one gets another.
    func forget() { kept = nil }
}

/// A contact a withdrawal can pay.
struct PayableContact: Identifiable, Equatable {
    let id: Data
    let name: String

    /// The established contacts among an identity's request rows, by name: both
    /// sides sent a request, and the payment channel between them works. Whether
    /// the wallet has a Core address of one is the wallet's to say.
    static func established(
        in rows: [PersistentDashpayContactRequest], profileName: (Data) -> String?
    ) -> [PayableContact] {
        Dictionary(grouping: rows, by: \.contactIdentityId).compactMap { contactId, rows in
            guard rows.contains(where: \.isOutgoing), rows.contains(where: { !$0.isOutgoing }),
                  !rows.contains(where: \.paymentChannelBroken) else { return nil }
            return PayableContact(
                id: contactId,
                name: dashPayContactDisplayName(
                    contactId: contactId, alias: rows.compactMap(\.contactAlias).first,
                    profileDisplayName: profileName(contactId), dpnsLabel: nil))
        }
        .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }
}
