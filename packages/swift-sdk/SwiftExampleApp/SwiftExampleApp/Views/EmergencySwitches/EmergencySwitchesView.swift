import SwiftUI
import SwiftDashSDK

/// Emergency switches (protocol version 16): evonode-voted switches that
/// pause or turn off one Platform feature each.
///
/// Lists every switch `SDK.emergencySwitches()` returns, in its order, with
/// where it stands: off, paused, or not paused, the share of evonodes that
/// flipped it, and when a pause ends; and the block the read describes.
/// Rust decides everything shown: which switches exist (those of the
/// answering block's protocol version), their names, and whether each is
/// paused or off at the time of that block. A row opens the switch's flips and
/// an evonode's vote on it (`EmergencySwitchVoteView`).
struct EmergencySwitchesView: View {
    @EnvironmentObject var appState: AppState

    /// The last read; `nil` until one returned, so an empty list reads as
    /// empty rather than as not loaded yet. A refresh keeps it on screen,
    /// with the block it describes, until the new read returns.
    @State private var snapshot: EmergencySwitchSnapshot?
    @State private var isLoading = false
    @State private var errorMessage: String?
    /// Bumped on every load so a read that returns after a newer one started
    /// is dropped.
    @State private var loadGeneration = 0

    var body: some View {
        List {
            if let errorMessage {
                Section {
                    Label(errorMessage, systemImage: "exclamationmark.triangle")
                        .font(.caption)
                        .foregroundColor(.orange)
                        .accessibilityIdentifier("emergencySwitches.error")
                } footer: {
                    Text("Emergency switches exist from protocol version 16; a network at an earlier version refuses the read.")
                }
            } else {
                if let snapshot {
                    Section {
                        if !snapshot.switches.isEmpty {
                            EmergencySwitchSummaryRow(summary: EmergencySwitchUI.summary(of: snapshot))
                        }
                        Label(EmergencySwitchUI.blockText(of: snapshot), systemImage: "cube")
                            .font(.caption)
                            .foregroundColor(.secondary)
                            .accessibilityElement(children: .combine)
                            .accessibilityIdentifier("emergencySwitches.block")
                    }
                }

                Section {
                    if let snapshot, !snapshot.switches.isEmpty {
                        ForEach(snapshot.switches) { status in
                            NavigationLink(
                                destination: EmergencySwitchVoteView(switchName: status.emergencySwitch)
                            ) {
                                EmergencySwitchRow(row: EmergencySwitchUI.row(for: status))
                            }
                        }
                    } else {
                        if isLoading {
                            HStack {
                                ProgressView()
                                Text("Loading emergency switches…")
                                    .font(.caption)
                                    .foregroundColor(.secondary)
                            }
                            .accessibilityIdentifier("emergencySwitches.loading")
                        } else if snapshot != nil {
                            Text("No emergency switches at this protocol version")
                                .font(.caption)
                                .foregroundColor(.secondary)
                                .accessibilityIdentifier("emergencySwitches.empty")
                        }
                    }
                } header: {
                    Text("Switches")
                } footer: {
                    Text("Paused and off are Platform's answer for the block named above, not the device clock. Pull to refresh to read again.")
                }
            }
        }
        .navigationTitle("Emergency Switches")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .navigationBarTrailing) {
                Button {
                    Task { await reload() }
                } label: {
                    Image(systemName: "arrow.clockwise")
                }
                .disabled(isLoading || appState.sdk == nil)
                .accessibilityLabel("Refresh emergency switches")
                .accessibilityIdentifier("emergencySwitches.refresh")
            }
        }
        .refreshable {
            await reload()
        }
        // Keyed on the SDK: a network or endpoint switch swaps it, and the
        // list is then read again from the new one. The previous network's
        // list is not shown meanwhile; a refresh keeps the list, and the
        // block it describes, until the new read returns.
        .task(id: sdkKey) {
            snapshot = nil
            await reload()
        }
    }

    /// Identity of the SDK the list was read from, for the task key.
    private var sdkKey: String {
        appState.sdk.map { "\(ObjectIdentifier($0).hashValue)" } ?? "none"
    }

    // MARK: - Loading

    private func reload() async {
        loadGeneration += 1
        let generation = loadGeneration
        guard let sdk = appState.sdk else {
            snapshot = nil
            errorMessage = "SDK not initialized"
            return
        }
        isLoading = true
        errorMessage = nil
        defer {
            if generation == loadGeneration { isLoading = false }
        }

        do {
            let read = try await sdk.emergencySwitches()
            // Drop a read a newer load superseded, or one from an SDK that
            // was swapped while it ran.
            guard generation == loadGeneration, appState.sdk === sdk else { return }
            snapshot = read
        } catch {
            guard generation == loadGeneration, appState.sdk === sdk else { return }
            snapshot = nil
            errorMessage = "Loading failed: \(error.localizedDescription)"
        }
    }
}

/// The line above the list: all clear, or how many switches are off and
/// paused.
private struct EmergencySwitchSummaryRow: View {
    let summary: EmergencySwitchUI.Summary

    var body: some View {
        Label {
            Text(EmergencySwitchUI.summaryText(summary))
                .font(.subheadline.weight(.semibold))
        } icon: {
            switch summary {
            case .allClear:
                Image(systemName: "checkmark.shield")
                    .foregroundColor(.green)
            case .incident:
                Image(systemName: "exclamationmark.octagon")
                    .foregroundColor(.red)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("emergencySwitches.summary")
    }
}

/// One switch.
private struct EmergencySwitchRow: View {
    let row: EmergencySwitchUI.Row

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(row.title)
                .font(.headline)
            Text(row.name)
                .font(.system(.caption2, design: .monospaced))
                .foregroundColor(.secondary)
                .lineLimit(1)
                .truncationMode(.middle)

            Label(row.stateText, systemImage: stateImage)
                .font(.subheadline)
                .foregroundColor(stateColor)
                .accessibilityIdentifier("emergencySwitches.row.\(row.name).state")

            Group {
                Label(row.flipShareText, systemImage: "person.3")
                    .accessibilityIdentifier("emergencySwitches.row.\(row.name).share")
                Label(row.pauseTiersSpentText, systemImage: "pause.circle")
                    .accessibilityIdentifier("emergencySwitches.row.\(row.name).pauseTiers")
                if let lastPauseEndedText = row.lastPauseEndedText {
                    Label(lastPauseEndedText, systemImage: "clock.arrow.circlepath")
                        .accessibilityIdentifier("emergencySwitches.row.\(row.name).lastPauseEnded")
                }
            }
            .font(.caption)
            .foregroundColor(.secondary)
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("emergencySwitches.row.\(row.name)")
    }

    private var stateImage: String {
        switch row.state {
        case .off: return "xmark.octagon.fill"
        case .paused: return "pause.circle.fill"
        case .notPaused: return "checkmark.circle"
        }
    }

    private var stateColor: Color {
        switch row.state {
        case .off: return .red
        case .paused: return .orange
        case .notPaused: return .green
        }
    }
}
