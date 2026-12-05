import SwiftUI
import SwiftDashSDK

/// Form for changing the identity newly minted tokens go to when a mint names
/// no recipient, or removing it. The submission is one
/// `TokenConfigChange.newTokensDestinationIdentity`; see
/// `TokenConfigChangeForm` for what the form does and does not decide.
struct TokenUpdateNewTokensDestinationActionView: View {
    let token: PersistentToken
    let identity: PersistentIdentity

    @State private var removeDestination: Bool = false
    @State private var destinationText: String = ""

    var body: some View {
        TokenConfigChangeForm(
            token: token,
            identity: identity,
            title: "Update Mint Destination",
            itemName: "mint destination",
            idPrefix: "tokenMintDestination",
            currentValueLabel: "Current destination",
            currentValue: token.newTokensDestinationIdentity?.toBase58String() ?? "None",
            explanation: "Newly minted tokens go to this identity when a mint names no recipient. Platform refuses the change if the identity does not exist.",
            newValueSectionTitle: "New destination",
            change: change
        ) {
            Toggle("Remove destination", isOn: $removeDestination)
                .accessibilityIdentifier("tokenMintDestination.removeToggle")
            if !removeDestination {
                TextField("Identity ID (base58)", text: $destinationText)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .font(.system(.body, design: .monospaced))
                    .accessibilityIdentifier("tokenMintDestination.identityField")
            }
        }
    }

    /// The change the controls hold: removal, or the identity the field
    /// names. Nil while the field is not an identifier.
    private var change: TokenConfigChange? {
        Self.change(removeDestination: removeDestination, destinationText: destinationText)
    }

    nonisolated static func change(removeDestination: Bool, destinationText: String) -> TokenConfigChange? {
        if removeDestination {
            return .newTokensDestinationIdentity(nil)
        }
        let trimmed = destinationText.trimmingCharacters(in: .whitespacesAndNewlines)
        // `identifier(fromBase58:)` decodes base58 of any length; an
        // identifier is 32 bytes.
        guard let identityId = Data.identifier(fromBase58: trimmed), identityId.count == 32 else {
            return nil
        }
        return .newTokensDestinationIdentity(identityId)
    }
}
