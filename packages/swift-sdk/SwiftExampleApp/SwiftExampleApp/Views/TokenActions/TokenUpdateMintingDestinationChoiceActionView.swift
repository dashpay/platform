import SwiftUI
import SwiftDashSDK

/// Form for changing whether a mint may name its own recipient. The
/// submission is one `TokenConfigChange.mintingAllowChoosingDestination`; see
/// `TokenConfigChangeForm` for what the form does and does not decide.
struct TokenUpdateMintingDestinationChoiceActionView: View {
    let token: PersistentToken
    let identity: PersistentIdentity

    @State private var allow: Bool

    init(token: PersistentToken, identity: PersistentIdentity) {
        self.token = token
        self.identity = identity
        // Start on the setting the token does not have.
        _allow = State(initialValue: !token.mintingAllowChoosingDestination)
    }

    var body: some View {
        TokenConfigChangeForm(
            token: token,
            identity: identity,
            title: "Update Mint Recipient Choice",
            itemName: "mint recipient choice",
            idPrefix: "tokenMintRecipientChoice",
            currentValueLabel: "Mint may name a recipient",
            currentValue: token.mintingAllowChoosingDestination ? "Yes" : "No",
            explanation: "When allowed, whoever mints the token may send the new tokens to an identity of their choice. When not, new tokens go to the token's mint destination.",
            newValueSectionTitle: "New setting",
            change: .mintingAllowChoosingDestination(allow)
        ) {
            Toggle("Mint may name a recipient", isOn: $allow)
                .accessibilityIdentifier("tokenMintRecipientChoice.toggle")
        }
    }
}
