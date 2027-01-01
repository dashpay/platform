// IdentitiesContentView.swift
// SwiftExampleApp
//
// Identities-only tab content. Split off from the old combined
// Wallets+Identities screen so each concern gets its own root tab.

import SwiftUI
import SwiftDashSDK
import SwiftData

struct IdentitiesContentView: View {
    @EnvironmentObject var platformState: AppState
    @EnvironmentObject var platformBalanceSyncService: PlatformBalanceSyncService
    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    /// Active network the parent threads in. Scopes the identities
    /// query below so rows from another network don't leak into the
    /// list after a network switch — same pattern as
    /// `ContractsTabView`.
    private let network: Network
    @Query private var identities: [PersistentIdentity]
    /// All wallets, for the wallet's name on an unfinished asset lock's row
    /// and the masternodes' network. Cheap query — wallet rows are few and
    /// the matching is on the in-memory array.
    @Query private var allWallets: [PersistentWallet]
    @State private var showingLoadIdentity = false
    @State private var showingCreateIdentity = false
    @State private var showingSearchWallets = false
    @State private var showingTopUpAnyIdentity = false
    /// Identity targeted by a pending Remove swipe. Non-nil presents
    /// the confirmation dialog below. Stored as a reference rather than
    /// an id so the dialog can show the display name / truncated id
    /// without a second fetch.
    @State private var identityPendingRemoval: PersistentIdentity?
    /// A confirmed removal waits for a search for post-quantum addresses to
    /// stop, which can take a balance pass.
    @State private var isRemovingIdentity = false
    /// The interrupted registration the user tapped Resume on. Drives the
    /// `.sheet(item:)` presentation of a pre-configured
    /// `CreateIdentityView`. Cleared when the sheet dismisses (SwiftUI nils
    /// the binding for us).
    @State private var resumingRegistration: ResumedRegistration?
    /// The unfinished lock the user chose to resume in Create Identity, taken
    /// further once that sheet has closed: one sheet is shown at a time.
    @State private var resumeAfterCreateIdentity: UnfinishedAssetLocksModel.Row?
    /// The top-up lock that records no identity, which the user chooses.
    @State private var assigningTopUp: UnfinishedAssetLocksModel.Row?
    /// Identities vs. Masternodes segment. The segmented control is only
    /// shown when the active network has at least one aggregated
    /// masternode; otherwise the screen is unchanged (Identities only).
    @State private var identitiesSegment: IdentitiesSegment = .identities
    /// Whether Retired (not-in-DML) masternodes are shown. Default off —
    /// only Active / Inactive / Unknown appear until the user opts in.
    @State private var showRetired = false
    /// All persisted masternodes, filtered to the active network via
    /// `walletIdsOnNetwork` (masternodes carry no `networkRaw` column —
    /// the wallet-id pivot the platform-address / shielded views use).
    @Query private var allMasternodes: [PersistentMasternode]

    enum IdentitiesSegment: Hashable {
        case identities
        case masternodes
    }

    init(network: Network) {
        self.network = network
        _identities = Query(
            filter: PersistentIdentity.predicate(network: network),
            sort: \PersistentIdentity.identityIndex,
            order: .forward
        )
    }

    var body: some View {
        List {
            if showMasternodeSegments {
                Section {
                    Picker("View", selection: $identitiesSegment) {
                        Text("Identities").tag(IdentitiesSegment.identities)
                        Text("Masternodes").tag(IdentitiesSegment.masternodes)
                    }
                    .pickerStyle(.segmented)
                    .accessibilityIdentifier("identities.segment")
                }
            }

            if showMasternodeSegments, identitiesSegment == .masternodes {
                masternodesSection
            } else {
            pendingRegistrationsSection
            unfinishedAssetLocksSections
            if identities.isEmpty {
                Section {
                    VStack(spacing: 12) {
                        Image(systemName: "person.crop.circle.badge.plus")
                            .font(.system(size: 40))
                            .foregroundColor(.gray)

                        Text("No Identities")
                            .font(.headline)

                        Text("Load an identity to interact with Dash Platform")
                            .font(.caption)
                            .foregroundColor(.secondary)

                        HStack(spacing: 12) {
                            Button {
                                showingCreateIdentity = true
                            } label: {
                                Label("Create Identity", systemImage: "person.crop.circle.badge.plus")
                                    .padding(.horizontal, 16)
                                    .padding(.vertical, 8)
                            }
                            .buttonStyle(.borderedProminent)

                            Button {
                                showingLoadIdentity = true
                            } label: {
                                Label("Load Identity", systemImage: "square.and.arrow.down")
                                    .padding(.horizontal, 16)
                                    .padding(.vertical, 8)
                            }
                            .buttonStyle(.bordered)
                        }
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 20)
                }
            } else {
                Section("Identities") {
                    ForEach(identities) { identity in
                        IdentityRow(identity: identity)
                            .environmentObject(platformState)
                            // `allowsFullSwipe: false` so the user
                            // can't accidentally bypass the
                            // confirmation with a long swipe. We
                            // deliberately avoid `role: .destructive`
                            // on the swipe button: SwiftUI animates
                            // destructive swipe buttons as if the row
                            // is already gone the moment they're
                            // tapped, and when the confirmation
                            // dialog is dismissed the row "pops
                            // back" because the underlying @Query
                            // still yields it. Painting red via
                            // `.tint` keeps the look without that
                            // pre-commit animation.
                            .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                                Button {
                                    identityPendingRemoval = identity
                                } label: {
                                    Label("Remove", systemImage: "trash")
                                }
                                .tint(.red)
                                .disabled(isRemovingIdentity)
                            }
                    }
                    if isRemovingIdentity {
                        HStack(spacing: 8) {
                            ProgressView()
                            Text("Removing identity…")
                                .foregroundColor(.secondary)
                        }
                        .accessibilityIdentifier("identities.removing")
                    }
                }
            }
            }

            trackedMasternodesSection
        }
        .confirmationDialog(
            removalDialogTitle,
            isPresented: Binding(
                get: { identityPendingRemoval != nil },
                set: { newValue in
                    if !newValue { identityPendingRemoval = nil }
                }
            ),
            titleVisibility: .visible,
            presenting: identityPendingRemoval
        ) { identity in
            Button("Remove from Device", role: .destructive) {
                identityPendingRemoval = nil
                guard !isRemovingIdentity else { return }
                isRemovingIdentity = true
                // The manager refuses it while a search for post-quantum
                // addresses runs.
                Task {
                    defer { isRemovingIdentity = false }
                    await walletManager.p2pqkhDiscoveryCoordinator.withSearchesPaused {
                        removeIdentityLocally(identity)
                    }
                }
            }
            Button("Keep on Device", role: .cancel) {
                identityPendingRemoval = nil
            }
        } message: { _ in
            Text(
                "This only deletes the local copy. The identity remains on the Dash Platform network. You can reload it later if you still have the keys."
            )
        }
        .navigationTitle("Identities")
        .navigationDestination(for: PersistentMasternode.self) { masternode in
            MasternodeDetailView(masternode: masternode)
        }
        .navigationDestination(for: TrackedMasternodesRoute.self) { route in
            switch route {
            case .list:
                TrackedMasternodesView()
            case .detail(let proTxHash):
                TrackedMasternodeDetailView(proTxHash: proTxHash)
            }
        }
        .toolbar {
            ToolbarItem(placement: .navigationBarTrailing) {
                Menu {
                    Button {
                        showingCreateIdentity = true
                    } label: {
                        Label("Create Identity", systemImage: "person.crop.circle.badge.plus")
                    }

                    Button {
                        showingLoadIdentity = true
                    } label: {
                        Label("Load Identity", systemImage: "square.and.arrow.down")
                    }

                    Button {
                        showingSearchWallets = true
                    } label: {
                        Label("Re-scan for Identities", systemImage: "magnifyingglass")
                    }

                    Button {
                        showingTopUpAnyIdentity = true
                    } label: {
                        Label("Top Up Any Identity", systemImage: "arrow.up.circle")
                    }
                    .accessibilityIdentifier("identities.topUpAny")
                } label: {
                    Image(systemName: "plus")
                }
                .accessibilityIdentifier("identities.add")
            }
        }
        .sheet(isPresented: $showingLoadIdentity) {
            LoadIdentityView()
                .environmentObject(platformState)
        }
        .sheet(
            isPresented: $showingCreateIdentity,
            onDismiss: {
                guard let row = resumeAfterCreateIdentity else { return }
                resumeAfterCreateIdentity = nil
                continueUnfinished(row)
            }
        ) {
            CreateIdentityView(onResumeUnfinished: { resumeAfterCreateIdentity = $0 })
                .environmentObject(platformState)
        }
        .sheet(item: $resumingRegistration) { registration in
            // Same view, same code path as a new identity: the wallet, the
            // slot and the lock are fixed, and the user only has to tap
            // "Create Identity".
            CreateIdentityView(resuming: registration)
                .environmentObject(platformState)
        }
        .sheet(item: $assigningTopUp) { row in
            if let wallet = walletManager.wallet(for: row.walletId) {
                AssignTopUpRecipientView(
                    row: row,
                    wallet: wallet,
                    network: network,
                    topUps: walletManager.identityTopUpCoordinator,
                    onAssigned: {
                        resumeTopUp(row)
                        Task { await reloadUnfinishedAssetLocks() }
                    },
                    onFailed: { Task { await refreshUnfinishedAssetLocks() } }
                )
            }
        }
        .sheet(
            isPresented: $showingSearchWallets,
            // A top-up lock that waited for its identity may have it now.
            onDismiss: { Task { await reloadUnfinishedAssetLocks() } }
        ) {
            SearchWalletsForIdentitiesView()
                .environmentObject(platformState)
        }
        .sheet(isPresented: $showingTopUpAnyIdentity) {
            TopUpExternalIdentityView(network: network)
                .environmentObject(platformState)
        }
        .refreshable {
            async let locks: Void = refreshUnfinishedAssetLocks()
            await platformBalanceSyncService.performSync()
            await locks
        }
        .modifier(
            UnfinishedAssetLocksUpdates(
                registrations: walletManager.registrationCoordinator,
                topUps: walletManager.identityTopUpCoordinator,
                model: walletManager.unfinishedAssetLocks,
                wallets: walletManager.walletsInFixedOrder,
                identityIds: identities.map(\.identityId),
                identityLabel: identityLabel
            )
        )
        // Refresh the persisted masternode aggregation from Rust when the
        // tab appears. Pure persist step — Rust owns the aggregation
        // (`MasternodeSync.refresh`).
        .onAppear {
            MasternodeSync.refresh(
                walletManager: walletManager,
                walletIds: walletIdsOnNetwork,
                modelContext: modelContext
            )
        }
    }

    /// Wallet ids on the active network — the scoping pivot for
    /// `allMasternodes` (which has no `networkRaw` column of its own).
    private var walletIdsOnNetwork: Set<Data> {
        let raw = network.rawValue
        return Set(allWallets.lazy
            .filter { $0.networkRaw == raw }
            .map(\.walletId))
    }

    /// Active-network masternodes in stable registration order.
    private var masternodesOnNetwork: [PersistentMasternode] {
        let ids = walletIdsOnNetwork
        return allMasternodes
            .filter { ids.contains($0.walletId) }
            .sorted { $0.orderIndex < $1.orderIndex }
    }

    /// Show the Identities/Masternodes toggle only when this network has
    /// at least one masternode; otherwise the screen stays Identities-only.
    private var showMasternodeSegments: Bool {
        !masternodesOnNetwork.isEmpty
    }

    /// Active-network masternodes after the "Show retired" filter. Retired
    /// (status == .retired) rows are hidden unless `showRetired`; every
    /// other status — including Unknown — stays visible.
    private var visibleMasternodes: [PersistentMasternode] {
        masternodesOnNetwork.filter { showRetired || $0.status != .retired }
    }

    /// Count of retired masternodes currently hidden by the filter.
    private var hiddenRetiredCount: Int {
        showRetired ? 0 : masternodesOnNetwork.filter { $0.status == .retired }.count
    }

    /// One row per aggregated masternode, in registration order, with the
    /// "Show retired" toggle.
    @ViewBuilder
    private var masternodesSection: some View {
        Section("Masternodes") {
            Toggle("Show retired", isOn: $showRetired)
                .accessibilityIdentifier("masternodes.showRetiredToggle")

            ForEach(visibleMasternodes) { masternode in
                // Value-based navigation (destination hoisted onto the
                // List below) so a `@Query` re-render can't dismiss an
                // open detail page mid-scroll — see the nav-churn note.
                NavigationLink(value: masternode) {
                    MasternodeRow(masternode: masternode)
                }
            }

            // Guard against a blank-looking list when every masternode is
            // retired and the toggle is off.
            if visibleMasternodes.isEmpty && hiddenRetiredCount > 0 {
                Text("\(hiddenRetiredCount) retired hidden")
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
        }
    }

    /// Way in to the masternodes followed without owning them. Shown in both
    /// segments and without any wallet masternode, since tracking one needs
    /// no wallet.
    private var trackedMasternodesSection: some View {
        Section {
            NavigationLink(value: TrackedMasternodesRoute.list) {
                Label("Tracked Masternodes", systemImage: "eye")
            }
            .accessibilityIdentifier("identities.trackedMasternodes")
        }
    }

    /// "Pending registrations" row group. Surfaces every controller
    /// the `RegistrationCoordinator` is tracking — both in-flight
    /// flows (the user dismissed `CreateIdentityView` but the
    /// registration is still running) and terminal-but-undismissed
    /// flows (`.completed` rows linger ~30s, `.failed` rows linger
    /// indefinitely until the user manually dismisses). Empty when
    /// the coordinator's map is empty, in which case the section
    /// collapses to nothing so the rest of the screen isn't pushed
    /// down by an "empty" header.
    ///
    /// Observation: wrap the coordinator in a dedicated
    /// `PendingRegistrationsList` so its `@ObservedObject` reads
    /// the coordinator directly. Reading
    /// `walletManager.registrationCoordinator` inside this view's
    /// body would not subscribe — `walletManager` is the
    /// `EnvironmentObject` we observe, not the coordinator hung off
    /// it — so map mutations wouldn't trigger a redraw.
    @ViewBuilder
    private var pendingRegistrationsSection: some View {
        PendingRegistrationsList(
            coordinator: walletManager.registrationCoordinator
        )
    }

    /// The unfinished identity asset locks of the loaded wallets, which the
    /// in-memory coordinators above cannot know about after a restart. Rust
    /// says which locks these are and what takes each of them further.
    private var unfinishedAssetLocksSections: some View {
        UnfinishedAssetLocksList(
            model: walletManager.unfinishedAssetLocks,
            registrations: walletManager.registrationCoordinator,
            topUps: walletManager.identityTopUpCoordinator,
            walletLabel: walletLabel,
            identityLabel: identityLabel,
            onContinue: continueUnfinished,
            onGiveUp: { row in
                try await walletManager.unfinishedAssetLocks.giveUp(
                    row, from: walletManager.walletsInFixedOrder)
            }
        )
    }

    private func refreshUnfinishedAssetLocks() async {
        await walletManager.unfinishedAssetLocks.refresh(from: walletManager.walletsInFixedOrder)
    }

    private func reloadUnfinishedAssetLocks() async {
        await walletManager.unfinishedAssetLocks.reload(from: walletManager.walletsInFixedOrder)
    }

    /// Opens or starts what Rust says takes the row's lock further.
    private func continueUnfinished(_ row: UnfinishedAssetLocksModel.Row) {
        switch row.lock.action {
        case .registerIdentity:
            resumingRegistration = ResumedRegistration(row)
        case .topUpIdentity:
            resumeTopUp(row)
        case .loadIdentity:
            showingSearchWallets = true
        case .assignRecipient:
            assigningTopUp = row
        case .registrationSlotTaken:
            break
        }
    }

    /// Resumes the row's top-up to the identity its lock records. It runs in
    /// the coordinator, which shows its result when it ends.
    private func resumeTopUp(_ row: UnfinishedAssetLocksModel.Row) {
        if let refusal = AppState.fundingRefusal(isRebuildingSdk: platformState.isRebuildingSdk) {
            platformState.showError(message: refusal)
            return
        }
        guard let wallet = walletManager.wallet(for: row.walletId) else {
            platformState.showError(message: "The wallet of this asset lock is not loaded.")
            return
        }
        let outPoint = row.lock.outPoint
        walletManager.identityTopUpCoordinator.resume(row.id) {
            try await wallet.resumeTopUpToRecordedRecipient(
                outPointTxid: outPoint.txid,
                outPointVout: outPoint.vout
            )
        }
    }

    private func walletLabel(for walletId: Data) -> String {
        if let wallet = allWallets.first(where: { $0.walletId == walletId && $0.networkRaw == network.rawValue }) {
            return wallet.label
        }
        return "Wallet \(walletId.prefix(4).map { String(format: "%02x", $0) }.joined())…"
    }

    private func identityLabel(for identityId: Data) -> String {
        identities.first { $0.identityId == identityId }?.displayName ?? shortIdentityId(identityId)
    }

    /// Short title for the removal confirmation dialog. Uses
    /// `displayName` so the user sees the DPNS name / alias when
    /// available, and a truncated-hex id otherwise — matches the
    /// label shown in the row itself.
    private var removalDialogTitle: String {
        guard let identity = identityPendingRemoval else {
            return "Remove identity from this device?"
        }
        return "Remove \(identity.displayName) from this device?"
    }

    /// Delete a single identity from this device. This does **not** touch
    /// Dash Platform: the identity on chain is untouched and can be loaded
    /// again later with its keys. Runs
    /// `removeIdentityLocally(_:modelContext:removeFromLiveWallets:deleteSpecialKey:deleteKeyData:deleteAllForIdentity:)`
    /// with the running wallets and the shared Keychain, and reports what it
    /// could not do.
    private func removeIdentityLocally(_ identity: PersistentIdentity) {
        let keychain = KeychainManager.shared
        let keysLeft: [String]
        do {
            keysLeft = try Self.removeIdentityLocally(
                identity,
                modelContext: modelContext,
                removeFromLiveWallets: { try walletManager.removeIdentityFromLiveWallets(identityId: $0) },
                deleteSpecialKey: { keychain.deleteSpecialKey(identityId: $0, keyType: $1) },
                deleteKeyData: { keychain.deleteKeyData(identifier: $0) },
                deleteAllForIdentity: { identityId, publicKeys in
                    try keychain.deleteAllPrivateKeys(ofIdentityId: identityId, publicKeys: publicKeys)
                }
            )
        } catch let refusal as IdentityLiveWalletRemovalRefused {
            platformState.showError(
                message: "The identity was not removed from this device: \(refusal.reason.localizedDescription). Nothing was deleted."
            )
            return
        } catch {
            platformState.showError(
                message: "The identity was not removed from this device: \(error.localizedDescription). Its keys were not deleted. Its DPNS names and DashPay data on this device, including ignored senders, may already be deleted; remove it again to finish."
            )
            return
        }
        guard !keysLeft.isEmpty else { return }
        let names = ListFormatter.localizedString(byJoining: keysLeft)
        let (stays, them) = keysLeft.count == 1 ? ("It stays", "it") : ("They stay", "them")
        platformState.showError(
            message: "The identity was removed from this device, but the Keychain refused to delete its \(names). \(stays) in the Keychain. If you load this identity again, the app can find and use \(them); removing the identity again while the device is unlocked deletes \(them)."
        )
    }

    /// Remove `identity` from the running wallets, then delete its SwiftData
    /// rows, then its Keychain items. Returns the names of the Keychain items
    /// that could not be deleted (for example "voting key", "key 2"). Throws
    /// `IdentityLiveWalletRemovalRefused` when the wallets refused, in which
    /// case nothing was deleted, and the row delete's error when the rows
    /// could not be deleted, in which case the Keychain was not touched.
    ///
    /// Order, so a failure before the row is gone cannot leave a row whose
    /// keys are deleted, and a wallet that still syncs the identity cannot
    /// store its row again without its keys:
    ///  1. Snapshot the Keychain identifiers, since a deleted row can no
    ///     longer be read: each public key's `privateKeyKeychainIdentifier`
    ///     (both write formats, `privkey_<identityHex>_<keyIndex>` from
    ///     `storePrivateKey` and `identity_privkey.<walletId>.<path>` from
    ///     the wallet persister) and the voting / owner / payout identifiers
    ///     on the row.
    ///  2. `removeFromLiveWallets`
    ///     (`PlatformWalletManager.removeIdentityFromLiveWallets`): Rust
    ///     removes the identity from every wallet managing it, or refuses
    ///     while its DashPay contact request channel is held. Accepted, the
    ///     persistence handler deletes the rows on its own context, so the
    ///     `identity` object is not read again after this call.
    ///  3. Delete the rows still in the store (an identity no wallet
    ///     managed, or a row the handler left) with
    ///     `PersistentIdentity.deleteChildrenFirst`.
    ///     The cascade alone is not enough: DPNS names, the DashPay profile
    ///     and the other DashPay rows have a non-optional inverse to the
    ///     identity, and SwiftData fatals in `save()` when deleting the
    ///     identity has to null one, which no `catch` can catch. A failed
    ///     save rolls the context back and throws.
    ///  4. Clear the voting / owner / payout slots by identity id, so a key
    ///     stored without a row reference (a load whose save failed) goes
    ///     too and a later load can store the key again, then delete the
    ///     snapshotted identifiers.
    ///  5. Sweep the Keychain for this identity
    ///     (`deleteAllForIdentity`, `KeychainManager.deleteAllPrivateKeys(ofIdentityId:publicKeys:)`):
    ///     the `privkey_<identityHex>_*` and `specialkey_<identityHex>_*`
    ///     accounts, and the `identity_privkey.*` items whose metadata
    ///     names this identity, or is unattributed (owner `pending` or
    ///     empty, as registration and the DashPay key pair write it) with
    ///     one of its public keys; a key
    ///     tagged with another identity is kept. This also deletes keys
    ///     the row no longer references, for example a key left by an
    ///     earlier removal the Keychain refused, which a reload can find
    ///     but does not overwrite (a reload stores a `privkey_*` account,
    ///     not the old `identity_privkey.*` one). So removing the identity
    ///     again cleans up what an earlier removal left behind.
    ///
    /// A failed Keychain delete in steps 4 and 5 (for example while the
    /// device is locked) is returned rather than ignored. Deleting the
    /// Keychain items before the rows would instead turn a failed save into
    /// a row with no keys.
    static func removeIdentityLocally(
        _ identity: PersistentIdentity,
        modelContext: ModelContext,
        removeFromLiveWallets: (Data) throws -> Bool,
        deleteSpecialKey: (Data, SpecialKeyType) -> Bool,
        deleteKeyData: (String) -> Bool,
        deleteAllForIdentity: (Data, [Data]) throws -> Void
    ) throws -> [String] {
        let identityId = identity.identityId
        let publicKeys = identity.publicKeys.map(\.publicKeyData)
        var referenced: [(name: String, identifier: String)] = []
        for publicKey in identity.publicKeys.sorted(by: { $0.keyId < $1.keyId }) {
            if let identifier = publicKey.privateKeyKeychainIdentifier {
                referenced.append((name: "key \(publicKey.keyId)", identifier: identifier))
            }
        }
        let specialIdentifiers: [(SpecialKeyType, String?)] = [
            (.voting, identity.votingPrivateKeyIdentifier),
            (.owner, identity.ownerPrivateKeyIdentifier),
            (.payout, identity.payoutPrivateKeyIdentifier),
        ]
        for case let (keyType, identifier?) in specialIdentifiers {
            referenced.append((name: "\(keyType.rawValue) key", identifier: identifier))
        }

        do {
            _ = try removeFromLiveWallets(identityId)
        } catch {
            throw IdentityLiveWalletRemovalRefused(reason: error)
        }
        // A failed lookup throws: the Keychain is only touched once the row
        // is known to be gone.
        try PersistentIdentity.deleteChildrenFirst(identityId: identityId, in: modelContext)

        // `deleteSpecialKey` and `deleteKeyData` treat an absent item as
        // success, so `false` means the Keychain refused.
        var keysLeft: [String] = []
        for keyType in [SpecialKeyType.voting, .owner, .payout] {
            if !deleteSpecialKey(identityId, keyType) {
                keysLeft.append("\(keyType.rawValue) key")
            }
        }
        var attempted = Set<String>()
        for item in referenced where attempted.insert(item.identifier).inserted {
            if !deleteKeyData(item.identifier) && !keysLeft.contains(item.name) {
                keysLeft.append(item.name)
            }
        }
        do {
            try deleteAllForIdentity(identityId, publicKeys)
        } catch {
            keysLeft.append("other private keys")
        }
        return keysLeft
    }
}

/// The running wallets did not remove an identity, so nothing of it was
/// deleted from the device. `reason` is the error the removal call threw.
struct IdentityLiveWalletRemovalRefused: Error {
    let reason: Error
}

/// One masternode row: type badge (Evonode / Masternode), service IP,
/// short proTxHash, and Active / Revoked status. All fields come
/// pre-aggregated from Rust via `PersistentMasternode`.
private struct MasternodeRow: View {
    let masternode: PersistentMasternode

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text(masternode.displayTitle)
                    .font(.subheadline)
                    .fontWeight(.semibold)
                Spacer()
                Text(masternode.typeName)
                    .font(.caption2)
                    .fontWeight(.medium)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(
                        (masternode.isEvonode ? Color.purple : Color.blue).opacity(0.15)
                    )
                    .foregroundColor(masternode.isEvonode ? .purple : .blue)
                    .cornerRadius(4)
            }

            HStack(spacing: 6) {
                Image(systemName: "network")
                    .font(.caption)
                    .foregroundColor(.secondary)
                Text(masternode.serviceAddress ?? "—")
                    .font(.caption)
                    .foregroundColor(.secondary)
            }

            HStack(spacing: 6) {
                Text(masternode.proTxHashShort)
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundColor(.secondary)
                Spacer()
                Text(masternode.statusName)
                    .font(.caption2)
                    .fontWeight(.medium)
                    .foregroundColor(statusColor)
            }
        }
        .padding(.vertical, 2)
        .accessibilityIdentifier("masternodes.row.\(masternode.proTxHashShort)")
    }

    /// Active = green, Inactive (PoSe-banned) = orange, Retired = red,
    /// Unknown (DML not synced) = secondary.
    private var statusColor: Color {
        switch masternode.status {
        case .active: return .green
        case .inactive: return .orange
        case .retired: return .red
        case .unknown: return .secondary
        }
    }
}
