import SwiftData
import SwiftDashSDK
import SwiftUI

/// Live state transition events (protocol version 16): pick a filter, start a subscription
/// (`SDK.subscribeToEvents`), watch its events arrive, stop it. The resume height is saved per
/// filter on every checkpoint and when a run ends, and "Resume from saved height" opens the
/// next run from it. Covers TEST_PLAN SYS-13 to SYS-16.
///
/// The Rust SDK decides what is delivered: matched filters are the node's word, delivery is at
/// least once, and a failed transition is never delivered. Below protocol version 16 the
/// SDK's refusal is shown as it comes, with its code.
struct LiveEventsView: View {
    enum FilterKind: String, CaseIterable, Identifiable {
        case contract = "Contract documents"
        case walletAddresses = "Wallet addresses"

        var id: String { rawValue }
    }

    @EnvironmentObject var appState: AppState
    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext

    @StateObject private var model = LiveEventsViewModel()
    @State private var filterKind: FilterKind = .contract
    @State private var contractIdText = ""
    @State private var documentTypeText = ""
    @State private var walletAddresses: [String] = []
    @State private var inputError: String?

    var body: some View {
        Form {
            filterSection
            controlsSection
            statusSection
            eventsSection
        }
        .navigationTitle("Live Events")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear { loadWalletAddresses() }
        .onChange(of: walletManager.firstWallet?.walletId) { _, _ in loadWalletAddresses() }
        // A subscription runs on the SDK it was opened on: stop it when the app replaces that
        // SDK (another network) or leaves the screen.
        .onChange(of: appState.sdkGeneration) { _, _ in model.stop() }
        .onDisappear { model.stop() }
    }

    // MARK: - Sections

    private var filterSection: some View {
        Section {
            Picker("Filter", selection: $filterKind) {
                ForEach(FilterKind.allCases) { kind in
                    Text(kind.rawValue).tag(kind)
                }
            }
            .pickerStyle(.segmented)
            .accessibilityIdentifier("liveEvents.filterPicker")
            .disabled(model.isRunning)

            switch filterKind {
            case .contract:
                TextField("Data contract id (base58)", text: $contractIdText)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .accessibilityIdentifier("liveEvents.contractIdField")
                    .disabled(model.isRunning)
                TextField("Document type (optional)", text: $documentTypeText)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .accessibilityIdentifier("liveEvents.documentTypeField")
                    .disabled(model.isRunning)
            case .walletAddresses:
                Text(walletAddresses.isEmpty
                     ? "The active wallet has no platform addresses yet"
                     : "\(walletAddresses.count) platform address\(walletAddresses.count == 1 ? "" : "es") of the active wallet")
                    .font(.callout)
                    .accessibilityIdentifier("liveEvents.walletAddressesText")
            }
        } header: {
            Text("Filter")
        } footer: {
            Text(filterKind == .walletAddresses
                 ? "Names every listed address to the nodes streamed from, so they learn the addresses belong together."
                 : "Every document transition on the contract, or on one document type of it.")
        }
    }

    private var controlsSection: some View {
        Section {
            Button {
                start(fromSaved: false)
            } label: {
                Label("Start live", systemImage: "dot.radiowaves.left.and.right")
                    .frame(maxWidth: .infinity)
            }
            .disabled(model.isRunning || appState.sdk == nil)
            .accessibilityIdentifier("liveEvents.startButton")

            let saved = currentTarget.flatMap(model.savedHeight(for:))
            Button {
                start(fromSaved: true)
            } label: {
                Label(
                    saved.map { "Resume from saved height \($0)" } ?? "Resume from saved height (none saved)",
                    systemImage: "arrow.uturn.forward"
                )
                .frame(maxWidth: .infinity)
            }
            .disabled(model.isRunning || appState.sdk == nil || saved == nil)
            .accessibilityIdentifier("liveEvents.resumeButton")

            Button(role: .destructive) {
                model.stop()
            } label: {
                Label("Stop", systemImage: "stop.circle")
                    .frame(maxWidth: .infinity)
            }
            .disabled(!model.isRunning)
            .accessibilityIdentifier("liveEvents.stopButton")
        } footer: {
            Text("The resume height is saved for this filter at every checkpoint and when a run ends.")
        }
    }

    private var statusSection: some View {
        Section("Status") {
            HStack {
                Text("State")
                Spacer()
                Text(model.status ?? "Not started")
                    .multilineTextAlignment(.trailing)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("liveEvents.statusText")
            }
            HStack {
                Text("Resume height")
                Spacer()
                Text(model.resumeHeight.map(String.init) ?? "None")
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("liveEvents.resumeHeightText")
            }
            if let message = inputError ?? model.errorMessage {
                Text(message)
                    .foregroundColor(.red)
                    .font(.callout)
                    .textSelection(.enabled)
                    .accessibilityIdentifier("liveEvents.errorText")
            }
        }
    }

    private var eventsSection: some View {
        Section {
            if model.rows.isEmpty {
                Text("No events yet")
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("liveEvents.emptyText")
            }
            ForEach(model.rows) { row in
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        Text(row.kind)
                            .font(.headline)
                        Spacer()
                        if let height = row.height {
                            Text("Height \(height)")
                                .font(.caption)
                        }
                    }
                    if let detail = row.detail {
                        Text(detail)
                            .font(.caption)
                    }
                    if let hash = row.hash {
                        Text(hash)
                            .font(.caption2.monospaced())
                            .lineLimit(1)
                            .truncationMode(.middle)
                            .textSelection(.enabled)
                    }
                    if !row.matchedFilters.isEmpty {
                        Text("Matched filters: \(row.matchedFilters.map(String.init).joined(separator: ", ")) (the node's word)")
                            .font(.caption2)
                            .foregroundColor(.secondary)
                    }
                }
                .accessibilityIdentifier("liveEvents.row.\(row.id)")
            }
        } header: {
            Text("Events (\(model.rows.count))")
        }
    }

    // MARK: - Actions

    /// The filter the inputs name, with the name its resume height is saved under; nil when
    /// the inputs name none.
    private var currentTarget: LiveEventsViewModel.Target? {
        let network = appState.currentNetwork.displayName
        switch filterKind {
        case .contract:
            let contractId = contractIdText.trimmingCharacters(in: .whitespaces)
            guard !contractId.isEmpty else { return nil }
            let documentType = documentTypeText.trimmingCharacters(in: .whitespaces)
            return LiveEventsViewModel.Target(
                filter: .documents(DocumentEventFilter(
                    dataContractId: contractId,
                    documentTypeName: documentType.isEmpty ? nil : documentType)),
                key: "\(network)/documents/\(contractId)/\(documentType)")
        case .walletAddresses:
            guard let walletId = walletManager.firstWallet?.walletId, !walletAddresses.isEmpty else {
                return nil
            }
            let walletHex = walletId.map { String(format: "%02x", $0) }.joined()
            return LiveEventsViewModel.Target(
                filter: .addresses(AddressEventFilter(addresses: walletAddresses)),
                key: "\(network)/addresses/\(walletHex)")
        }
    }

    private func start(fromSaved: Bool) {
        inputError = nil
        guard let sdk = appState.sdk else {
            inputError = "SDK not initialized"
            return
        }
        guard let target = currentTarget else {
            inputError = filterKind == .contract
                ? "Enter a data contract id"
                : "The active wallet has no platform addresses yet"
            return
        }
        model.start(
            sdk: sdk,
            target: target,
            fromBlockHeight: fromSaved ? model.savedHeight(for: target) : nil)
    }

    /// The active wallet's platform addresses, bech32m, as the wallet persisted them.
    private func loadWalletAddresses() {
        guard let walletId = walletManager.firstWallet?.walletId else {
            walletAddresses = []
            return
        }
        let descriptor = FetchDescriptor<PersistentPlatformAddress>(
            predicate: PersistentPlatformAddress.predicate(walletId: walletId),
            sortBy: [SortDescriptor(\.addressIndex)])
        walletAddresses = ((try? modelContext.fetch(descriptor)) ?? []).map(\.address)
    }
}
