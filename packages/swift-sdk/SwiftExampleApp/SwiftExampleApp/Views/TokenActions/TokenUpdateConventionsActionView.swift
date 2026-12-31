import SwiftUI
import SwiftDashSDK

/// One localization as the conventions form edits it.
struct TokenLocalizationRow: Identifiable, Equatable {
    let id = UUID()
    var languageCode: String = ""
    var singularForm: String = ""
    var pluralForm: String = ""
    var shouldCapitalize: Bool = false
}

/// Form for changing the token's conventions: its names by language code and
/// its decimals. The submission is one `TokenConfigChange.conventions`, which
/// replaces all of them at once, so the form starts from the conventions the
/// stored contract holds. See `TokenConfigChangeForm` for what the form does
/// and does not decide.
///
/// The form refuses only what it cannot send: decimals that are not a number
/// from 0 to 255, and the same language code twice. From protocol version 16
/// Platform holds the names, the language codes and the decimals to the rules
/// of a new token; earlier versions apply the change without checking them.
/// The form says so instead of checking them itself. It sends the names and
/// the language codes as the fields hold them, whitespace included, so a
/// submission never rewrites a stored name the user left alone.
struct TokenUpdateConventionsActionView: View {
    let token: PersistentToken
    let identity: PersistentIdentity

    /// The conventions the stored contract holds, or nil when it holds none
    /// that can be read. Read once, when the form appears: the initializer
    /// runs on every update of the list that links here, so it reads nothing.
    @State private var current: TokenConventions?
    @State private var didLoad: Bool = false

    @State private var rows: [TokenLocalizationRow] = []
    @State private var decimalsText: String = ""

    var body: some View {
        TokenConfigChangeForm(
            token: token,
            identity: identity,
            title: "Update Conventions",
            itemName: "conventions",
            idPrefix: "tokenConventions",
            currentValueLabel: "Current conventions",
            currentValue: Self.summary(of: current),
            explanation: "The update replaces all of the token's names and its decimals with what this form holds. Platform decides whether this identity may change the conventions. From protocol version 16 it refuses names, language codes and decimals that a new token may not have. Earlier versions apply the change without checking them, so check them yourself.",
            newValueSectionTitle: "New conventions",
            change: change
        ) {
            if didLoad && current == nil {
                Text("The stored contract holds no conventions this form can read, so it starts empty. Whatever is submitted replaces the token's names and decimals.")
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("tokenConventions.notLoadedNote")
            }
            LabeledContent("Decimals") {
                TextField("0 to 255", text: $decimalsText)
                    .keyboardType(.numberPad)
                    .multilineTextAlignment(.trailing)
                    .accessibilityIdentifier("tokenConventions.decimalsField")
            }
            ForEach($rows) { $row in
                localizationFields(row: $row, index: rows.firstIndex { $0.id == row.id } ?? 0)
            }
            Button("Add localization") {
                rows.append(TokenLocalizationRow())
            }
            .buttonStyle(.borderless)
            .accessibilityIdentifier("tokenConventions.addLocalizationButton")
        }
        .onAppear(perform: loadStoredConventions)
    }

    /// Start the form from the conventions the stored contract holds. Only
    /// the first time the form appears, so coming back to it keeps the edits.
    private func loadStoredConventions() {
        guard !didLoad else { return }
        didLoad = true
        let stored = Self.storedConventions(
            contract: token.dataContract?.parsedContract,
            position: token.position
        )
        current = stored
        rows = Self.rows(of: stored)
        decimalsText = stored.map { String($0.decimals) } ?? ""
    }

    /// The fields of the localization at `index`. Each control is its own
    /// row of the form, so a tap reaches one control only.
    @ViewBuilder
    private func localizationFields(row: Binding<TokenLocalizationRow>, index: Int) -> some View {
        LabeledContent("Language code") {
            TextField("e.g. en", text: row.languageCode)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .multilineTextAlignment(.trailing)
                .accessibilityIdentifier("tokenConventions.row\(index).languageField")
        }
        LabeledContent("Singular name") {
            TextField("Name", text: row.singularForm)
                .autocorrectionDisabled()
                .multilineTextAlignment(.trailing)
                .accessibilityIdentifier("tokenConventions.row\(index).singularField")
        }
        LabeledContent("Plural name") {
            TextField("Name", text: row.pluralForm)
                .autocorrectionDisabled()
                .multilineTextAlignment(.trailing)
                .accessibilityIdentifier("tokenConventions.row\(index).pluralField")
        }
        Toggle("Capitalize the name", isOn: row.shouldCapitalize)
            .accessibilityIdentifier("tokenConventions.row\(index).capitalizeToggle")
        Button("Remove this localization", role: .destructive) {
            let id = row.wrappedValue.id
            rows.removeAll { $0.id == id }
        }
        .buttonStyle(.borderless)
        .accessibilityIdentifier("tokenConventions.row\(index).removeButton")
    }

    /// The change the controls hold. Nil while they hold something that
    /// cannot be sent.
    private var change: TokenConfigChange? {
        Self.change(rows: rows, decimalsText: decimalsText)
    }

    /// The conventions the rows and the decimals field hold. The names and
    /// the language codes go as the rows hold them; only the decimals text
    /// loses the whitespace around it, to be read as a number. Nil while the
    /// decimals are not a number from 0 to 255, or while two rows hold the
    /// same language code: the conventions hold one localization per code.
    nonisolated static func change(
        rows: [TokenLocalizationRow],
        decimalsText: String
    ) -> TokenConfigChange? {
        guard let decimals = UInt8(decimalsText.trimmingCharacters(in: .whitespacesAndNewlines)) else {
            return nil
        }
        var localizations: [String: TokenNameLocalization] = [:]
        for row in rows {
            guard localizations[row.languageCode] == nil else { return nil }
            localizations[row.languageCode] = TokenNameLocalization(
                shouldCapitalize: row.shouldCapitalize,
                singularForm: row.singularForm,
                pluralForm: row.pluralForm
            )
        }
        return .conventions(TokenConventions(localizations: localizations, decimals: decimals))
    }

    /// The conventions of the token at `position` in a contract's JSON, as
    /// rs-dpp writes them: `tokens.<position>.conventions`, with
    /// `localizations` by language code and `decimals`. Nil when the JSON
    /// has no such block or the block is not in that form, so the form never
    /// starts from conventions the contract does not hold.
    nonisolated static func storedConventions(
        contract: [String: Any]?,
        position: Int
    ) -> TokenConventions? {
        guard let tokens = contract?["tokens"] as? [String: Any],
              let tokenBlock = tokens[String(position)] as? [String: Any],
              let conventions = tokenBlock["conventions"] as? [String: Any],
              let decimalsValue = conventions["decimals"] as? Int,
              let decimals = UInt8(exactly: decimalsValue),
              let stored = conventions["localizations"] as? [String: Any]
        else {
            return nil
        }
        var localizations: [String: TokenNameLocalization] = [:]
        for (code, value) in stored {
            guard let localization = value as? [String: Any],
                  let shouldCapitalize = localization["shouldCapitalize"] as? Bool,
                  let singularForm = localization["singularForm"] as? String,
                  let pluralForm = localization["pluralForm"] as? String
            else {
                return nil
            }
            localizations[code] = TokenNameLocalization(
                shouldCapitalize: shouldCapitalize,
                singularForm: singularForm,
                pluralForm: pluralForm
            )
        }
        return TokenConventions(localizations: localizations, decimals: decimals)
    }

    /// The rows the form starts with: one per stored localization, by
    /// language code.
    nonisolated static func rows(of conventions: TokenConventions?) -> [TokenLocalizationRow] {
        guard let conventions else { return [] }
        return conventions.localizations
            .sorted { $0.key < $1.key }
            .map { code, localization in
                TokenLocalizationRow(
                    languageCode: code,
                    singularForm: localization.singularForm,
                    pluralForm: localization.pluralForm,
                    shouldCapitalize: localization.shouldCapitalize
                )
            }
    }

    /// What the form shows as the current value, e.g.
    /// `en: Token / Tokens; 8 decimals`.
    nonisolated static func summary(of conventions: TokenConventions?) -> String {
        guard let conventions else { return "Not stored" }
        let names = conventions.localizations
            .sorted { $0.key < $1.key }
            .map { "\($0.key): \($0.value.singularForm) / \($0.value.pluralForm)" }
        let namesText = names.isEmpty ? "No names" : names.joined(separator: ", ")
        return "\(namesText); \(conventions.decimals) decimals"
    }
}
