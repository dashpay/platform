import SwiftUI
import SwiftDashSDK

/// Form for changing the token's main control group (the contract group that
/// rules naming `MainGroup` refer to), or removing it. The submission is one
/// `TokenConfigChange.mainControlGroup`; see `TokenConfigChangeForm` for what
/// the form does and does not decide.
struct TokenUpdateMainControlGroupActionView: View {
    let token: PersistentToken
    let identity: PersistentIdentity

    @State private var removeGroup: Bool = false
    @State private var positionText: String = ""

    var body: some View {
        TokenConfigChangeForm(
            token: token,
            identity: identity,
            title: "Update Main Control Group",
            itemName: "main control group",
            idPrefix: "tokenMainControlGroup",
            currentValueLabel: "Current main control group",
            currentValue: token.mainControlGroupPosition.map { "Group \($0)" } ?? "None",
            explanation: "Rules that name the main group refer to this contract group. Platform refuses the change if the contract has no group at the position.",
            newValueSectionTitle: "New main control group",
            change: change
        ) {
            Toggle("Remove main control group", isOn: $removeGroup)
                .accessibilityIdentifier("tokenMainControlGroup.removeToggle")
            if !removeGroup {
                TextField("Group position", text: $positionText)
                    .keyboardType(.numberPad)
                    .accessibilityIdentifier("tokenMainControlGroup.positionField")
            }
        }
    }

    /// The change the controls hold: removal, or the position the field
    /// names. Nil while the field is not a group position.
    private var change: TokenConfigChange? {
        Self.change(removeGroup: removeGroup, positionText: positionText)
    }

    nonisolated static func change(removeGroup: Bool, positionText: String) -> TokenConfigChange? {
        if removeGroup {
            return .mainControlGroup(position: nil)
        }
        let trimmed = positionText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let position = UInt16(trimmed) else { return nil }
        return .mainControlGroup(position: position)
    }
}
