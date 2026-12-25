import SwiftUI
import SwiftData
import SwiftDashSDK

/// Adds the keys an identity lacks for key exchanges (protocol version 16).
/// The wallet says which it lacks and derives them; this only passes them from
/// one call to the other.
enum KeyExchangeKeysSetup {
    /// `prePersist` is `ManagedPlatformWallet.prePersistKeyExchangeKeys`, which
    /// stores the private keys and gives the public ones, and `update` the
    /// identity update that adds them. None given means none is needed, so
    /// nothing is updated.
    @MainActor
    static func add(
        prePersist: () async throws -> [ManagedPlatformWallet.IdentityPubkey],
        update: ([ManagedPlatformWallet.IdentityPubkey]) async throws -> Void
    ) async throws {
        let keys = try await prePersist()
        guard !keys.isEmpty else { return }
        try await update(keys)
    }
}

/// Offers to add the keys the identity lacks for contact requests on a network
/// that takes them only through a key exchange: one key is what others write
/// to, the other signs what the identity writes. Shown only once the wallet
/// said it lacks one
/// (`ManagedPlatformWallet.identityNeedsKeyExchangeKeys`): an identity created
/// at protocol version 16 has them.
struct KeyExchangeKeysCard: View {
    let identity: PersistentIdentity
    /// Called once the identity holds the keys.
    let onAdded: () -> Void

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext

    @State private var isAdding = false
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Label("Turn on contact requests", systemImage: "key.horizontal")
                .font(.subheadline)
                .fontWeight(.medium)
            Text(
                "This identity needs new keys to make contacts on this network. "
                    + "Adding them is paid from the identity's credits."
            )
            .font(.caption)
            .foregroundColor(.secondary)
            .fixedSize(horizontal: false, vertical: true)
            if let errorMessage {
                Text(errorMessage)
                    .font(.caption)
                    .foregroundColor(.red)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("dashpay.keyExchangeKeys.error")
            }
            if isAdding {
                ProgressView()
                    .accessibilityIdentifier("dashpay.keyExchangeKeys.busy")
            } else {
                Button("Add Keys", action: add)
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                    .accessibilityIdentifier("dashpay.keyExchangeKeys.add")
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(12)
        .background(Color.blue.opacity(0.06), in: RoundedRectangle(cornerRadius: 12))
        .padding(.horizontal)
        .padding(.vertical, 8)
    }

    private func add() {
        guard let walletId = identity.wallet?.walletId,
              let wallet = walletManager.wallet(for: walletId) else {
            errorMessage = "No wallet loaded for this identity."
            return
        }
        let identityId = identity.identityId
        let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
        isAdding = true
        errorMessage = nil
        Task { @MainActor in
            defer { isAdding = false }
            do {
                try await KeyExchangeKeysSetup.add(
                    prePersist: { try await wallet.prePersistKeyExchangeKeys(identityId: identityId) },
                    update: { keys in
                        try await wallet.updateIdentity(
                            identityId: identityId,
                            addPublicKeys: keys,
                            signer: signer
                        )
                    }
                )
                onAdded()
            } catch {
                // The private keys stay in the Keychain: the update may have
                // landed, and trying again derives the keys still missing.
                errorMessage = PlatformRefusalText.describe(error)
            }
        }
    }
}
