import SwiftUI
import SwiftData
import SwiftDashSDK
import UIKit

/// A token's recorded events, one page at a time.
///
/// The Rust wallet decides which reads exist, their order (newest first) and
/// the protocol version they need; this screen picks one read, shows its
/// pages as received and shows a refusal word for word. A token that records
/// nothing reads as an empty page, so the empty state also shows the token's
/// stored history-keeping flag.
struct TokenHistoryView: View {
    let token: PersistentToken
    /// The identity the token was opened as, if any: its wallet reads, and
    /// its id seeds the "by identity" field.
    let identity: PersistentIdentity?

    @EnvironmentObject private var appState: AppState
    @EnvironmentObject private var walletManager: PlatformWalletManager

    @StateObject private var loader = ModerationPagedLoader<TokenHistoryEntry, Data>()
    @State private var support: TokenHistoryKindSupport?

    @State private var listing: TokenHistoryListing = .byDate
    @State private var kind: TokenHistoryKind = .mint
    @State private var role: TokenHistoryRole = .actor
    @State private var action: TokenHistoryEmergencyAction = .pause
    @State private var pageSize: UInt32 = TokenHistoryUI.defaultPageSize
    /// The text fields as typed, and as last submitted with Load: only the
    /// submitted text is read with, so typing does not query per character.
    @State private var identityText: String
    @State private var submittedIdentityText: String
    @State private var changeItemTypeText = ""
    @State private var submittedChangeItemTypeText = ""
    /// Counts Load taps, so that Load reads again even with unchanged inputs.
    @State private var submission = 0

    init(token: PersistentToken, identity: PersistentIdentity? = nil) {
        self.token = token
        self.identity = identity
        let seed = identity?.identityIdBase58 ?? ""
        self._identityText = State(initialValue: seed)
        self._submittedIdentityText = State(initialValue: seed)
    }

    // MARK: Derived

    private var offeredKinds: [TokenHistoryKind] {
        TokenHistoryUI.offeredKinds(listing: listing, role: role, support: support)
    }

    /// The picked kind while the listing offers it, otherwise the first one
    /// it does offer.
    private var shownKind: TokenHistoryKind {
        let offered = offeredKinds
        return offered.contains(kind) ? kind : (offered.first ?? kind)
    }

    private var draft: TokenHistoryDraft {
        TokenHistoryUI.draft(
            listing: listing,
            kind: shownKind,
            role: role,
            identityText: submittedIdentityText,
            action: action,
            changeItemTypeText: submittedChangeItemTypeText,
            limit: pageSize
        )
    }

    private struct LoadKey: Equatable {
        let draft: TokenHistoryDraft
        let sdkGeneration: Int
        let submission: Int
    }

    private var wallet: ManagedPlatformWallet? {
        if let walletId = identity?.wallet?.walletId, let wallet = walletManager.wallet(for: walletId) {
            return wallet
        }
        return walletManager.firstWallet
    }

    private var needsLoadButton: Bool {
        listing == .byIdentity || shownKind == .configUpdate
    }

    // MARK: Body

    var body: some View {
        List {
            querySection
            eventsSection
        }
        .navigationTitle("History")
        .navigationBarTitleDisplayMode(.inline)
        .task { support = TokenHistoryKindSupport.load() }
        .task(id: LoadKey(draft: draft, sdkGeneration: appState.sdkGeneration, submission: submission)) {
            await reload()
        }
        // Another control restarts the read, so the read uses the text shown.
        .onChange(of: pageSize) { submitTypedText() }
        .onChange(of: role) { submitTypedText() }
        .onChange(of: kind) { submitTypedText() }
        .refreshable { await reload() }
    }

    @ViewBuilder
    private var querySection: some View {
        Section {
            Picker("Listing", selection: $listing) {
                ForEach(TokenHistoryListing.allCases) { listing in
                    Text(listing.title).tag(listing)
                }
            }
            .pickerStyle(.segmented)
            .accessibilityIdentifier("tokenHistory.listing")

            if listing == .byIdentity {
                Picker("Role", selection: $role) {
                    ForEach(TokenHistoryRole.allCases, id: \.rawValue) { role in
                        Text(TokenHistoryUI.roleName(role)).tag(role)
                    }
                }
                .pickerStyle(.segmented)
                .accessibilityIdentifier("tokenHistory.role")
            }

            Picker("Kind", selection: Binding(get: { shownKind }, set: { kind = $0 })) {
                ForEach(offeredKinds, id: \.rawValue) { kind in
                    Text(TokenHistoryUI.kindName(kind))
                        .tag(kind)
                        .accessibilityIdentifier("tokenHistory.kind.\(kind.rawValue)")
                }
            }
            .accessibleFormPicker("tokenHistory.kind")

            if listing == .byIdentity {
                identityInput
            } else if shownKind == .emergencyAction {
                Picker("Action", selection: $action) {
                    ForEach(TokenHistoryEmergencyAction.allCases, id: \.rawValue) { action in
                        Text(TokenHistoryUI.actionName(action)).tag(action)
                    }
                }
                .pickerStyle(.segmented)
                .accessibilityIdentifier("tokenHistory.emergencyAction")
            } else if shownKind == .configUpdate {
                TextField("Change item type (number)", text: $changeItemTypeText)
                    .keyboardType(.numberPad)
                    .accessibilityIdentifier("tokenHistory.changeItemType")
            }

            if needsLoadButton {
                Button("Load") { submit() }
                    .accessibilityIdentifier("tokenHistory.load")
            }

            Picker("Page size", selection: $pageSize) {
                ForEach(TokenHistoryUI.pageSizes, id: \.self) { size in
                    Text("\(size)").tag(size)
                }
            }
            .pickerStyle(.segmented)
            .accessibilityIdentifier("tokenHistory.pageSize")
        } header: {
            Text("Query")
        } footer: {
            Text("One kind of event per read, newest first, as the wallet returns them. "
                + "Page size is the number of events asked for per page.")
        }
    }

    @ViewBuilder
    private var identityInput: some View {
        TextField("Identity ID (base58)", text: $identityText)
            .font(.system(.caption, design: .monospaced))
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .onSubmit { submit() }
            .accessibilityIdentifier("tokenHistory.identityId")
        HStack {
            Button("Paste") {
                if let text = UIPasteboard.general.string {
                    identityText = text.trimmingCharacters(in: .whitespacesAndNewlines)
                }
            }
            .buttonStyle(.borderless)
            .accessibilityIdentifier("tokenHistory.identityId.paste")
            Spacer()
            TokenHistoryLocalIdentitiesMenu(
                network: token.dataContract.flatMap { Network(rawValue: $0.networkRaw) }
            ) { identityId in
                identityText = identityId
                submit()
            }
        }
        .font(.caption)
    }

    @ViewBuilder
    private var eventsSection: some View {
        Section("Events") {
            if case .needsInput(let text) = draft {
                ModerationMessageRow(kind: .empty, text: text, identifier: "tokenHistory.needsInput")
            } else {
                ForEach(loader.items, id: \.documentId) { entry in
                    TokenHistoryRow(entry: entry, decimals: token.decimals)
                }
                if loader.isLoading, loader.items.isEmpty {
                    ModerationMessageRow(
                        kind: .loading,
                        text: "Loading history…",
                        identifier: "tokenHistory.loading"
                    )
                }
                if let message = loader.errorMessage {
                    ModerationMessageRow(kind: .error, text: message, identifier: "tokenHistory.error")
                    Button("Try Again") { retry() }
                        .accessibilityIdentifier("tokenHistory.retry")
                }
                if loader.loadedOnce, !loader.isLoading, loader.errorMessage == nil, loader.items.isEmpty {
                    ModerationMessageRow(
                        kind: .empty,
                        text: TokenHistoryUI.emptyText(shownKind),
                        identifier: "tokenHistory.empty"
                    )
                    if let notKept = TokenHistoryUI.notKeptText(shownKind, token: token) {
                        ModerationMessageRow(
                            kind: .empty,
                            text: notKept,
                            identifier: "tokenHistory.notKept"
                        )
                    }
                }
                if loader.nextCursor != nil, !loader.items.isEmpty, loader.errorMessage == nil {
                    Button {
                        Task { await loader.loadMore() }
                    } label: {
                        HStack {
                            if loader.isLoading { ProgressView().controlSize(.small) }
                            Text("Load More")
                        }
                        .frame(maxWidth: .infinity)
                    }
                    .disabled(loader.isLoading)
                    .accessibilityIdentifier("tokenHistory.loadMore")
                }
            }
        }
    }

    // MARK: Actions

    private func submit() {
        submitTypedText()
        submission += 1
    }

    private func submitTypedText() {
        submittedIdentityText = identityText
        submittedChangeItemTypeText = changeItemTypeText
    }

    /// After a failed first page, read it again; after a failed later page,
    /// ask for that page again and keep the rows shown.
    private func retry() {
        Task {
            if loader.items.isEmpty {
                await reload()
            } else {
                await loader.loadMore()
            }
        }
    }

    private func reload() async {
        guard case .ready(let request) = draft else {
            loader.clear()
            return
        }
        guard let wallet else {
            loader.fail("No wallet is loaded. Create or import a wallet to read token history.")
            return
        }
        guard let sdk = appState.sdk else {
            loader.fail("Not connected to a network.")
            return
        }
        if let contract = token.dataContract, contract.network != sdk.network {
            loader.fail("The network changed. This token is on \(contract.network.displayName).")
            return
        }
        // `PersistentToken.id` is a SwiftData key, not the token id; the SDK
        // computes the token id from the contract id and the position.
        let tokenId: Data
        do {
            guard let position = UInt16(exactly: token.position) else {
                loader.fail("Token position \(token.position) is out of range.")
                return
            }
            let text = try sdk.calculateTokenId(
                contractId: token.contractId.toBase58String(),
                position: position
            )
            guard let bytes = Data.identifier(fromBase58: text) else {
                loader.fail("The SDK returned a token ID that is not base58 text: \(text)")
                return
            }
            tokenId = bytes
        } catch {
            loader.fail(error.localizedDescription)
            return
        }
        let generation = appState.sdkGeneration
        await loader.reload(
            { cursor in
                let page = try await Self.fetch(request, tokenId: tokenId, wallet: wallet, startAfter: cursor)
                return TokenHistoryUI.loaderPage(page)
            },
            connectionIsCurrent: { [appState] in
                appState.sdk != nil && appState.sdkGeneration == generation
            }
        )
    }

    /// The one wallet call `request` names.
    private static func fetch(
        _ request: TokenHistoryRequest,
        tokenId: Data,
        wallet: ManagedPlatformWallet,
        startAfter: Data?
    ) async throws -> TokenHistoryPage {
        switch request.query {
        case .byDate(let kind):
            return try await wallet.tokenHistory(
                tokenId: tokenId, kind: kind, startAfter: startAfter, limit: request.limit
            )
        case .byIdentity(let kind, let role, let identityId):
            return try await wallet.tokenHistory(
                tokenId: tokenId, kind: kind, role: role, identityId: identityId,
                startAfter: startAfter, limit: request.limit
            )
        case .emergencyAction(let action):
            return try await wallet.tokenEmergencyActionHistory(
                tokenId: tokenId, action: action, startAfter: startAfter, limit: request.limit
            )
        case .configUpdate(let changeItemType):
            return try await wallet.tokenConfigUpdateHistory(
                tokenId: tokenId, changeItemType: changeItemType,
                startAfter: startAfter, limit: request.limit
            )
        }
    }
}

/// The wallet-owned identities on the token's network, as a menu that hands
/// the picked one's id back.
///
/// The query lives here and not on `TokenHistoryView`: a `Query` built in an
/// initialiser never compares equal to the previous one, and a pushed screen
/// whose value differs on every evaluation of the screen below it makes the
/// navigation stack re-evaluate both without end.
private struct TokenHistoryLocalIdentitiesMenu: View {
    let onPick: (String) -> Void
    @Query private var localIdentities: [PersistentIdentity]

    init(network: Network?, onPick: @escaping (String) -> Void) {
        self.onPick = onPick
        // Same SDK-side predicate `TokenActionPermissionsView` uses; a
        // hand-rolled `#Predicate` over `networkRaw` crashes SwiftData.
        if let network {
            self._localIdentities = Query(
                filter: PersistentIdentity.walletOwnedIdentitiesPredicate(network: network),
                sort: [SortDescriptor(\.identityIndex), SortDescriptor(\.alias)]
            )
        } else {
            self._localIdentities = Query(
                filter: PersistentIdentity.walletOwnedIdentitiesPredicate,
                sort: [SortDescriptor(\.identityIndex), SortDescriptor(\.alias)]
            )
        }
    }

    var body: some View {
        if !localIdentities.isEmpty {
            Menu("Local identities") {
                ForEach(localIdentities, id: \.identityId) { local in
                    Button(local.displayName) { onPick(local.identityIdBase58) }
                }
            }
            .accessibilityIdentifier("tokenHistory.identityId.local")
        }
    }
}
