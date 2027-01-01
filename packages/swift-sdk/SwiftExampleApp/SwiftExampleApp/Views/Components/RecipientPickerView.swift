import SwiftUI
import SwiftData
import SwiftDashSDK

/// A 32-byte identity selection produced by `RecipientPickerView`.
///
/// `label` is a human-readable form for the confirmation summary and is
/// owned by the picker (e.g. base58 short form, "alice.dash", or the
/// chosen local identity's display name).
struct RecipientSelection: Equatable {
    let identityId: Data
    let label: String
}

/// Self-contained view that produces a `RecipientSelection` from one
/// of three input modes. Designed to be reusable across token actions
/// (Transfer in Wave 1; later waves add Mint, Freeze, etc.).
///
/// - Local: pick one of the `PersistentIdentity` rows on `network`.
/// - Paste: paste a base58 identity id; validated on the fly.
/// - DPNS: resolve `name` (with or without the `.dash` suffix) via
///   `ManagedPlatformWallet.resolveDpnsName`.
struct RecipientPickerView: View {
    @Binding var selection: RecipientSelection?

    /// Wallet used for DPNS resolution. The picker does not mutate the
    /// wallet; it only calls `resolveDpnsName`.
    let wallet: ManagedPlatformWallet
    /// Limits the local-identity list to identities on this network.
    let network: Network
    /// Optional identity id to exclude (e.g. the sender — you can't
    /// transfer to yourself).
    let exclude: Data?
    /// By which a test finds the field for a pasted id.
    let pasteIdentifier: String

    @Query private var localIdentities: [PersistentIdentity]

    @StateObject private var entry = RecipientEntry()

    init(
        selection: Binding<RecipientSelection?>,
        wallet: ManagedPlatformWallet,
        network: Network,
        exclude: Data? = nil,
        pasteIdentifier: String = "recipient.pastedId"
    ) {
        self._selection = selection
        self.wallet = wallet
        self.network = network
        self.exclude = exclude
        self.pasteIdentifier = pasteIdentifier
        self._localIdentities = Query(
            filter: PersistentIdentity.walletOwnedIdentitiesPredicate(network: network),
            sort: [SortDescriptor(\.identityIndex), SortDescriptor(\.alias)]
        )
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Picker("Recipient source", selection: Binding(
                get: { entry.mode }, set: { entry.setMode($0, in: form) }
            )) {
                ForEach(RecipientEntry.Mode.allCases) { m in
                    Text(m.rawValue).tag(m)
                }
            }
            .pickerStyle(.segmented)

            switch entry.mode {
            case .local:
                localPicker
            case .paste:
                pastePicker
            case .dpns:
                dpnsPicker
            }

            if let selection = selection {
                Divider()
                selectionSummary(selection)
            }
        }
        .onAppear { entry.appear(in: form) }
        .onDisappear { entry.suspend() }
    }

    private var form: RecipientEntry.Form {
        .init(selection: $selection, exclude: exclude, resolveName: wallet.resolveDpnsName)
    }

    // MARK: - Sub-pickers

    @ViewBuilder
    private var localPicker: some View {
        let candidates = localIdentities.filter { id in
            guard let exclude = exclude else { return true }
            return id.identityId != exclude
        }
        if candidates.isEmpty {
            Text("No other local identities on this network")
                .font(.subheadline)
                .foregroundColor(.secondary)
        } else {
            Picker("Identity", selection: localBinding) {
                Text("Choose…")
                    .tag(Data?.none)
                    .accessibilityIdentifier("recipient.identity.none")
                ForEach(candidates, id: \.identityId) { id in
                    Text(id.displayName)
                        .tag(Optional(id.identityId))
                        .accessibilityIdentifier("recipient.identity.\(id.identityIdBase58)")
                }
            }
            // navigationLink (not inline): every call site embeds this
            // view in a Form `Section`, so the picker pushes a real list
            // whose rows expose the per-row `recipient.identity.<base58>`
            // identifiers above (inline would drop them — see
            // AccessiblePicker.swift).
            .accessibleFormPicker("recipient.identityPicker")
        }
    }

    private var localBinding: Binding<Data?> {
        Binding<Data?>(
            get: { selection?.identityId },
            set: { newId in
                guard let newId = newId,
                      let target = localIdentities.first(where: { $0.identityId == newId })
                else {
                    selection = nil
                    return
                }
                selection = RecipientSelection(
                    identityId: target.identityId,
                    label: target.displayName
                )
            }
        )
    }

    @ViewBuilder
    private var pastePicker: some View {
        VStack(alignment: .leading, spacing: 6) {
            TextField("Identity ID (base58)", text: Binding(
                get: { entry.pastedId }, set: { entry.setPastedId($0, in: form) }
            ))
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .font(.system(.body, design: .monospaced))
                .accessibilityIdentifier(pasteIdentifier)
            if !entry.pastedId.isEmpty && selection == nil {
                Text(pasteValidationMessage)
                    .font(.caption)
                    .foregroundColor(.red)
            }
        }
    }

    private var pasteValidationMessage: String {
        let trimmed = entry.pastedId.trimmingCharacters(in: .whitespacesAndNewlines)
        if let id = Data.identifier(fromBase58: trimmed), id.count == 32 {
            if exclude == id {
                return "That's the sender — pick a different recipient."
            }
            return "Identity id is invalid."
        }
        return "Identity id is invalid base58."
    }

    @ViewBuilder
    private var dpnsPicker: some View {
        VStack(alignment: .leading, spacing: 6) {
            TextField("DPNS name (e.g. alice.dash)", text: Binding(
                get: { entry.name }, set: { entry.setName($0, in: form) }
            ))
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
            switch entry.nameState {
            case .idle:
                EmptyView()
            case .resolving:
                Label("Resolving…", systemImage: "arrow.triangle.2.circlepath")
                    .font(.caption)
                    .foregroundColor(.secondary)
            case .resolved:
                EmptyView()
            case .notFound:
                Text("Name not registered")
                    .font(.caption)
                    .foregroundColor(.red)
            case .failed(let msg):
                Text("Lookup failed: \(msg)")
                    .font(.caption)
                    .foregroundColor(.red)
            }
        }
    }

    // MARK: - Summary

    @ViewBuilder
    private func selectionSummary(_ selection: RecipientSelection) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "person.crop.circle.badge.checkmark")
                .foregroundColor(.green)
            VStack(alignment: .leading, spacing: 2) {
                Text(selection.label)
                    .font(.subheadline)
                Text(RecipientEntry.short(selection.identityId.toBase58String()))
                    .font(.caption.monospaced())
                    .foregroundColor(.secondary)
            }
        }
    }
}
