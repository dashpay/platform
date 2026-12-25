import SwiftUI
import SwiftData
import SwiftDashSDK

/// The keys for contact requests an identity can lack and add by one identity
/// update. The wallet decides which it lacks; this only names the two kinds and
/// words the card that offers them.
enum DashPayKeysKind: CaseIterable {
    /// The secp256k1 pair a `contactRequest` is encrypted with and to
    /// (`ManagedPlatformWallet.identityNeedsClassicalDashPayKeys`). An identity
    /// created at protocol version 16 has no room for it.
    case classical
    /// The key others write a key exchange to and the key that signs the ones
    /// the identity writes (`ManagedPlatformWallet.identityNeedsKeyExchangeKeys`).
    /// An identity created at protocol version 16 has them.
    case keyExchange

    var title: String {
        switch self {
        case .classical: return "Turn on contact requests"
        case .keyExchange: return "Get ready for private key exchanges"
        }
    }

    var message: String {
        switch self {
        case .classical:
            return "This identity needs two more keys to send and receive contact requests. "
                + "Adding them is paid from the identity's credits."
        case .keyExchange:
            return "This identity needs new keys to receive contact requests through a key exchange. "
                + "Adding them is paid from the identity's credits."
        }
    }

    /// The start of the card's accessibility identifiers.
    var identifierPrefix: String {
        switch self {
        case .classical: return "dashpay.classicalKeys"
        case .keyExchange: return "dashpay.keyExchangeKeys"
        }
    }
}

/// What the wallet last answered on the keys one identity lacks.
struct DashPayKeysAnswers: Equatable {
    private var missing: [DashPayKeysKind: Bool] = [:]

    /// Keeps the wallet's answer for `kind`. `nil` is a read that failed, which
    /// leaves the last answer.
    mutating func record(_ isMissing: Bool?, for kind: DashPayKeysKind) {
        guard let isMissing else { return }
        missing[kind] = isMissing
    }

    /// The one kind to offer now. The wallet gives an identity that lacks both
    /// kinds the same key ids for each until one update has landed, so only one
    /// is offered: the classical keys first, and the keys for key exchanges
    /// once the wallet said the classical ones are not missing.
    var offered: DashPayKeysKind? {
        guard let classicalMissing = missing[.classical] else { return nil }
        if classicalMissing { return .classical }
        return missing[.keyExchange] == true ? .keyExchange : nil
    }
}

/// Adds the keys of one kind an identity lacks. The wallet says which it lacks
/// and derives them; this only passes them from one call to the other.
enum DashPayKeysSetup {
    /// `prePersist` is `ManagedPlatformWallet.prePersistClassicalDashPayKeys` or
    /// `prePersistKeyExchangeKeys`, which stores the private keys and gives the
    /// public ones, and `update` the identity update that adds them. None given
    /// means none is needed, so nothing is updated.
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

/// Offers to add the keys of `kind` the identity lacks. Shown only once the
/// wallet said it lacks one (`DashPayKeysAnswers.offered`).
struct DashPayKeysCard: View {
    let kind: DashPayKeysKind
    let identity: PersistentIdentity
    /// Called once the identity holds the keys.
    let onAdded: () -> Void

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext

    @State private var isAdding = false
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Label(kind.title, systemImage: "key.horizontal")
                .font(.subheadline)
                .fontWeight(.medium)
            Text(kind.message)
                .font(.caption)
                .foregroundColor(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            if let errorMessage {
                Text(errorMessage)
                    .font(.caption)
                    .foregroundColor(.red)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("\(kind.identifierPrefix).error")
            }
            if isAdding {
                ProgressView()
                    .accessibilityIdentifier("\(kind.identifierPrefix).busy")
            } else {
                Button("Add Keys", action: add)
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                    .accessibilityIdentifier("\(kind.identifierPrefix).add")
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
                try await DashPayKeysSetup.add(
                    prePersist: {
                        switch kind {
                        case .classical:
                            return try await wallet.prePersistClassicalDashPayKeys(identityId: identityId)
                        case .keyExchange:
                            return try await wallet.prePersistKeyExchangeKeys(identityId: identityId)
                        }
                    },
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
