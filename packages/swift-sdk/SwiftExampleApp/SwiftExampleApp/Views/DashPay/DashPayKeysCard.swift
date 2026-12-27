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
        case .classical: return "Add contact request keys"
        case .keyExchange: return "Get ready for private key exchanges"
        }
    }

    /// What the keys are for. `sendsThroughKeyExchange` is the wallet's answer
    /// that the identity already sends contact requests without the classical
    /// pair: then the pair adds the older requests, not requests as such.
    func message(sendsThroughKeyExchange: Bool) -> String {
        switch self {
        case .classical where sendsThroughKeyExchange:
            // Three lines: the tab's header has no room for more
            return "Private contact requests already work. These keys add the older kind, which contacts "
                + "need to pay you on the Core chain today. Paid from the identity's credits."
        case .classical:
            return "This identity lacks keys it needs to send and receive contact requests. "
                + "Adding them is paid from the identity's credits."
        case .keyExchange:
            return "This identity needs new keys to receive contact requests through a key exchange. "
                + "Adding them is paid from the identity's credits."
        }
    }

    /// What a screen shows where a contact request waits for these keys: it
    /// names the card that adds them. Says nothing about whether anything was
    /// sent.
    var addFirstMessage: String {
        "This identity needs new keys for this contact request. Add them with "
            + "\"\(title)\" on the DashPay tab, then try again."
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
    private var answers: [DashPayKeysKind: Bool] = [:]

    /// Whether the identity's requests go through a key exchange now, by
    /// Rust's route for it with no contact named. That it needs no key exchange
    /// keys does not say so: a network without key exchanges needs none.
    private(set) var sendsThroughKeyExchange = false

    /// Keeps the wallet's route. `nil` is a read that failed, which leaves the
    /// last answer.
    mutating func record(route: ContactRequestRoute?) {
        guard let route else { return }
        sendsThroughKeyExchange = route == .keyExchange
    }

    /// Keeps the wallet's answer for `kind`. `nil` is a read that failed, which
    /// leaves the last answer.
    mutating func record(_ isMissing: Bool?, for kind: DashPayKeysKind) {
        guard let isMissing else { return }
        answers[kind] = isMissing
    }

    /// The kinds the wallet said the identity lacks, each offered on its own
    /// card: neither needs the other.
    var missing: [DashPayKeysKind] {
        DashPayKeysKind.allCases.filter { answers[$0] == true }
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
/// wallet said it lacks one (`DashPayKeysAnswers.missing`).
struct DashPayKeysCard: View {
    let kind: DashPayKeysKind
    /// `DashPayKeysAnswers.sendsThroughKeyExchange`
    let sendsThroughKeyExchange: Bool
    let identity: PersistentIdentity
    /// The kind being added to the identity now, on this card or another. One
    /// update runs at a time: the wallet picks both kinds' key ids after the
    /// identity's highest, so two at once would take the same ones.
    @Binding var adding: DashPayKeysKind?
    /// Whether another card shows too: two cards leave out their texts, to
    /// stay in view together (`DashPayKeysCardsArea`).
    let isCompact: Bool
    /// Called once the identity holds the keys.
    let onAdded: () -> Void

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext

    @State private var errorMessage: String?

    var body: some View {
        DashPayKeysCardContent(
            kind: kind,
            sendsThroughKeyExchange: sendsThroughKeyExchange,
            isCompact: isCompact,
            isAdding: adding == kind,
            canAdd: adding == nil,
            errorMessage: errorMessage,
            onAdd: add
        )
    }

    private func add() {
        guard adding == nil else { return }
        guard let walletId = identity.wallet?.walletId,
              let wallet = walletManager.wallet(for: walletId) else {
            errorMessage = "No wallet loaded for this identity."
            return
        }
        let identityId = identity.identityId
        let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
        adding = kind
        errorMessage = nil
        Task { @MainActor in
            defer { adding = nil }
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

/// What a `DashPayKeysCard` shows.
struct DashPayKeysCardContent: View {
    let kind: DashPayKeysKind
    let sendsThroughKeyExchange: Bool
    let isCompact: Bool
    let isAdding: Bool
    let canAdd: Bool
    let errorMessage: String?
    let onAdd: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if isCompact {
                HStack(spacing: 8) {
                    title
                    Spacer(minLength: 0)
                    addButton
                }
            } else {
                title
                caption(kind.message(sendsThroughKeyExchange: sendsThroughKeyExchange))
            }
            if let errorMessage {
                Text(errorMessage)
                    .font(.caption)
                    .foregroundColor(.red)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("\(kind.identifierPrefix).error")
            }
            if !isCompact {
                addButton
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(isCompact ? 8 : 12)
        .background(Color.blue.opacity(0.06), in: RoundedRectangle(cornerRadius: 12))
        .padding(.horizontal)
        .padding(.vertical, isCompact ? 3 : 8)
    }

    @ViewBuilder
    private var title: some View {
        if isCompact {
            VStack(alignment: .leading, spacing: 2) {
                titleLabel
                caption("Paid from the identity's credits.")
            }
        } else {
            titleLabel
        }
    }

    private var titleLabel: some View {
        Label(kind.title, systemImage: "key.horizontal")
            .font(.subheadline)
            .fontWeight(.medium)
    }

    private func caption(_ text: String) -> some View {
        Text(text)
            .font(.caption)
            .foregroundColor(.secondary)
            .fixedSize(horizontal: false, vertical: true)
    }

    @ViewBuilder
    private var addButton: some View {
        if isAdding {
            ProgressView()
                .accessibilityIdentifier("\(kind.identifierPrefix).busy")
        } else {
            Button("Add Keys", action: onAdd)
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
                .disabled(!canAdd)
                .accessibilityIdentifier("\(kind.identifierPrefix).add")
        }
    }
}

/// Holds the cards in the tab's header, which does not scroll: they take their
/// own height up to `maxHeight`, about that of one card, and scroll inside it
/// beyond that, so that no text size pushes the contacts and requests away.
struct DashPayKeysCardsArea<Cards: View>: View {
    static var maxHeight: CGFloat { 180 }

    @ViewBuilder let cards: Cards

    var body: some View {
        HeightLimit(maxHeight: Self.maxHeight) {
            ScrollView {
                VStack(spacing: 0) { cards }
            }
            .scrollBounceBehavior(.basedOnSize)
        }
    }
}

/// Gives its one child the height it asks for, `maxHeight` at most.
/// `frame(maxHeight:)` would give a scroll view all of it.
private struct HeightLimit: Layout {
    let maxHeight: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let child = subviews.first else { return .zero }
        let ideal = child.sizeThatFits(ProposedViewSize(width: proposal.width, height: nil))
        return CGSize(width: proposal.width ?? ideal.width, height: min(ideal.height, maxHeight))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews.first?.place(at: bounds.origin, proposal: ProposedViewSize(bounds.size))
    }
}
