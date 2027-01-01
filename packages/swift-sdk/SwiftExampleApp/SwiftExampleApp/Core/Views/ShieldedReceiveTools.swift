import SwiftDashSDK
import SwiftUI

/// Whether an address the user typed is one of a wallet's own shielded
/// addresses, as the wallet says it (`isOwnShieldedAddress`).
enum ShieldedAddressOwnership: Equatable {
    case notAnAddress
    case own
    case notOwn
    /// The wallet has no shielded account to compare with yet.
    case notKnown
    case failed(String)

    /// Nil where nothing was typed.
    init?(text: String, network: Network, isOwn: (Data) throws -> Bool?) {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return nil }
        guard case .orchard(let raw43) = DashAddress.parse(text, network: network).type else {
            self = .notAnAddress
            return
        }
        do {
            switch try isOwn(raw43) {
            case true?: self = .own
            case false?: self = .notOwn
            case nil: self = .notKnown
            }
        } catch {
            self = .failed(error.localizedDescription)
        }
    }

    var text: String {
        switch self {
        case .notAnAddress: return "This is no shielded address on this network."
        case .own: return "Yes, this address belongs to this wallet."
        case .notOwn: return "No, this address does not belong to this wallet."
        case .notKnown: return "Not known: this wallet's shielded account is not ready yet."
        case .failed(let reason): return "It could not be checked: \(reason)"
        }
    }

    var identifier: String {
        switch self {
        case .notAnAddress: return "receive.shielded.check.notAnAddress"
        case .own: return "receive.shielded.check.own"
        case .notOwn: return "receive.shielded.check.notOwn"
        case .notKnown: return "receive.shielded.check.notKnown"
        case .failed: return "receive.shielded.check.failed"
        }
    }
}

/// Under the shielded receive address: a fresh one for the next payer, the way
/// back to the default one, and the check of an address.
struct ShieldedReceiveControls: View {
    let walletId: Data
    let network: Network
    /// The fresh address shown in place of the default one, nil for that one.
    @Binding var freshAddress: String?

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @State private var problem: String?
    @State private var isChecking = false

    var body: some View {
        VStack(spacing: 8) {
            Text(freshAddress == nil
                ? "This is the default address. Give each payer a fresh one, and they cannot tell that they pay "
                    + "the same wallet."
                : "A fresh address. What arrives at it is part of this wallet's shielded balance, also after a "
                    + "restore. It is not kept in a list, so copy it now.")
                .font(.caption2)
                .foregroundColor(.secondary)
                .multilineTextAlignment(.center)
                .accessibilityIdentifier("receive.shielded.note")
            HStack {
                Button("New address", action: draw)
                    .accessibilityIdentifier("receive.shielded.fresh")
                if freshAddress != nil {
                    Button("Default address") { freshAddress = nil }
                        .accessibilityIdentifier("receive.shielded.default")
                }
                Button("Check an address") { isChecking = true }
                    .accessibilityIdentifier("receive.shielded.check")
            }
            .buttonStyle(.bordered)
            .font(.caption)
            if let problem {
                Text(problem)
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("receive.shielded.freshError")
            }
        }
        .padding(.horizontal)
        .sheet(isPresented: $isChecking) {
            ShieldedAddressCheckView(walletId: walletId, network: network)
        }
    }

    private func draw() {
        do {
            guard let raw = try walletManager.shieldedFreshAddress(walletId: walletId),
                  let address = DashAddress.encodeOrchard(rawBytes: raw, network: network)
            else {
                problem = "This wallet's shielded account is not ready yet."
                return
            }
            freshAddress = address
            problem = nil
        } catch {
            problem = error.localizedDescription
        }
    }
}

/// Tells whether a typed shielded address is this wallet's.
private struct ShieldedAddressCheckView: View {
    let walletId: Data
    let network: Network

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @Environment(\.dismiss) private var dismiss
    @State private var text = ""
    @State private var ownership: ShieldedAddressOwnership?

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Shielded address", text: $text, axis: .vertical)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .font(.system(.caption, design: .monospaced))
                        .accessibilityIdentifier("receive.shielded.check.address")
                    if let ownership {
                        Text(ownership.text)
                            .accessibilityIdentifier(ownership.identifier)
                    }
                } footer: {
                    Text("Every address this wallet ever gave out is recognised, the default one and the fresh ones.")
                }
            }
            .navigationTitle("Is this address mine?")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Done") { dismiss() }
                        .accessibilityIdentifier("receive.shielded.check.done")
                }
            }
            .onChange(of: text) { _, text in
                ownership = ShieldedAddressOwnership(text: text, network: network) {
                    try walletManager.isOwnShieldedAddress(walletId: walletId, raw43: $0)
                }
            }
        }
    }
}
