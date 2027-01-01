import SwiftDashSDK
import SwiftUI

/// The private key exchanges of one identity: the step two identities take before
/// they can write private documents to each other (protocol version 16). This is
/// not a contact request. Add Contact sends one of those, and writes the exchange
/// it needs by itself.
struct PrivateKeyExchangesView: View {
    let identity: PersistentIdentity

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @ObservedObject private var exchanges = PrivateKeyExchanges.shared
    @State private var recipient: RecipientSelection?
    @State private var isConfirming = false

    static let aboutText = "A private key exchange lets two identities write private documents to each other. It "
        + "adds no contact and asks for none: use Add Contact for a contact request."

    static let costText = "It is paid from this wallet's shielded balance, so what is written on chain names "
        + "neither identity. The nodes asked for the two identities' keys do see which ones are looked up. It adds "
        + "no contact."

    private var state: PrivateKeyExchanges.State { exchanges.state(of: identity.identityId) }

    private var wallet: ManagedPlatformWallet? {
        identity.wallet.flatMap { walletManager.wallet(for: $0.walletId) }
    }

    var body: some View {
        List {
            Section {
                Text(Self.aboutText)
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("keyExchange.about")
            }
            if let wallet {
                listSection(wallet)
                sendSection(wallet)
            } else {
                Text("The wallet of this identity is not loaded.")
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("keyExchange.noWallet")
            }
        }
        .navigationTitle("Private Key Exchanges")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear { if let wallet { exchanges.list(identity.identityId, list(wallet)) } }
    }

    // MARK: - List

    private func listSection(_ wallet: ManagedPlatformWallet) -> some View {
        let state = state
        return Section {
            if state.isKnownEmpty {
                Text("This identity has no private key exchanges.")
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("keyExchange.empty")
            }
            ForEach(Array(state.exchanges.enumerated()), id: \.offset) { index, exchange in
                row(exchange)
                    .accessibilityElement(children: .combine)
                    .accessibilityIdentifier("keyExchange.row.\(index)")
            }
            Text(state.read.text)
                .font(.caption)
                .foregroundColor(.secondary)
                .accessibilityIdentifier("keyExchange.sync.result")
            if let problem = state.listProblem {
                Text("The list could not be refreshed: \(problem)")
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("keyExchange.listProblem")
            }
            Button {
                Task {
                    await exchanges.read(
                        identity.identityId,
                        sync: { try await wallet.syncKeyExchanges(secretStore: KeyExchangeSecretStore()) },
                        list: list(wallet))
                }
            } label: {
                HStack {
                    Text("Read key exchanges")
                    if state.read == .reading {
                        Spacer()
                        ProgressView()
                    }
                }
            }
            .disabled(state.read == .reading)
            .accessibilityIdentifier("keyExchange.sync")
        } header: {
            Text("Key exchanges (\(state.exchanges.count))")
        }
    }

    private func row(_ exchange: KeyExchange) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Label(
                exchange.initiatedByOwner ? "Sent by this identity" : "Received",
                systemImage: exchange.initiatedByOwner ? "arrow.up.right" : "arrow.down.left")
            Text(exchange.counterpartyId.toBase58String())
                .font(.caption.monospaced())
                .lineLimit(1)
                .truncationMode(.middle)
            Text("Block \(String(exchange.blockHeight)), "
                + AppDate.formatted(Date(timeIntervalSince1970: Double(exchange.blockTimeMs) / 1000)))
                .font(.caption)
                .foregroundColor(.secondary)
        }
    }

    // MARK: - Send

    private func sendSection(_ wallet: ManagedPlatformWallet) -> some View {
        Section {
            RecipientPickerView(
                selection: $recipient, wallet: wallet, network: identity.network, exclude: identity.identityId)
            if let send = state.send {
                sendRows(send)
            }
            ForEach(state.otherHolds) { held in
                endingRows(held.ending, to: held.recipientId, identifier: "keyExchange.held")
            }
            Button("Send a private key exchange") { isConfirming = true }
                .disabled(recipient.map { !state.maySend(to: $0.identityId) } ?? true)
                .accessibilityIdentifier("keyExchange.send")
                .alert("Send a private key exchange?", isPresented: $isConfirming, presenting: recipient) { to in
                    Button("Send and pay") { send(to: to.identityId, from: wallet) }
                        .accessibilityIdentifier("keyExchange.send.confirm")
                    Button("Cancel", role: .cancel) {}
                } message: { to in
                    Text("To \(to.label). \(Self.costText)")
                }
        } header: {
            Text("New key exchange")
        } footer: {
            Text("One is enough for two identities, whoever sends it. " + Self.costText)
        }
    }

    @ViewBuilder
    private func sendRows(_ send: PrivateKeyExchanges.Send) -> some View {
        if let ending = send.ending {
            endingRows(ending, to: send.recipientId, identifier: "keyExchange.send.result")
        } else {
            HStack(spacing: 10) {
                ProgressView()
                Text("Sending to \(shortIdentityId(send.recipientId)). This can take a minute.")
                    .font(.caption)
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("keyExchange.send.running")
        }
    }

    /// How a send to `recipientId` ended, with the release where it has one.
    @ViewBuilder
    private func endingRows(
        _ ending: PrivateKeyExchanges.Ending, to recipientId: Data, identifier: String
    ) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Label(ending.title, systemImage: Self.icon(ending))
                .font(.headline)
                .foregroundColor(Self.tint(ending))
            Text("To \(shortIdentityId(recipientId)). \(ending.text)")
                .font(.caption)
        }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier(identifier)
        if case .failed(let failure) = ending {
            ReleasePaymentHoldButton(failure: failure) {
                exchanges.release(from: identity.identityId, to: recipientId)
            }
        }
    }

    private static func icon(_ ending: PrivateKeyExchanges.Ending) -> String {
        switch ending {
        case .proved: return "checkmark.circle.fill"
        case .notReadBack: return FailureMark.unsettled.icon
        case .failed(let failure): return failure.mark.icon
        }
    }

    private static func tint(_ ending: PrivateKeyExchanges.Ending) -> Color {
        switch ending {
        case .proved: return .green
        case .notReadBack: return FailureMark.unsettled.tint
        case .failed(let failure): return failure.mark.tint
        }
    }

    // MARK: - Calls

    private func list(_ wallet: ManagedPlatformWallet) -> @MainActor () throws -> [KeyExchange] {
        { [identityId = identity.identityId] in try wallet.keyExchanges(ownerId: identityId) }
    }

    private func send(to recipientId: Data, from wallet: ManagedPlatformWallet) {
        let (manager, identityId, list) = (walletManager, identity.identityId, list(wallet))
        Task {
            await exchanges.send(from: identityId, to: recipientId, {
                try await manager.sendKeyExchange(
                    walletId: wallet.walletId, resolver: MnemonicResolver(),
                    secretStore: KeyExchangeSecretStore(), initiatorIdentityId: identityId,
                    recipientIdentityId: recipientId)
            }, list: list)
        }
    }
}
