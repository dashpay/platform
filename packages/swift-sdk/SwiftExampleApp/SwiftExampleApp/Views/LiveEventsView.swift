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
    /// Every stored Platform address, of all wallets: the active wallet can change.
    @Query(sort: \PersistentPlatformAddress.addressIndex)
    private var storedClassical: [PersistentPlatformAddress]
    @Query(sort: [
        SortDescriptor(\PersistentPlatformP2pqkhAddress.accountIndex),
        SortDescriptor(\PersistentPlatformP2pqkhAddress.keyType),
        SortDescriptor(\PersistentPlatformP2pqkhAddress.addressIndex),
    ])
    private var storedPostQuantum: [PersistentPlatformP2pqkhAddress]

    @StateObject private var model = LiveEventsViewModel()
    @State private var filterKind: FilterKind = .contract
    @State private var contractIdText = ""
    @State private var documentTypeText = ""
    /// What was read, and what it was read for (`postQuantum`).
    @State private var postQuantumRead: (request: PostQuantumRequest, list: PostQuantumAddressList)?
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
        // Read again when a stored one is added or removed; a balance write changes nothing here.
        .task(id: postQuantumRequest) { readPostQuantumAddresses() }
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
                Text(walletAddressesText)
                    .font(.callout)
                    .accessibilityIdentifier("liveEvents.walletAddressesText")
                let notes = walletAddressNotes
                if !notes.isEmpty {
                    Text(notes.joined(separator: "\n"))
                        .font(.callout)
                        .foregroundColor(.orange)
                        .accessibilityIdentifier("liveEvents.walletAddressesNote")
                }
            }
        } header: {
            Text("Filter")
        } footer: {
            Text(filterKind == .walletAddresses
                 ? "Names every address counted here to the nodes streamed from, so they learn the addresses belong together. The post-quantum ones include any the wallet keeps only to notice when they are paid, which its own list leaves out. A saved height counts for this very list of addresses only."
                 : "Every document transition on the contract, or on one document type of it.")
        }
    }

    private var controlsSection: some View {
        let target = currentTarget
        return Section {
            Button {
                start(fromSaved: false)
            } label: {
                Label("Start live", systemImage: "dot.radiowaves.left.and.right")
                    .frame(maxWidth: .infinity)
            }
            .disabled(
                model.isRunning || appState.sdk == nil
                    || (filterKind == .walletAddresses && target == nil)
            )
            .accessibilityIdentifier("liveEvents.startButton")

            let saved = target.flatMap(model.savedHeight(for:))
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
                filters: [.documents(DocumentEventFilter(
                    dataContractId: contractId,
                    documentTypeName: documentType.isEmpty ? nil : documentType))],
                key: "\(network)/documents/\(contractId)/\(documentType)")
        case .walletAddresses:
            // Not without the post-quantum ones: such a stream would miss every credit.
            guard let walletId = walletManager.firstWallet?.walletId else { return nil }
            return watchedAddresses?.target(network: network, walletId: walletId)
        }
    }

    private func start(fromSaved: Bool) {
        inputError = nil
        guard let sdk = appState.sdk else {
            inputError = "SDK not initialized"
            return
        }
        guard let target = currentTarget else {
            // Start is off while there are no wallet addresses to watch.
            inputError = "Enter a data contract id"
            return
        }
        model.start(
            sdk: sdk,
            target: target,
            fromBlockHeight: fromSaved ? model.savedHeight(for: target) : nil)
    }

    // MARK: - The active wallet's addresses

    private struct PostQuantumRequest: Equatable {
        let networkRaw: UInt32
        let walletId: Data?
        let stored: Set<Data>
        /// Why the stored rows could not be read, `nil` when they were.
        let fetchError: String?
    }

    /// The active wallet's stored rows.
    private var storedOfActiveWallet: [PersistentPlatformP2pqkhAddress] {
        let walletId = walletManager.firstWallet?.walletId
        let networkRaw = appState.currentNetwork.rawValue
        return storedPostQuantum.filter { $0.walletId == walletId && $0.networkRaw == networkRaw }
    }

    private var postQuantumRequest: PostQuantumRequest {
        PostQuantumRequest(
            networkRaw: appState.currentNetwork.rawValue,
            walletId: walletManager.firstWallet?.walletId,
            stored: Set(storedOfActiveWallet.map(\.addressHash)),
            fetchError: _storedPostQuantum.fetchError?.localizedDescription)
    }

    /// The active wallet's list. One read for another wallet or network, or before an address was
    /// added, is not it: the new read has not ended yet.
    private var postQuantum: PostQuantumAddressList {
        guard let postQuantumRead, postQuantumRead.request == postQuantumRequest else { return .reading }
        return postQuantumRead.list
    }

    /// The addresses a subscription watches, `nil` until the post-quantum ones were read.
    private var watchedAddresses: WatchedAddresses? {
        guard let walletId = walletManager.firstWallet?.walletId,
              case .read(let addresses) = postQuantum
        else { return nil }
        return WatchedAddresses(
            postQuantum: addresses,
            classical: storedClassical.filter { $0.walletId == walletId }.map(\.address))
    }

    private var walletAddressesText: String {
        guard walletManager.firstWallet != nil else { return "No wallet is loaded" }
        if postQuantum == .reading { return "Reading the active wallet's platform addresses…" }
        guard let watched = watchedAddresses else { return "Platform addresses unknown" }
        let count = watched.all.count
        guard count > 0 else { return "The active wallet has no platform addresses yet" }
        return "\(count) platform address\(count == 1 ? "" : "es") of the active wallet "
            + "(\(watched.postQuantum.count) post-quantum, \(watched.classical.count) P2PKH)"
    }

    private var walletAddressNotes: [String] {
        var earlierListSize: Int?
        // Not while the addresses are being read; also when the wallet was removed.
        if model.isRunning, let running = model.watching, running.addressCount > 0,
           walletManager.firstWallet == nil || watchedAddresses != nil,
           // The key names the list whatever its order, which changes when an address is used.
           running.key != currentTarget?.key {
            earlierListSize = running.addressCount
        }
        guard walletManager.firstWallet != nil else {
            return PostQuantumAddressList.reading.notes(watched: nil, earlierListSize: earlierListSize)
        }
        return postQuantum.notes(watched: watchedAddresses, earlierListSize: earlierListSize)
    }

    private func readPostQuantumAddresses() {
        guard let wallet = walletManager.firstWallet else { return }
        let list = PostQuantumAddressList.toWatch(
            stored: storedOfActiveWallet, fetchError: _storedPostQuantum.fetchError
        ) { hashes in
            try wallet.platformAddressWallet().p2pqkhAddressForms(hashes: hashes).map(\.bech32m)
        }
        postQuantumRead = (postQuantumRequest, list)
    }
}
