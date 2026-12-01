import SwiftUI
import SwiftDashSDK

/// A token setting that has a rule: who may perform or change it, and who
/// may change that rule.
enum TokenRuleSetting: String, CaseIterable, Identifiable {
    case conventions
    case maxSupply
    case perpetualDistribution
    case newTokensDestination
    case mintingDestinationChoice
    case manualMinting
    case manualBurning
    case freeze
    case unfreeze
    case destroyFrozenFunds
    case emergencyAction
    case tradeMode
    case minimumPoolNotes

    var id: String { rawValue }

    var title: String {
        switch self {
        case .conventions: return "Conventions"
        case .maxSupply: return "Max supply"
        case .perpetualDistribution: return "Perpetual distribution"
        case .newTokensDestination: return "Mint destination"
        case .mintingDestinationChoice: return "Mint recipient choice"
        case .manualMinting: return "Minting"
        case .manualBurning: return "Burning"
        case .freeze: return "Freezing"
        case .unfreeze: return "Unfreezing"
        case .destroyFrozenFunds: return "Destroying frozen funds"
        case .emergencyAction: return "Emergency action"
        case .tradeMode: return "Marketplace trade mode"
        case .minimumPoolNotes: return "Shielded pool minimum notes"
        }
    }

    /// The configuration item that changes `side` of this setting's rule.
    func item(_ side: TokenRuleSide) -> TokenConfigRuleItem {
        switch (self, side) {
        case (.conventions, .performers): return .conventionsControlGroup
        case (.conventions, .administrators): return .conventionsAdminGroup
        case (.maxSupply, .performers): return .maxSupplyControlGroup
        case (.maxSupply, .administrators): return .maxSupplyAdminGroup
        case (.perpetualDistribution, .performers): return .perpetualDistributionControlGroup
        case (.perpetualDistribution, .administrators): return .perpetualDistributionAdminGroup
        case (.newTokensDestination, .performers): return .newTokensDestinationIdentityControlGroup
        case (.newTokensDestination, .administrators): return .newTokensDestinationIdentityAdminGroup
        case (.mintingDestinationChoice, .performers): return .mintingAllowChoosingDestinationControlGroup
        case (.mintingDestinationChoice, .administrators): return .mintingAllowChoosingDestinationAdminGroup
        case (.manualMinting, .performers): return .manualMinting
        case (.manualMinting, .administrators): return .manualMintingAdminGroup
        case (.manualBurning, .performers): return .manualBurning
        case (.manualBurning, .administrators): return .manualBurningAdminGroup
        case (.freeze, .performers): return .freeze
        case (.freeze, .administrators): return .freezeAdminGroup
        case (.unfreeze, .performers): return .unfreeze
        case (.unfreeze, .administrators): return .unfreezeAdminGroup
        case (.destroyFrozenFunds, .performers): return .destroyFrozenFunds
        case (.destroyFrozenFunds, .administrators): return .destroyFrozenFundsAdminGroup
        case (.emergencyAction, .performers): return .emergencyAction
        case (.emergencyAction, .administrators): return .emergencyActionAdminGroup
        case (.tradeMode, .performers): return .marketplaceTradeModeControlGroup
        case (.tradeMode, .administrators): return .marketplaceTradeModeAdminGroup
        case (.minimumPoolNotes, .performers): return .minimumPoolNotesForOutgoingControlGroup
        case (.minimumPoolNotes, .administrators): return .minimumPoolNotesForOutgoingAdminGroup
        }
    }

    /// The rule the stored token keeps for this setting. Nil when the token
    /// has none stored; the stored token keeps no rule for the shielded
    /// pool's minimum notes.
    func storedRules(of token: PersistentToken) -> ChangeControlRules? {
        switch self {
        case .conventions: return token.conventionsChangeRules
        case .maxSupply: return token.maxSupplyChangeRules
        case .perpetualDistribution: return token.distributionChangeRules?.perpetualDistributionRules
        case .newTokensDestination: return token.distributionChangeRules?.newTokensDestinationIdentityRules
        case .mintingDestinationChoice: return token.distributionChangeRules?.mintingAllowChoosingDestinationRules
        case .manualMinting: return token.manualMintingRules
        case .manualBurning: return token.manualBurningRules
        case .freeze: return token.freezeRules
        case .unfreeze: return token.unfreezeRules
        case .destroyFrozenFunds: return token.destroyFrozenFundsRules
        case .emergencyAction: return token.emergencyActionRules
        case .tradeMode: return token.tradeModeChangeRules
        case .minimumPoolNotes: return nil
        }
    }
}

/// The two sides of a rule.
enum TokenRuleSide: String, CaseIterable, Identifiable {
    /// Who may perform or change the setting.
    case performers
    /// Who may change the rule itself.
    case administrators

    var id: String { rawValue }

    var title: String {
        switch self {
        case .performers: return "Who may do it"
        case .administrators: return "Who may change the rule"
        }
    }
}

/// The kinds of value a rule side can be set to. `identity` and `group` take
/// one more input.
enum TokenActionTakersKind: String, CaseIterable, Identifiable {
    case noOne
    case contractOwner
    case mainGroup
    case identity
    case group

    var id: String { rawValue }

    var title: String {
        switch self {
        case .noOne: return "No one"
        case .contractOwner: return "Contract owner"
        case .mainGroup: return "Main control group"
        case .identity: return "An identity"
        case .group: return "A contract group"
        }
    }
}

/// Form for changing one side of one of the token's rules: who may perform
/// or change a setting, or who may change that rule. The submission is one
/// `TokenConfigChange.actionTakers`; see `TokenConfigChangeForm` for what
/// the form does and does not decide.
struct TokenUpdateActionTakersActionView: View {
    let token: PersistentToken
    let identity: PersistentIdentity

    @State private var setting: TokenRuleSetting = .manualMinting
    @State private var side: TokenRuleSide = .performers
    @State private var kind: TokenActionTakersKind = .contractOwner
    @State private var identityText: String = ""
    @State private var groupText: String = ""

    var body: some View {
        TokenConfigChangeForm(
            token: token,
            identity: identity,
            title: "Change Permissions",
            itemName: "rule",
            idPrefix: "tokenPermissions",
            currentValueLabel: "Current: \(setting.title), \(side.title.lowercased())",
            currentValue: currentValue,
            explanation: "Each setting has a rule with two sides: who may do it, and who may change the rule. Platform refuses the change if this identity does not administer the rule, if the rule may not be set to no one, or if the identity or group named does not exist. It does not check that last point for the trade mode and perpetual distribution rules, so check the identity or group yourself there.",
            newValueSectionTitle: "Rule to change",
            change: change
        ) {
            Picker("Setting", selection: $setting) {
                ForEach(TokenRuleSetting.allCases) { setting in
                    Text(setting.title).tag(setting)
                }
            }
            .accessibilityIdentifier("tokenPermissions.settingPicker")
            Picker("Side", selection: $side) {
                ForEach(TokenRuleSide.allCases) { side in
                    Text(side.title).tag(side)
                }
            }
            .accessibilityIdentifier("tokenPermissions.sidePicker")
            Picker("Set to", selection: $kind) {
                ForEach(TokenActionTakersKind.allCases) { kind in
                    Text(kind.title).tag(kind)
                }
            }
            .accessibilityIdentifier("tokenPermissions.takersPicker")
            switch kind {
            case .identity:
                TextField("Identity ID (base58)", text: $identityText)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .accessibilityIdentifier("tokenPermissions.identityField")
            case .group:
                TextField("Group position", text: $groupText)
                    .keyboardType(.numberPad)
                    .accessibilityIdentifier("tokenPermissions.groupField")
            case .noOne, .contractOwner, .mainGroup:
                EmptyView()
            }
        }
    }

    /// The side's value in the stored token, in the text form the token
    /// keeps (`ContractOwner`, `Identity:<base58>`, `Group:<position>`).
    private var currentValue: String {
        guard let rules = setting.storedRules(of: token) else { return "Not stored" }
        switch side {
        case .performers: return rules.authorizedToMakeChange
        case .administrators: return rules.adminActionTakers
        }
    }

    /// The change the controls hold. Nil while the identity or group field
    /// the chosen kind needs does not hold one.
    private var change: TokenConfigChange? {
        Self.change(
            setting: setting,
            side: side,
            kind: kind,
            identityText: identityText,
            groupText: groupText
        )
    }

    nonisolated static func change(
        setting: TokenRuleSetting,
        side: TokenRuleSide,
        kind: TokenActionTakersKind,
        identityText: String,
        groupText: String
    ) -> TokenConfigChange? {
        let takers: TokenActionTakers
        switch kind {
        case .noOne:
            takers = .noOne
        case .contractOwner:
            takers = .contractOwner
        case .mainGroup:
            takers = .mainGroup
        case .identity:
            let trimmed = identityText.trimmingCharacters(in: .whitespacesAndNewlines)
            // `identifier(fromBase58:)` decodes base58 of any length; an
            // identifier is 32 bytes.
            guard let identityId = Data.identifier(fromBase58: trimmed), identityId.count == 32 else {
                return nil
            }
            takers = .identity(identityId)
        case .group:
            let trimmed = groupText.trimmingCharacters(in: .whitespacesAndNewlines)
            guard let position = UInt16(trimmed) else { return nil }
            takers = .group(position: position)
        }
        return .actionTakers(setting.item(side), takers)
    }
}
