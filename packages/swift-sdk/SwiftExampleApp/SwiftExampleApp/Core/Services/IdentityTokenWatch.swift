import Foundation
import SwiftData
import SwiftDashSDK
import SwiftUI

/// Tells the wallet's token sync which token balances to follow.
///
/// Platform has no query for "every token an identity holds", so Rust reads
/// only the identities and tokens the app registered, and it forgets them when
/// the app ends. The app therefore registers every identity its wallets own
/// with every locally saved token of the active network: at launch and
/// after a manager change (`rebindWalletScopedServices`), and whenever either
/// set changes (`IdentityTokenWatchRefresh`).
///
/// Rust drops an identity from its registry when it is removed from this
/// device or its wallet is deleted. Both run on the main actor in one turn
/// with the row delete, as a refresh does with its fetch, so a refresh never
/// registers a removed identity again.
@MainActor
enum IdentityTokenWatch {
    /// The saved tokens of `network`. A token row has no network of its own;
    /// its contract does.
    nonisolated static func tokens(network: Network) -> Predicate<PersistentToken> {
        let target = network.rawValue
        return #Predicate<PersistentToken> { token in
            token.dataContract?.networkRaw == target
        }
    }

    /// The canonical Platform id of a saved token, whose `id` is only a local
    /// row key. `nil` for a malformed position or when Rust cannot compute it.
    static func canonicalTokenId(
        of token: PersistentToken,
        calculateTokenId: (_ contractIdBase58: String, _ position: UInt16) throws -> String
    ) -> String? {
        guard let position = UInt16(exactly: token.position) else { return nil }
        return try? calculateTokenId(token.contractId.toBase58String(), position)
    }

    /// Register the stored identities and tokens of `network`. An identity
    /// already watched with the same tokens is left alone: registering it
    /// again would reset what Rust holds for it. Returns whether anything was
    /// registered.
    ///
    /// - Parameters:
    ///   - identityId: also follow this stored identity. A screen passes the
    ///     one it shows, which no wallet here may own.
    ///   - watched: the tokens Rust watches now, per identity.
    static func refresh(
        in modelContext: ModelContext,
        network: Network,
        including identityId: Data? = nil,
        watched: [Identifier: Set<Identifier>],
        calculateTokenId: (_ contractIdBase58: String, _ position: UInt16) throws -> String,
        register: (_ identityId: Identifier, _ tokenIds: [Identifier]) throws -> Void
    ) throws -> Bool {
        let tokens = try modelContext.fetch(
            FetchDescriptor<PersistentToken>(predicate: Self.tokens(network: network)))
        let tokenIds = Set(
            tokens
                .compactMap { canonicalTokenId(of: $0, calculateTokenId: calculateTokenId) }
                .compactMap { Data.identifier(fromBase58: $0) })

        let identities = try modelContext.fetch(
            FetchDescriptor<PersistentIdentity>(
                predicate: PersistentIdentity.predicate(network: network)))
        var changed = false
        for identity in identities {
            let id = identity.identityId
            guard identity.wallet != nil || id == identityId || watched[id] != nil,
                  watched[id, default: []] != tokenIds
            else { continue }
            try register(id, Array(tokenIds))
            changed = true
        }
        return changed
    }

    /// `refresh` with the running wallet manager.
    @discardableResult
    static func refresh(
        _ walletManager: PlatformWalletManager,
        sdk: SDK,
        in modelContext: ModelContext,
        network: Network,
        including identityId: Data? = nil
    ) throws -> Bool {
        let watched = Dictionary(
            grouping: try walletManager.allIdentityTokenSyncRows(), by: \.identityId
        ).mapValues { Set($0.map(\.tokenId)) }
        return try refresh(
            in: modelContext,
            network: network,
            including: identityId,
            watched: watched,
            calculateTokenId: sdk.calculateTokenId(contractId:position:),
            register: {
                try walletManager.registerIdentityForTokenSync(identityId: $0, tokenIds: $1)
            }
        )
    }
}

extension IdentityTokenWatch {
    /// Follow `identityId` and run one pass now, for a screen that shows its
    /// stored balances.
    static func syncNow(
        _ walletManager: PlatformWalletManager,
        sdk: SDK,
        in modelContext: ModelContext,
        network: Network,
        identityId: Data
    ) async throws {
        // Already done for the identities the wallets own; a screen can also
        // show another one.
        try refresh(
            walletManager, sdk: sdk, in: modelContext, network: network, including: identityId)
        try await walletManager.syncIdentityTokensNow()
    }

    /// Read `identityId`'s balance of a previewed token once, into the store
    /// the token is in. The sync follows saved tokens only, and a balance it
    /// stored for an unsaved contract would never be read again.
    static func readBalance(of token: PersistentToken, identityId: Data, sdk: SDK) async throws {
        guard let context = token.modelContext,
              token.dataContract?.networkRaw == sdk.network.rawValue,
              let position = UInt16(exactly: token.position),
              let tokenId = canonicalTokenId(
                of: token, calculateTokenId: sdk.calculateTokenId(contractId:position:))
        else { return }
        let contractId = token.contractId
        let relationshipKey = token.id
        // A token the identity holds none of has no entry in the proved answer.
        let balance = try await sdk.getIdentityTokenBalances(
            identityId: identityId.toBase58String(), tokenIds: [tokenId])[tokenId] ?? 0
        try sdk.persistProvenTokenBalances(
            contractId: contractId,
            tokenPosition: position,
            tokenRelationshipKey: relationshipKey,
            balances: [identityId: balance],
            in: context
        )
    }
}

/// Leaf that refreshes the token watch when an identity or a saved token
/// appears on or disappears from `network`. As a leaf it is the only view that
/// re-renders for the rows it queries.
struct IdentityTokenWatchRefresh: View {
    let onChange: () -> Void

    @Query private var identities: [PersistentIdentity]
    @Query private var tokens: [PersistentToken]

    init(network: Network, onChange: @escaping () -> Void) {
        self.onChange = onChange
        _identities = Query(
            filter: PersistentIdentity.walletOwnedIdentitiesPredicate(network: network))
        _tokens = Query(filter: IdentityTokenWatch.tokens(network: network))
    }

    private var rows: [Set<Data>] {
        [Set(identities.map(\.identityId)), Set(tokens.map(\.id))]
    }

    var body: some View {
        Color.clear.onChange(of: rows) { _, _ in onChange() }
    }
}
