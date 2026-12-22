import SwiftUI
import SwiftDashSDK

/// Sync tab section under Platform Sync Status: the "Stream platform addresses" toggle, the
/// app's preference (`PlatformAddressStreamingPreference`), and what the active manager's state
/// transition watch reports, read-only. Rust decides what the watch streams and when it runs;
/// this view sets the preference and shows its two flags.
struct PlatformAddressStreamingSection: View {
    @EnvironmentObject var walletManager: PlatformWalletManager
    @EnvironmentObject var walletManagerStore: WalletManagerStore

    @AppStorage(PlatformAddressStreamingPreference.key) private var streamEnabled = false
    @State private var watchRunning: Bool?
    @State private var streaming: Bool?
    @State private var errorText: String?

    var body: some View {
        Section {
            Toggle("Stream platform addresses", isOn: $streamEnabled)
                .accessibilityIdentifier("sync.platform.streamAddressesToggle")
                .onChange(of: streamEnabled) { _, _ in
                    walletManagerStore.applyStreamPlatformAddressesPreference()
                    refresh()
                }
            flagRow("Watch running", watchRunning, identifier: "sync.platform.watchRunning")
            flagRow("Streaming", streaming, identifier: "sync.platform.watchStreaming")
            if let errorText {
                Text(errorText)
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("sync.platform.watchError")
            }
        } header: {
            Text("Platform Address Streaming")
        } footer: {
            Text(PlatformAddressStreamingPreference.privacyNote)
                .accessibilityIdentifier("sync.platform.streamAddressesNote")
        }
        // The flags change as the sync coordinators start and the watch connects: read them
        // while the section is on screen, again for a replaced manager.
        .task(id: ObjectIdentifier(walletManager)) {
            while !Task.isCancelled {
                refresh()
                try? await Task.sleep(for: .seconds(2))
            }
        }
    }

    private func flagRow(_ label: String, _ value: Bool?, identifier: String) -> some View {
        HStack {
            Text(label)
                .font(.subheadline)
                .foregroundColor(.secondary)
            Spacer()
            Text(value.map { $0 ? "Yes" : "No" } ?? "Unknown")
                .font(.subheadline)
                .accessibilityIdentifier(identifier)
        }
    }

    private func refresh() {
        do {
            watchRunning = try walletManager.isStateTransitionWatchRunning()
            streaming = try walletManager.isStateTransitionWatchStreaming()
            let applied = try walletManager.streamsPlatformAddresses()
            errorText = applied == streamEnabled
                ? nil
                : "The wallet manager did not take this setting; it streams platform addresses: \(applied ? "on" : "off")."
        } catch {
            watchRunning = nil
            streaming = nil
            errorText = error.localizedDescription
        }
    }
}
