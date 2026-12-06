import SwiftDashSDK
import SwiftUI

/// Modal for casting a contested DPNS vote as one of the wallet's own
/// masternodes, signed inside the wallet with its HD voting key
/// (`PlatformWalletManager.castMasternodeContestedResourceVote`). No voting
/// private key is loaded, typed or shown: the sheet names the masternode and
/// the choice, and Rust finds and derives the key.
struct WalletMasternodeVoteSheet: View {
    let contestName: String
    let contenders: [ContestContender]
    let walletId: Data
    let isCasting: Bool
    let onSubmit: (_ choice: ContestedResourceVoteChoice, _ proTxHash: Data) async -> Void

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @Environment(\.dismiss) private var dismiss

    private enum Selection: Hashable {
        case contender(Data)
        case abstain
        case lock
    }

    @State private var selection: Selection = .abstain
    @State private var masternodes: [PlatformMasternode] = []
    @State private var selectedProTxHash: Data?

    var body: some View {
        NavigationView {
            Form {
                Section("Voting on") {
                    Text("\(contestName).dash")
                        .font(.headline)
                        .foregroundColor(.blue)
                }

                Section("Your Choice") {
                    Picker("Vote", selection: $selection) {
                        ForEach(contenders) { contender in
                            Text(contender.identityId.toHexString().prefix(12) + "…")
                                .tag(Selection.contender(contender.identityId))
                        }
                        Text("Abstain").tag(Selection.abstain)
                        Text("Lock (no winner)").tag(Selection.lock)
                    }
                    .pickerStyle(.inline)
                    .accessibilityIdentifier("walletMasternodeVote.choice")
                }

                Section {
                    if masternodes.isEmpty {
                        Text("This wallet has no masternode with a registered voting key.")
                            .font(.caption)
                            .foregroundColor(.secondary)
                            .accessibilityIdentifier("walletMasternodeVote.noMasternode")
                    } else {
                        Picker("Masternode", selection: $selectedProTxHash) {
                            ForEach(masternodes, id: \.proTxHash) { masternode in
                                Text(Self.label(masternode))
                                    .tag(Optional(masternode.proTxHash))
                            }
                        }
                        .accessibilityIdentifier("walletMasternodeVote.masternode")
                    }
                } header: {
                    Text("Wallet Masternode")
                } footer: {
                    Text("The wallet signs with the voting key the masternode registered, if that key is one of its own. The key is derived inside the wallet and is not shown or stored here.")
                }

                Section {
                    Button {
                        guard let proTxHash = selectedProTxHash else { return }
                        let choice = resolvedChoice
                        Task { await onSubmit(choice, proTxHash) }
                    } label: {
                        if isCasting {
                            HStack {
                                ProgressView()
                                Text("Broadcasting…")
                            }
                        } else {
                            Text("Submit Vote")
                        }
                    }
                    .disabled(isCasting || selectedProTxHash == nil)
                    .accessibilityIdentifier("walletMasternodeVote.submit")
                }
            }
            .navigationTitle("Vote with Wallet Masternode")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .disabled(isCasting)
                }
            }
            // A swipe would hide the broadcast in flight; keep the sheet up.
            .interactiveDismissDisabled(isCasting)
            .onAppear(perform: loadMasternodes)
        }
    }

    private var resolvedChoice: ContestedResourceVoteChoice {
        switch selection {
        case .contender(let identityId):
            return .towardsIdentity(identityId.toBase58String())
        case .abstain:
            return .abstain
        case .lock:
            return .lock
        }
    }

    /// The wallet's masternodes that have a voting key on record. Whether
    /// that key is the wallet's own is Rust's to decide when the vote is cast.
    private func loadMasternodes() {
        masternodes = walletManager.masternodes(for: walletId)
            .filter { $0.votingKeyHash != nil }
            .sorted { $0.orderIndex < $1.orderIndex }
        if selectedProTxHash == nil {
            selectedProTxHash = masternodes.first?.proTxHash
        }
    }

    private static func label(_ masternode: PlatformMasternode) -> String {
        let kind = masternode.isEvonode ? "Evonode" : "Masternode"
        // Wire order reversed: the hex Core displays.
        let hex = Data(masternode.proTxHash.reversed()).toHexString().prefix(8)
        return "\(kind) \(masternode.typeIndex) (\(hex)…)"
    }
}
