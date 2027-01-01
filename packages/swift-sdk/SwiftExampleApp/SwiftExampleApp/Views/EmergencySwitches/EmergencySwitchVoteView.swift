import SwiftData
import SwiftDashSDK
import SwiftUI

/// One emergency switch: the evonodes that flipped it, and an evonode's own
/// flip or its withdrawal (VOTE-27).
///
/// Platform decides what a vote does: who may flip, how often, and when the
/// flips pause the feature. The voter is picked as in every vote sheet.
struct EmergencySwitchVoteView: View {
    /// The switch's camelCase name, as Rust returns it.
    let switchName: String

    @EnvironmentObject private var appState: AppState
    @Environment(\.modelContext) private var modelContext
    @State private var voter: MasternodeVoter?
    @State private var pendingFlip: Bool?
    @State private var isCasting = false
    @State private var resultText: String?
    @State private var resultIsError = false

    @State private var flips: [EmergencySwitchFlip]?
    @State private var hasMoreFlips = false
    @State private var flipsError: String?
    @State private var loadGeneration = 0

    private static let pageSize: UInt16 = 100

    var body: some View {
        Form {
            Section {
                Text(EmergencySwitchUI.displayName(switchName))
                    .font(.headline)
                    .accessibilityIdentifier("emergencySwitchVote.switch")
            } footer: {
                Text("When enough evonodes flip this switch, Platform pauses the feature for everyone on the network. On a small network one evonode can be enough.")
            }
            MasternodeVoterSection(accessibilityPrefix: "emergencySwitchVote", voter: $voter)
            voteSection
            flipsSection
        }
        .navigationTitle("Emergency Switch")
        .navigationBarTitleDisplayMode(.inline)
        .task(id: appState.sdkGeneration) { await loadFlips(more: false) }
        .refreshable { await loadFlips(more: false) }
        .confirmationDialog(
            pendingFlip == false ? "Withdraw the flip?" : "Flip this switch?",
            isPresented: Binding(get: { pendingFlip != nil }, set: { if !$0 { pendingFlip = nil } }),
            titleVisibility: .visible,
            presenting: pendingFlip
        ) { flipped in
            Button(flipped ? "Flip" : "Withdraw", role: .destructive) { Task { await cast(flipped: flipped) } }
                .accessibilityIdentifier("emergencySwitchVote.confirm")
            Button("Cancel", role: .cancel) {}
        } message: { flipped in
            Text(EmergencySwitchVoteText.confirmation(
                flipped: flipped, switchTitle: EmergencySwitchUI.displayName(switchName),
                network: appState.currentNetwork.displayName))
        }
    }

    private var voteSection: some View {
        Section {
            Button("Flip the Switch", role: .destructive) { pendingFlip = true }
                .disabled(!canCast)
                .accessibilityIdentifier("emergencySwitchVote.flip")
            Button("Withdraw the Flip") { pendingFlip = false }
                .disabled(!canCast)
                .accessibilityIdentifier("emergencySwitchVote.withdraw")
            if isCasting { ProgressView() }
            if let resultText {
                Text(resultText)
                    .font(.caption)
                    .foregroundColor(resultIsError ? .orange : .green)
                    .accessibilityIdentifier("emergencySwitchVote.result")
            }
        } header: {
            Text("Vote")
        } footer: {
            Text("Only an evonode's vote counts, and it can change a limited number of times.")
        }
    }

    private var canCast: Bool { !isCasting && voter?.canCast == true }

    private var flipsSection: some View {
        Section {
            if let flips {
                Text(EmergencySwitchVoteText.count(flips, hasMore: hasMoreFlips))
                    .accessibilityIdentifier("emergencySwitchVote.flips")
                ForEach(flips, id: \.proTxHash) { flip in
                    VStack(alignment: .leading, spacing: 2) {
                        Text(flip.proTxHashBytes.map(MasternodeDisplay.proTxHashHex) ?? flip.proTxHash)
                            .font(.system(.caption2, design: .monospaced))
                        Text(EmergencySwitchVoteText.state(flip))
                            .font(.caption)
                            .foregroundColor(.secondary)
                    }
                    .accessibilityElement(children: .combine)
                    .accessibilityIdentifier("emergencySwitchVote.flip.\(flip.proTxHash)")
                }
                if hasMoreFlips {
                    Button("Load More") { Task { await loadFlips(more: true) } }
                        .accessibilityIdentifier("emergencySwitchVote.flips.more")
                }
            } else if flipsError == nil {
                ProgressView()
            }
            if let flipsError {
                Text(flipsError)
                    .font(.caption)
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("emergencySwitchVote.flips.error")
            }
        } header: {
            Text("Evonodes")
        } footer: {
            Text("By proTxHash, as Core displays it. Pull to refresh.")
        }
    }

    private func loadFlips(more: Bool) async {
        loadGeneration += 1
        let generation = loadGeneration
        guard let sdk = appState.sdk else {
            flipsError = "SDK not initialized"
            return
        }
        let known = more ? flips ?? [] : []
        do {
            let page = try await sdk.emergencySwitchFlips(
                emergencySwitch: switchName, startAfterProTxHash: known.last?.proTxHashBytes,
                limit: Self.pageSize)
            guard generation == loadGeneration, appState.sdk === sdk else { return }
            flips = known + page
            hasMoreFlips = page.count == Int(Self.pageSize)
            flipsError = nil
        } catch {
            guard generation == loadGeneration, appState.sdk === sdk else { return }
            if !more { flips = nil }
            flipsError = "The flips could not be read: \(error.localizedDescription)"
        }
    }

    private func cast(flipped: Bool) async {
        guard canCast, let voter, let sdk = appState.sdk else { return }
        Keyboard.close()
        let name = switchName
        let call = MasternodeVoteCall { proTxHash, votingAddress, signer in
            try await sdk.castEmergencySwitchVote(
                emergencySwitch: name, flipped: flipped, proTxHash: proTxHash,
                votingAddress: votingAddress, signer: signer)
        }
        #if DEBUG
        .allowingTypedKey { proTxHash, votingPrivateKey in
            try await sdk.castEmergencySwitchVote(
                emergencySwitch: name, flipped: flipped, proTxHash: proTxHash,
                votingPrivateKey: votingPrivateKey)
        }
        #endif
        isCasting = true
        resultText = nil
        do {
            try await call.run(as: voter, modelContainer: modelContext.container, sdk: sdk)
            resultText = flipped ? "Platform accepted the flip." : "Platform accepted the withdrawal."
            resultIsError = false
        } catch {
            resultText = "The vote was not confirmed: \(PlatformRefusalText.describe(error)) "
                + "Look for this evonode in the list below before voting again."
            resultIsError = true
        }
        isCasting = false
        await loadFlips(more: false)
    }
}

enum EmergencySwitchVoteText {
    static func confirmation(flipped: Bool, switchTitle: String, network: String) -> String {
        flipped
            ? "This votes to trigger \"\(switchTitle)\" on \(network). If enough evonodes have flipped it, the feature is paused for the whole network."
            : "This takes back the evonode's flip of \"\(switchTitle)\" on \(network). It uses one of the evonode's limited changes."
    }

    static func state(_ flip: EmergencySwitchFlip) -> String {
        "\(flip.flipped ? "Flipped" : "Withdrawn"), \(flip.changes == 1 ? "1 change" : "\(flip.changes) changes")"
    }

    /// A page that was full may not be the last, so the count says so.
    static func count(_ flips: [EmergencySwitchFlip], hasMore: Bool) -> String {
        guard !flips.isEmpty else { return "No evonode has voted on this switch" }
        let flipped = flips.filter(\.flipped).count
        return "\(flipped) flipped, \(flips.count - flipped) withdrawn\(hasMore ? ", more to load" : "")"
    }
}
