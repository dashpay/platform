import SwiftDashSDK
import SwiftUI

/// What one evonode says about itself, as rows to show.
enum EvonodeStatusRows {
    struct Row: Equatable, Identifiable {
        let label: String
        let value: String
        let id: String
    }

    /// Shown for a value the node left out, never a zero.
    static let notReported = "Not reported"

    static func rows(_ status: EvonodeStatus) -> [Row] {
        let software = status.version.software
        let drive = status.version.protocol?.drive
        let chain = status.chain
        return [
            Row(label: "DAPI", value: software?.dapi ?? notReported, id: "dapi"),
            Row(label: "Drive", value: software?.drive ?? notReported, id: "drive"),
            Row(label: "Tenderdash", value: software?.tenderdash ?? notReported, id: "tenderdash"),
            Row(
                label: "Protocol version",
                value: drive.map { "\($0.current) (next epoch \($0.nextEpoch), supports \($0.latest))" } ?? notReported,
                id: "protocolVersion"),
            Row(label: "Network", value: status.network.chainId, id: "network"),
            Row(label: "Peers", value: "\(status.network.peersCount)", id: "peers"),
            Row(label: "Platform height", value: "\(chain.latestBlockHeight)", id: "platformHeight"),
            Row(label: "Highest peer height", value: "\(chain.maxPeerBlockHeight)", id: "peerHeight"),
            Row(
                label: "Core chain-locked height",
                value: chain.coreChainLockedHeight.map(String.init) ?? notReported, id: "coreHeight"),
            Row(label: "Catching up", value: chain.catchingUp ? "Yes" : "No", id: "catchingUp"),
            Row(label: "Epoch", value: status.time.epoch.map(String.init) ?? notReported, id: "epoch"),
            Row(
                label: "Latest block",
                value: status.time.blockDate.map { AppDate.formatted($0) } ?? notReported, id: "blockTime"),
        ]
    }
}

/// Asks exactly one evonode for its own status (SYS-20). The address starts
/// as the masternode's own and can be changed to ask another node.
struct EvonodeStatusSection: View {
    /// `https://<host>:<port>` of the masternode shown; `nil` while unknown.
    let nodeAddress: String?

    @EnvironmentObject private var platformState: AppState
    @State private var address = ""
    @State private var status: EvonodeStatus?
    @State private var errorText: String?
    @State private var isAsking = false
    @State private var submissions = InputBoundSubmissions()

    var body: some View {
        Section {
            TextField("https://host:port", text: $address)
                .machineTextEntry()
                .keyboardType(.URL)
                .accessibilityIdentifier("evonodeStatus.address")
            Button(action: ask) {
                HStack {
                    Label("Ask This Node", systemImage: "antenna.radiowaves.left.and.right")
                    Spacer()
                    if isAsking { ProgressView() }
                }
            }
            .disabled(isAsking || address.isEmpty)
            .accessibilityIdentifier("evonodeStatus.submit")
            if let errorText {
                Text(errorText)
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("evonodeStatus.error")
            }
            if let status {
                MasternodeCopyRow(label: "Node id", value: status.node.id)
                    .accessibilityIdentifier("evonodeStatus.nodeId")
                MasternodeCopyRow(
                    label: "proTxHash", value: status.node.proTxHash ?? EvonodeStatusRows.notReported)
                    .accessibilityIdentifier("evonodeStatus.proTxHash")
                ForEach(EvonodeStatusRows.rows(status)) { row in
                    MasternodeDetailRow(label: row.label, value: row.value)
                        .accessibilityElement(children: .combine)
                        .accessibilityIdentifier("evonodeStatus.\(row.id)")
                }
            }
        } header: {
            Text("Node Status")
        } footer: {
            Text("The node describes itself. Nothing in the answer is proved, and no other node is asked.")
        }
        .onAppear { useNodeAddress(nodeAddress) }
        .onChange(of: nodeAddress) { _, new in useNodeAddress(new) }
        .onChange(of: address) { _, _ in clear() }
    }

    /// Only into an empty field: an address that was typed stays.
    private func useNodeAddress(_ nodeAddress: String?) {
        if address.isEmpty, let nodeAddress { address = nodeAddress }
    }

    private func clear() {
        submissions.invalidate()
        isAsking = false
        status = nil
        errorText = nil
    }

    private func ask() {
        Keyboard.close()
        clear()
        guard let sdk = platformState.sdk else {
            errorText = "Platform SDK not ready"
            return
        }
        let submission = submissions.submit(connection: platformState.sdkGeneration)
        let asked = address.trimmingCharacters(in: .whitespacesAndNewlines)
        isAsking = true
        Task {
            // The FFI call blocks, so it runs off the main actor.
            let result = await Task.detached(priority: .userInitiated) {
                Result { try sdk.getEvonodeStatus(address: asked) }
            }.value
            guard submissions.isCurrent(submission) else { return }
            isAsking = false
            guard submissions.isCurrent(submission, connection: platformState.sdkGeneration) else { return }
            switch result {
            case .success(let answer): status = answer
            case .failure(let error): errorText = "The node did not answer. \(PlatformRefusalText.describe(error))"
            }
        }
    }
}
