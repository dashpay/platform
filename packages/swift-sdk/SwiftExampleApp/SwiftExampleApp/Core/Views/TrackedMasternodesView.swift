import SwiftDashSDK
import SwiftUI

/// Value-based navigation to the tracked masternode screens. The
/// destination is declared once, on the Identities list.
enum TrackedMasternodesRoute: Hashable {
    case list
    /// 32 wire-order bytes.
    case detail(proTxHash: Data)
}

/// Find a masternode no wallet here owns, follow it, and list the ones
/// already followed. Rust reads the search text, does the lookup and keeps
/// the registry; this view only shows what it answers.
struct TrackedMasternodesView: View {
    @EnvironmentObject var walletManager: PlatformWalletManager

    @State private var records: [PlatformMasternode] = []
    /// Why the list could not be read; `records` is then what was read before.
    @State private var listError: String?

    /// May hold a private key, so it is cleared once a lookup returned a
    /// result and when the view goes away. A refused text stays, masked,
    /// for another try.
    @State private var searchText = ""
    /// Off by default: the lookup shows the key's hash to a node.
    @State private var searchPlatform = false
    @State private var searching = false
    @State private var result: MasternodeLocateResult?
    @State private var searchError: String?
    /// Counts network switches, so a lookup that answers after one is
    /// dropped instead of offering another network's masternodes.
    @State private var networkGeneration = 0

    @State private var labelText = ""
    @State private var trackError: String?

    var body: some View {
        List {
            searchSection
            if let result {
                matchesSection(result)
            }
            trackedSection
        }
        .navigationTitle("Tracked Masternodes")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear { reload() }
        .onDisappear { searchText = "" }
        .refreshable { reload() }
        .onChange(of: ObjectIdentifier(walletManager)) { _, _ in
            networkGeneration += 1
            searchText = ""
            result = nil
            searchError = nil
            trackError = nil
            searching = false
            records = []
            reload()
        }
    }

    private func reload() {
        do {
            records = try walletManager.trackedMasternodes()
            listError = nil
        } catch {
            listError = PlatformRefusalText.describe(error)
        }
    }

    // MARK: - Find

    private var searchSection: some View {
        Section {
            SecureField("proTxHash, service address or key", text: $searchText)
                .secretTextEntry()
                .disabled(searching)
                .accessibilityIdentifier("trackedMasternodes.searchField")
            Toggle("Look up owner and payout keys on Platform", isOn: $searchPlatform)
                .accessibilityIdentifier("trackedMasternodes.searchPlatformToggle")
            Button {
                Task { await search() }
            } label: {
                HStack {
                    Label("Find", systemImage: "magnifyingglass")
                    Spacer()
                    if searching { ProgressView() }
                }
            }
            .disabled(searching || searchText.isEmpty)
            .accessibilityIdentifier("trackedMasternodes.searchButton")
            if let searchError {
                Text(searchError)
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("trackedMasternodes.searchError")
            }
        } header: {
            Text("Find a Masternode")
        } footer: {
            Text("The text is hidden because it can be a private key. "
                + "It is used for this search only and is never stored. "
                + "The Platform lookup shows the key's hash to a node.")
        }
    }

    private func search() async {
        Keyboard.close()
        let generation = networkGeneration
        searching = true
        result = nil
        searchError = nil
        trackError = nil
        do {
            let found = try await walletManager.locateMasternode(
                searchText, searchPlatform: searchPlatform)
            guard generation == networkGeneration else { return }
            result = found
            searchText = ""
        } catch {
            guard generation == networkGeneration else { return }
            searchError = PlatformRefusalText.describe(error)
        }
        searching = false
        reload()
    }

    private func matchesSection(_ result: MasternodeLocateResult) -> some View {
        Section("Matches") {
            if result.matches.isEmpty {
                Text("No masternode on the current list matches.")
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("trackedMasternodes.noMatches")
                if result.platformLookup == .notRequested {
                    Text("Owner and payout keys are found only with the Platform lookup on.")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
            }
            if result.platformLookup == .unavailable {
                Text("The Platform lookup failed, so owner and payout keys were not checked. "
                    + (result.platformError ?? ""))
                    .font(.caption)
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("trackedMasternodes.platformLookupError")
            }
            if result.matches.contains(where: { $0.inWalletId == nil && !isTracked($0) }) {
                TextField("Label (optional)", text: $labelText)
                    .accessibilityIdentifier("trackedMasternodes.labelField")
            }
            ForEach(result.matches, id: \.proTxHash) { match in
                TrackedMasternodeMatchRow(match: match, isTracked: isTracked(match)) {
                    track(match)
                }
            }
            if let trackError {
                Text(trackError)
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("trackedMasternodes.trackError")
            }
        }
    }

    /// Read from the current registry: the match's own `alreadyTracked` is
    /// from the time of the search, and the user can track or stop tracking
    /// while the matches are still on screen.
    private func isTracked(_ match: MasternodeLocateMatch) -> Bool {
        records.contains { $0.proTxHash == match.proTxHash }
    }

    private func track(_ match: MasternodeLocateMatch) {
        do {
            try walletManager.trackMasternode(proTxHash: match.proTxHash, label: labelText)
            labelText = ""
            trackError = nil
        } catch {
            trackError = PlatformRefusalText.describe(error)
        }
        reload()
    }

    // MARK: - Tracked

    private var trackedSection: some View {
        Section {
            if let listError {
                Text(listError)
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("trackedMasternodes.listError")
            } else if records.isEmpty {
                Text("No tracked masternodes. Find one above to follow it.")
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("trackedMasternodes.empty")
            }
            ForEach(records, id: \.proTxHash) { record in
                NavigationLink(
                    value: TrackedMasternodesRoute.detail(proTxHash: record.proTxHash)
                ) {
                    TrackedMasternodeRow(record: record)
                }
                .accessibilityIdentifier("trackedMasternodes.row.\(record.proTxHashShort)")
            }
        } header: {
            Text("Tracked")
        } footer: {
            if !walletManager.trackedMasternodesAreDurable {
                Text("Tracked masternodes are forgotten when the app closes.")
            }
        }
    }
}

// MARK: - Rows

private struct TrackedMasternodeMatchRow: View {
    let match: MasternodeLocateMatch
    let isTracked: Bool
    let track: () -> Void

    private var short: String { MasternodeDisplay.proTxHashShort(match.proTxHash) }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text(MasternodeDisplay.typeName(isEvonode: match.isEvonode))
                    .font(.subheadline)
                    .fontWeight(.semibold)
                Spacer()
                action
            }
            Text(match.serviceAddress ?? "No service address")
                .font(.caption)
                .foregroundColor(.secondary)
            HStack {
                Text(short)
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundColor(.secondary)
                Spacer()
                Text(status.displayName)
                    .font(.caption2)
                    .foregroundColor(MasternodeDisplay.color(of: status))
            }
            if !match.matchedKeys.isEmpty {
                Text("Key role: "
                    + match.matchedKeys.map(MasternodeDisplay.roleName).joined(separator: ", "))
                    .font(.caption2)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("trackedMasternodes.matchKeyRoles.\(short)")
            }
        }
        .padding(.vertical, 2)
    }

    /// A match is on the current list, so it is Active or PoSe-banned.
    private var status: MasternodeStatus { match.isValid ? .active : .inactive }

    @ViewBuilder
    private var action: some View {
        if match.inWalletId != nil {
            note("Already in a wallet")
        } else if isTracked {
            note("Already tracked")
        } else {
            Button("Track", action: track)
                .buttonStyle(.bordered)
                .accessibilityIdentifier("trackedMasternodes.track.\(short)")
        }
    }

    private func note(_ text: String) -> some View {
        Text(text)
            .font(.caption)
            .foregroundColor(.secondary)
            .accessibilityIdentifier("trackedMasternodes.matchNote.\(short)")
    }
}

private struct TrackedMasternodeRow: View {
    let record: PlatformMasternode

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text(record.label ?? "No label")
                    .font(.subheadline)
                    .fontWeight(.semibold)
                    .foregroundColor(record.label == nil ? .secondary : .primary)
                Spacer()
                Text(record.typeName)
                    .font(.caption2)
                    .fontWeight(.medium)
                    .foregroundColor(record.isEvonode ? .purple : .blue)
            }
            Text(record.serviceAddress ?? "No service address")
                .font(.caption)
                .foregroundColor(.secondary)
            HStack {
                Text(record.proTxHashShort)
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundColor(.secondary)
                Spacer()
                Text(record.statusKind.displayName)
                    .font(.caption2)
                    .fontWeight(.medium)
                    .foregroundColor(MasternodeDisplay.color(of: record.statusKind))
            }
        }
        .padding(.vertical, 2)
    }
}
