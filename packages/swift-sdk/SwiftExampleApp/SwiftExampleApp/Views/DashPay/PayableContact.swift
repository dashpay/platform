import Foundation
import SwiftDashSDK

/// A contact a withdrawal can pay.
struct PayableContact: Identifiable, Equatable {
    let id: Data
    /// An alias or a name the contact chose, so two contacts can share it.
    let name: String

    /// The name with the identity's id, which tells two of one name apart.
    var label: String { "\(name) (\(shortIdentityId(id)))" }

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
