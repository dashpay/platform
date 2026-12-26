import SwiftUI
import SwiftData
import SwiftDashSDK

struct DocumentTypeDetailsView: View {
    let documentType: PersistentDocumentType
    @EnvironmentObject var appState: AppState
    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.dismiss) var dismiss
    @State private var expandedIndices: Set<String> = []
    @State private var showingCreateDocument = false
    /// The type's `propertyConstraints` rules as Rust reads them; `nil` until
    /// loaded.
    @State private var propertyConstraints: [DocumentPropertyConstraint]?
    @State private var propertyConstraintsError: String?

    var body: some View {
        List {
            if documentType.isPrivate {
                privateTypeSection
            } else {
                newDocumentSection
            }
            documentInfoSection
            documentSettingsSection
            propertyConstraintsSection
            documentIndexesSection
            documentPropertiesSection
        }
        .navigationTitle(documentType.name)
        .navigationBarTitleDisplayMode(.inline)
        // Re-read when the SDK learns the network's protocol version: the
        // rules are parsed at that version, and none exist below 14.
        .task(id: appState.platformProtocolVersion) {
            loadPropertyConstraints()
        }
        .toolbar {
            // A private type takes no ordinary document: its entries are
            // appended by an anonymous shielded transition.
            if !documentType.isPrivate {
                ToolbarItem(placement: .navigationBarTrailing) {
                    Button {
                        showingCreateDocument = true
                    } label: {
                        Image(systemName: "plus")
                    }
                    .accessibilityIdentifier("documentType.newDocumentButton")
                }
            }
        }
        .sheet(isPresented: $showingCreateDocument) {
            CreateDocumentView(presetDocumentType: documentType)
                .environmentObject(appState)
                .environmentObject(walletManager)
        }
    }

    @ViewBuilder
    private var newDocumentSection: some View {
        Section {
            Button {
                showingCreateDocument = true
            } label: {
                Label("New Document", systemImage: "doc.badge.plus")
            }
            .accessibilityIdentifier("documentType.newDocumentRow")
        }
    }

    /// Protocol version 15: a private type's store holds encrypted entries,
    /// not documents. What that means, the way to read the entries this
    /// app's wallets can open, and the way to create one.
    @ViewBuilder
    private var privateTypeSection: some View {
        Section {
            VStack(alignment: .leading, spacing: 8) {
                Label("Private document type", systemImage: "lock.fill")
                    .foregroundColor(.indigo)
                    .font(.headline)
                if let entrySize = documentType.privateEntrySize {
                    InfoRow(label: "Entry size:", value: "\(entrySize) bytes")
                        .accessibilityIdentifier("documentType.privateEntrySize")
                }
                Text("Each entry is a fixed-size encrypted blob, appended by an anonymous transition paid from the shielded pool. Nobody owns, replaces or deletes an entry, and nothing on chain says who it is for: a reader finds its own by trying to open each one.")
                    .font(.caption)
                    .foregroundColor(.secondary)
                Text("The type takes no ordinary documents and refuses document queries.")
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
            .padding(.vertical, 4)
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("documentType.privateSection")

            NavigationLink {
                privateDocumentEntriesDestination
            } label: {
                Label("Read Entries", systemImage: "envelope.open")
            }
            .accessibilityIdentifier("documentType.privateEntriesLink")

            NavigationLink {
                privateDocumentEntryCreateDestination
            } label: {
                Label("Create Entry", systemImage: "square.and.pencil")
            }
            .accessibilityIdentifier("documentType.privateEntryCreateLink")
        } header: {
            Text("Private")
        }
    }

    /// The entries screen, reading the device's wallets and identities. A
    /// contract-search preview presents this view against a throwaway
    /// in-memory store holding only the previewed contract, where `@Query`
    /// finds no wallet, so the screen gets the device's model context and
    /// plain values rather than this preview-store model.
    @ViewBuilder
    private var privateDocumentEntriesDestination: some View {
        let entries = PrivateDocumentEntriesView(
            contractId: documentType.contractId,
            documentTypeName: documentType.name
        )
        .environmentObject(appState)
        .environmentObject(walletManager)
        if let deviceContext = appState.deviceModelContext {
            entries.environment(\.modelContext, deviceContext)
        } else {
            entries
        }
    }

    /// The create screen, on the device's model context for the same reason
    /// as `privateDocumentEntriesDestination`. The type goes along for its
    /// schema only, to build the property form.
    @ViewBuilder
    private var privateDocumentEntryCreateDestination: some View {
        let create = PrivateDocumentEntryCreateView(
            documentType: documentType,
            contractId: documentType.contractId,
            documentTypeName: documentType.name
        )
        .environmentObject(appState)
        .environmentObject(walletManager)
        if let deviceContext = appState.deviceModelContext {
            create.environment(\.modelContext, deviceContext)
        } else {
            create
        }
    }

    // MARK: - Section Views

    @ViewBuilder
    private var documentInfoSection: some View {
        Section("Document Type Information") {
            VStack(alignment: .leading, spacing: 8) {
                InfoRow(label: "Name:", value: documentType.name)

                if documentType.documentCount > 0 {
                    InfoRow(label: "Documents:", value: "\(documentType.documentCount)")
                }

                if let persistentProperties = documentType.persistentProperties, !persistentProperties.isEmpty {
                    InfoRow(label: "Properties:", value: "\(persistentProperties.count)")
                } else if let properties = documentType.properties, !properties.isEmpty {
                    InfoRow(label: "Properties:", value: "\(properties.count)")
                }

                if let indices = documentType.indices {
                    InfoRow(label: "Indices:", value: "\(indices.count)")
                }

                if let requiredFields = documentType.requiredFields, !requiredFields.isEmpty {
                    InfoRow(label: "Required Fields:", value: "\(requiredFields.count)")
                }

                InfoRow(label: "Security Level:", value: "\(documentType.securityLevel)")
            }
            .padding(.vertical, 4)
        }
    }

    @ViewBuilder
    private var documentSettingsSection: some View {
        Section("Document Settings") {
            VStack(alignment: .leading, spacing: 8) {
                if documentType.indexOnly {
                    HStack {
                        Label("Index Only (entries are the documents)", systemImage: "tray.full.fill")
                            .foregroundColor(.teal)
                        Spacer()
                    }
                }

                HStack {
                    Label("Keep History", systemImage: documentType.documentsKeepHistory ? "clock.fill" : "clock")
                        .foregroundColor(documentType.documentsKeepHistory ? .blue : .secondary)
                    Spacer()
                }

                HStack {
                    Label("Mutable", systemImage: documentType.documentsMutable ? "pencil.circle.fill" : "pencil.circle")
                        .foregroundColor(documentType.documentsMutable ? .green : .secondary)
                    Spacer()
                }

                // Protocol version 14: a mutable type can still freeze
                // individual top-level properties at creation. A replace that
                // touches one is rejected by consensus (code 40128), so name
                // them here and in the replace form.
                let immutability = documentType.immutability
                if !immutability.isEmpty {
                    VStack(alignment: .leading, spacing: 4) {
                        if !immutability.immutableProperties.isEmpty {
                            Label(
                                "Immutable: \(immutability.immutableProperties.joined(separator: ", "))",
                                systemImage: "lock.fill"
                            )
                            .foregroundColor(.orange)
                        }

                        if !immutability.immutableAllowSetting.isEmpty {
                            Text("Settable once while absent: \(immutability.immutableAllowSetting.joined(separator: ", "))")
                                .font(.caption)
                                .foregroundColor(.secondary)
                        }

                        ForEach(immutability.conditionallyImmutable, id: \.property) { entry in
                            Label(
                                "Immutable under a condition: \(entry.summary)",
                                systemImage: "lock.trianglebadge.exclamationmark"
                            )
                            .foregroundColor(.orange)
                            .accessibilityIdentifier("documentType.conditional.\(entry.property)")
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }

                HStack {
                    Label("Can Be Deleted", systemImage: documentType.documentsCanBeDeleted ? "trash.circle.fill" : "trash.circle")
                        .foregroundColor(documentType.documentsCanBeDeleted ? .red : .secondary)
                    Spacer()
                }

                HStack {
                    Label("Transferable", systemImage: documentType.documentsTransferable ? "arrow.left.arrow.right.circle.fill" : "arrow.left.arrow.right.circle")
                        .foregroundColor(documentType.documentsTransferable ? .purple : .secondary)
                    Spacer()
                }

                HStack {
                    Label("Trade Mode", systemImage: documentType.tradeMode > 0 ? "cart.fill" : "cart")
                        .foregroundColor(documentType.tradeMode > 0 ? .orange : .secondary)
                    Spacer()
                }

                // Creation restrictions
                if documentType.creationRestrictionMode > 0 {
                    HStack {
                        let restrictionText = documentType.creationRestrictionMode == 1 ? "Owner Only" : "Contract or System"
                        let restrictionIcon = documentType.creationRestrictionMode == 1 ? "person.fill.checkmark" : "lock.fill"
                        Label("Creation: \(restrictionText)", systemImage: restrictionIcon)
                            .foregroundColor(documentType.creationRestrictionMode == 2 ? .red : .yellow)
                        Spacer()
                    }
                }

                if documentType.requiresIdentityEncryptionBoundedKey || documentType.requiresIdentityDecryptionBoundedKey {
                    Divider()

                    if documentType.requiresIdentityEncryptionBoundedKey {
                        HStack {
                            Label("Requires Encryption Key", systemImage: "lock.shield.fill")
                                .foregroundColor(.indigo)
                            Spacer()
                        }
                    }

                    if documentType.requiresIdentityDecryptionBoundedKey {
                        HStack {
                            Label("Requires Decryption Key", systemImage: "lock.open.fill")
                                .foregroundColor(.indigo)
                            Spacer()
                        }
                    }
                }
            }
            .font(.subheadline)
            .padding(.vertical, 4)
        }
    }

    /// Protocol version 14: named rules every created or replaced document
    /// must meet, checked in name order. Rust parses them from the stored
    /// contract; this section only shows what it reports.
    @ViewBuilder
    private var propertyConstraintsSection: some View {
        if let error = propertyConstraintsError {
            Section("Property Constraints") {
                Label(error, systemImage: "exclamationmark.triangle")
                    .font(.caption)
                    .foregroundColor(.orange)
            }
        } else if let rules = propertyConstraints, !rules.isEmpty {
            Section {
                ForEach(rules, id: \.name) { rule in
                    PropertyConstraintRowView(rule: rule)
                }
            } header: {
                Text("Property Constraints (\(rules.count))")
            } footer: {
                Text("Every created or replaced document must meet each rule, checked in name order. A document breaking one is refused (error 10422) and the fee is still charged.")
            }
        } else if propertyConstraints != nil, documentType.declaresPropertyConstraints {
            Section("Property Constraints") {
                Text("The schema declares propertyConstraints, but the network's protocol version does not enforce them (they take effect at protocol version 14).")
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
        }
    }

    private func loadPropertyConstraints() {
        // A schema without the keyword has no rules to read
        guard documentType.declaresPropertyConstraints else {
            propertyConstraints = []
            propertyConstraintsError = nil
            return
        }
        guard let sdk = appState.sdk else {
            propertyConstraints = nil
            propertyConstraintsError = "Connect to a network to read the property constraints."
            return
        }
        do {
            propertyConstraints = try documentType.propertyConstraints(using: sdk)
            propertyConstraintsError = nil
        } catch {
            propertyConstraints = nil
            propertyConstraintsError = "Could not read the property constraints: \(error.localizedDescription)"
        }
    }

    @ViewBuilder
    private var documentIndexesSection: some View {
        if let indices = documentType.indices, !indices.isEmpty {
            Section("Indices (\(indices.count))") {
                ForEach(indices.sorted(by: { $0.name < $1.name }), id: \.id) { index in
                    ExpandableIndexRowView(index: index, isExpanded: expandedIndices.contains(index.name)) {
                        if expandedIndices.contains(index.name) {
                            expandedIndices.remove(index.name)
                        } else {
                            expandedIndices.insert(index.name)
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private var documentPropertiesSection: some View {
        if let properties = documentType.properties, !properties.isEmpty {
            Section("Properties (\(properties.count))") {
                ForEach(properties.sorted(by: { $0.key < $1.key }), id: \.key) { key, value in
                    PropertyRowView(
                        propertyName: key,
                        propertyData: value,
                        isRequired: documentType.requiredFields?.contains(key) ?? false
                    )
                }
            }
        }
    }
}

// MARK: - Supporting Views

struct ExpandableIndexRowView: View {
    let index: PersistentIndex
    let isExpanded: Bool
    let onTap: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Button(action: onTap) {
                HStack {
                    Text(index.name)
                        .font(.headline)
                        .foregroundColor(.primary)

                    Spacer()

                    if index.unique {
                        Text("UNIQUE")
                            .font(.caption2)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(Color.purple.opacity(0.2))
                            .foregroundColor(.purple)
                            .cornerRadius(4)
                    }

                    if index.preallocated {
                        Text("PREALLOCATED")
                            .font(.caption2)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(Color.teal.opacity(0.2))
                            .foregroundColor(.teal)
                            .cornerRadius(4)
                    }

                    Image(systemName: isExpanded ? "chevron.up" : "chevron.down")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
            }
            .buttonStyle(PlainButtonStyle())

            if isExpanded {
                VStack(alignment: .leading, spacing: 6) {
                    if let properties = index.properties, !properties.isEmpty {
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Properties:")
                                .font(.caption)
                                .foregroundColor(.secondary)
                            ForEach(properties, id: \.self) { prop in
                                HStack {
                                    Image(systemName: "arrow.right")
                                        .font(.caption2)
                                        .foregroundColor(.secondary)
                                    Text(prop)
                                        .font(.caption)
                                        .foregroundColor(.primary)
                                }
                                .padding(.leading, 8)
                            }
                        }
                    }

                    // Read once: each keyword accessor parses the document
                    // type's whole persisted schema.
                    let keywords = index.authoredKeywords

                    // An omitted terminal on an indexOnly type means
                    // $ownerId per DPP; the SDK persists verbatim, so the
                    // display default is applied here. A
                    // summableOffCountIndex index keeps one counter per
                    // group instead of entries, so it has no terminal.
                    let displayTerminal: String? = keywords.summableOffCountIndex != nil
                        ? nil
                        : index.terminal ?? (index.documentType?.indexOnly == true ? "$ownerId" : nil)
                    if let terminal = displayTerminal {
                        HStack {
                            Text("Terminal:")
                                .font(.caption)
                                .foregroundColor(.secondary)
                            Text(terminal)
                                .font(.caption)
                                .foregroundColor(.teal)
                        }
                    }

                    HStack(spacing: 12) {
                        if index.nullSearchable {
                            Label("Null Searchable", systemImage: "magnifyingglass")
                                .font(.caption2)
                                .foregroundColor(.blue)
                        }

                        if index.contested {
                            Label("Contested", systemImage: "exclamationmark.triangle.fill")
                                .font(.caption2)
                                .foregroundColor(.orange)
                        }
                    }

                    // Count / sum / ranking axes (protocol version 14).
                    // The SDK persists the keywords verbatim, so the
                    // display mapping - countable's bool-or-string
                    // spellings and the averageable sugar (shorthand for
                    // countable + summable, per DPP's desugar) - lives
                    // here, mirroring the Kotlin example app's
                    // indexAxisDescriptors helper.
                    let axisLabels: [String] = {
                        var labels: [String] = []
                        if index.countable == "countableAllowingOffset" {
                            labels.append("Countable (offsets)")
                        } else if index.countable == "true" || index.countable == "countable"
                            || (index.countable == nil && index.averageable != nil) {
                            labels.append("Countable")
                        }
                        if index.rangeCountable || index.rangeAverageable { labels.append("Range Count") }
                        if let summable = index.summable ?? index.averageable {
                            labels.append("Summable (\(summable))")
                        }
                        if let source = keywords.summableOffCountIndex {
                            labels.append("Counter of \(source)")
                        }
                        if index.rangeSummable || index.rangeAverageable { labels.append("Range Sum") }
                        let rankings: [(label: String, declared: Bool, at: [String])] = [
                            ("Ranked by Count", index.rankedCountable, keywords.rankedCountableAt),
                            ("Ranked by Sum", index.rankedSummable, keywords.rankedSummableAt),
                            ("Ranked by Average", index.rankedAverageable, keywords.rankedAverageableAt)
                        ]
                        labels.append(contentsOf: rankings.compactMap {
                            Self.rankingLabel($0.label, declared: $0.declared, at: $0.at)
                        })
                        return labels
                    }()
                    if !axisLabels.isEmpty {
                        Text(axisLabels.joined(separator: " · "))
                            .font(.caption2)
                            .foregroundColor(.green)
                    }

                    if let timeRange = index.timeRange,
                       let range = timeRange["range"] as? Int,
                       let step = timeRange["step"] as? Int {
                        Label("Time Range: \(range)s windows every \(step)s", systemImage: "clock.badge")
                            .font(.caption2)
                            .foregroundColor(.cyan)
                    }

                    // Show contested details if available
                    if index.contested, let contestedDetails = index.contestedDetails {
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Contest Rules:")
                                .font(.caption)
                                .foregroundColor(.secondary)
                                .padding(.top, 4)

                            if let description = contestedDetails["description"] as? String {
                                Text(description)
                                    .font(.caption2)
                                    .foregroundColor(.orange)
                                    .padding(.leading, 8)
                            }

                            if let fieldMatches = contestedDetails["fieldMatches"] as? [[String: Any]] {
                                ForEach(fieldMatches.indices, id: \.self) { idx in
                                    if let field = fieldMatches[idx]["field"] as? String,
                                       let pattern = fieldMatches[idx]["regexPattern"] as? String {
                                        HStack {
                                            Text("Field: \(field)")
                                                .font(.caption2)
                                                .foregroundColor(.secondary)
                                            Text("Pattern: \(pattern)")
                                                .font(.caption2)
                                                .foregroundColor(.purple)
                                        }
                                        .padding(.leading, 8)
                                    }
                                }
                            }
                        }
                    }
                }
                .padding(.top, 4)
            }
        }
        .padding(.vertical, 4)
    }

    /// `label` for a declared ranking, naming the levels of its
    /// `{ "at": ... }` form when it has one, like the Kotlin example app's
    /// rankingDescriptor. Named levels count as declared on their own: a row
    /// persisted before the parser kept the object form has its column false.
    private static func rankingLabel(_ label: String, declared: Bool, at levels: [String]) -> String? {
        if !levels.isEmpty {
            return "\(label) at \(levels.joined(separator: ", "))"
        }
        return declared ? label : nil
    }
}

/// One `propertyConstraints` rule: its name, the rule as declared, what it
/// reads (properties, `$ownerId`, system times, heights and revisions, the
/// stored version through `$old.`, `countOf` and `sumOf` totals, values of
/// referenced documents), and whether an owner change is judged against it too.
struct PropertyConstraintRowView: View {
    let rule: DocumentPropertyConstraint

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(rule.name)
                    .font(.headline)
                Spacer()
                if rule.readsOwner {
                    Text("$ownerId")
                        .font(.caption2)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(Color.purple.opacity(0.2))
                        .foregroundColor(.purple)
                        .cornerRadius(4)
                }
            }

            ScrollView(.horizontal, showsIndicators: false) {
                Text(rule.prettyRuleJSON)
                    .font(.system(.caption, design: .monospaced))
                    .textSelection(.enabled)
                    .fixedSize(horizontal: true, vertical: true)
            }

            if !readsText.isEmpty {
                Text("Reads: \(readsText)")
                    .font(.caption)
                    .foregroundColor(.secondary)
            }

            if rule.readsOwner {
                Label(
                    "Reads the owner ($ownerId, $old.$ownerId, the owner before the write, or a total that depends on the owner): transfers and purchases are judged against this rule too.",
                    systemImage: "person.crop.circle.badge.checkmark"
                )
                .font(.caption2)
                .foregroundColor(.purple)
            }

            if !systemReadsText.isEmpty {
                Label("Reads \(systemReadsText)", systemImage: "clock")
                    .font(.caption2)
                    .foregroundColor(.teal)
                    .accessibilityIdentifier("documentType.propertyConstraint.\(rule.name).readsSystem")
                Text("A price update is judged against the rules reading $updatedAt or its block heights, a transfer or purchase against those reading $transferredAt or its block heights, and each of them against those reading $revision.")
                    .font(.caption2)
                    .foregroundColor(.secondary)
            }

            if rule.readsStored {
                Label("Reads the stored version ($old.), the one a write replaces", systemImage: "clock.arrow.circlepath")
                    .font(.caption2)
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("documentType.propertyConstraint.\(rule.name).readsStored")
                Text("A create has no stored version: there, and in the check before sending, every $old. read is absent.")
                    .font(.caption2)
                    .foregroundColor(.secondary)
            }

            if !totalReadsText.isEmpty {
                Label("Reads totals: \(totalReadsText)", systemImage: "sum")
                    .font(.caption2)
                    .foregroundColor(.indigo)
                    .accessibilityIdentifier("documentType.propertyConstraint.\(rule.name).readsTotals")
                Text("The platform reads these totals when the document is sent; the check before sending does not, so it cannot catch this rule.")
                    .font(.caption2)
                    .foregroundColor(.secondary)
            }

            if !referencedReadsText.isEmpty {
                Label("Reads referenced documents: \(referencedReadsText)", systemImage: "link")
                    .font(.caption2)
                    .foregroundColor(.blue)
                    .accessibilityIdentifier("documentType.propertyConstraint.\(rule.name).readsReferenced")
                Text("The platform reads the referenced documents when it checks the references; the check before sending does not, so it cannot catch this rule.")
                    .font(.caption2)
                    .foregroundColor(.secondary)
            }
        }
        .padding(.vertical, 4)
        // Keeps the row's identifier on the row and the readsSystem,
        // readsStored, readsTotals and readsReferenced lines' on those lines,
        // rather than the row's on every child
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("documentType.propertyConstraint.\(rule.name)")
    }

    /// Each property the rule reads with how it reads it, repeats dropped.
    private var readsText: String {
        var seen = Set<PropertyConstraintRead>()
        return rule.reads
            .filter { seen.insert($0).inserted }
            .map { "\($0.path) (\($0.kind.name))" }
            .joined(separator: ", ")
    }

    /// The system times and heights the rule reads, repeats dropped.
    private var systemReadsText: String {
        var seen = Set<String>()
        return rule.readsSystem
            .filter { seen.insert($0).inserted }
            .joined(separator: ", ")
    }

    /// The `countOf` and `sumOf` totals the rule reads, repeats dropped, each
    /// as `countOf <type>` or `sumOf <property> of <type>`, followed by
    /// `by <filter keys>` when it filters: `countOf listing by $ownerId;
    /// sumOf price of listing by category`. The Android example app builds the
    /// same text, for cross-platform UAT: keep the two identical.
    private var totalReadsText: String {
        var seen = Set<String>()
        return rule.readsTotals
            .map { total in
                // Only a `sumOf` names a property
                var text = total.kind.name
                if let property = total.property {
                    text += " \(property) of"
                }
                text += " \(total.documentType)"
                if !total.filter.isEmpty {
                    text += " by \(total.filter.joined(separator: ", "))"
                }
                return text
            }
            .filter { seen.insert($0).inserted }
            .joined(separator: "; ")
    }

    /// The values the rule reads of referenced documents, repeats dropped,
    /// each as `<reference>.<path> (<kind>)`: `pollId.status (text),
    /// pollId.$ownerId (identifier)`. The Android example app builds the same
    /// text, for cross-platform UAT: keep the two identical.
    private var referencedReadsText: String {
        var seen = Set<String>()
        return rule.readsReferenced
            .map { "\($0.reference).\($0.path) (\($0.kind.name))" }
            .filter { seen.insert($0).inserted }
            .joined(separator: ", ")
    }
}

struct PropertyRowView: View {
    let propertyName: String
    let propertyData: Any
    let isRequired: Bool

    var propertyDict: [String: Any]? {
        propertyData as? [String: Any]
    }

    var propertyType: String {
        if let dict = propertyDict,
           let type = dict["type"] as? String {
            return type
        }
        return "unknown"
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(propertyName)
                    .font(.headline)
                Spacer()
                Text(propertyType)
                    .font(.caption)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .background(propertyTypeColor.opacity(0.2))
                    .foregroundColor(propertyTypeColor)
                    .cornerRadius(6)
            }

            // Property attributes
            propertyAttributesView

            // A typed array (protocol version 14): what its elements are
            if let dict = propertyDict,
               let typedArray = DocumentTypedArray(path: propertyName, propertySchema: dict) {
                Label(typedArray.summary, systemImage: "list.bullet")
                    .font(.caption2)
                    .foregroundColor(.purple)
            }

            // Sub-properties for objects
            if propertyType == "object", let dict = propertyDict {
                subPropertiesView(dict: dict)
            }

            // Description
            if let dict = propertyDict,
               let description = dict["description"] as? String {
                Text(description)
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .lineLimit(3)
                    .padding(.top, 2)
            }
        }
        .padding(.vertical, 4)
    }

    @ViewBuilder
    private var propertyAttributesView: some View {
        if let dict = propertyDict {
            HStack(spacing: 8) {
                if isRequired {
                    Label("Required", systemImage: "asterisk.circle.fill")
                        .font(.caption2)
                        .foregroundColor(.red)
                }

                if let minLength = dict["minLength"] as? Int {
                    Text("Min: \(minLength)")
                        .font(.caption2)
                        .foregroundColor(.secondary)
                }

                if let maxLength = dict["maxLength"] as? Int {
                    Text("Max: \(maxLength)")
                        .font(.caption2)
                        .foregroundColor(.secondary)
                }

                if dict["pattern"] != nil {
                    Label("Pattern", systemImage: "textformat")
                        .font(.caption2)
                        .foregroundColor(.purple)
                }

                if let byteArray = dict["byteArray"] as? Bool, byteArray {
                    Label("Byte Array", systemImage: "square.grid.3x3")
                        .font(.caption2)
                        .foregroundColor(.orange)
                }

                if let contentMediaType = dict["contentMediaType"] as? String {
                    Label(contentMediaType.components(separatedBy: ".").last ?? "Media",
                          systemImage: "doc.text")
                        .font(.caption2)
                        .foregroundColor(.indigo)
                }
            }
        }
    }

    @ViewBuilder
    private func subPropertiesView(dict: [String: Any]) -> some View {
        if let subProperties = dict["properties"] as? [String: Any] {
            VStack(alignment: .leading, spacing: 4) {
                Text("Sub-properties:")
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .padding(.top, 4)

                ForEach(subProperties.sorted(by: { $0.key < $1.key }), id: \.key) { key, value in
                    if let subPropDict = value as? [String: Any] {
                        HStack {
                            Image(systemName: "arrow.right")
                                .font(.caption2)
                                .foregroundColor(.secondary)

                            Text(key)
                                .font(.caption)
                                .fontWeight(.medium)

                            if let type = subPropDict["type"] as? String {
                                Text(type)
                                    .font(.caption2)
                                    .padding(.horizontal, 4)
                                    .padding(.vertical, 1)
                                    .background(Color.gray.opacity(0.2))
                                    .cornerRadius(3)
                            }

                            Spacer()
                        }
                        .padding(.leading, 8)
                    }
                }
            }
        }
    }

    private var propertyTypeColor: Color {
        switch propertyType.lowercased() {
        case "string":
            return .blue
        case let type where type == "number" || DocumentIntegerType.isInteger(schemaType: type):
            return .green
        case "boolean":
            return .orange
        case "array":
            return .purple
        case "object":
            return .indigo
        default:
            return .gray
        }
    }
}

#Preview {
    NavigationView {
        DocumentTypeDetailsView(
            documentType: PersistentDocumentType(
                contractId: Data(),
                name: "domain",
                schemaJSON: Data(),
                propertiesJSON: Data()
            )
        )
    }
}
