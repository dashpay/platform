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
    /// All tracked asset locks across wallets. Filtered into
    /// "resumable" rows by `crossWalletResumableLocks` — identity-
    /// funding types only (`fundingTypeRaw` in `0...2`), status in
    /// `1...3` (Broadcast through ChainLocked), and no
    /// `PersistentIdentity` / in-flight controller at the same
    /// `(walletId, identityIndex)` slot — so the orphan-lock-after-
    /// crash case surfaces as a tappable Resume row. Sorted newest-
    /// first by `updatedAt` so the most recent unfinished
    /// registration sits at the top of the section.
    @Query(sort: [SortDescriptor(\PersistentAssetLock.updatedAt, order: .reverse)])
    private var allAssetLocks: [PersistentAssetLock]
    /// All wallets, used purely for the "wallet name" lookup on the
    /// Resume row label. Cheap query — wallet rows are few and
    /// the matching is on the in-memory array.
    @Query private var allWallets: [PersistentWallet]
    @State private var showingLoadIdentity = false
    @State private var showingCreateIdentity = false
    @State private var showingSearchWallets = false
    /// Identity targeted by a pending Remove swipe. Non-nil presents
    /// the confirmation dialog below. Stored as a reference rather than
    /// an id so the dialog can show the display name / truncated id
    /// without a second fetch.
    @State private var identityPendingRemoval: PersistentIdentity?
    /// Asset lock the user tapped Resume on. Drives the `.sheet(item:)`
    /// presentation of a pre-configured `CreateIdentityView`. Cleared
    /// when the sheet dismisses (SwiftUI nils the binding for us).
    @State private var resumingAssetLock: PersistentAssetLock?
    /// The identity slot Rust gives each tracked lock, by
    /// `PersistentAssetLock.outPointHex`; read again when
    /// `offeredSlotsKey` changes.
    @State private var offeredSlots: [String: UInt32] = [:]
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
            resumableRegistrationsSection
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
                            }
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
                removeIdentityLocally(identity)
                identityPendingRemoval = nil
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
                } label: {
                    Image(systemName: "plus")
                }
            }
        }
        .sheet(isPresented: $showingLoadIdentity) {
            LoadIdentityView()
                .environmentObject(platformState)
        }
        .sheet(isPresented: $showingCreateIdentity) {
            CreateIdentityView()
                .environmentObject(platformState)
        }
        .sheet(item: $resumingAssetLock) { lock in
            // Pre-configured resume of an orphan asset lock. Same
            // view, same code path — the constructor seeds the
            // four selection `@State`s as initial values so the
            // form opens already on the "Fund from unused Asset
            // Lock" step with this specific lock highlighted, and
            // the user only has to tap "Create Identity".
            CreateIdentityView(preselectedAssetLock: lock)
                .environmentObject(platformState)
        }
        .sheet(isPresented: $showingSearchWallets) {
            SearchWalletsForIdentitiesView()
                .environmentObject(platformState)
        }
        .refreshable {
            await platformBalanceSyncService.performSync()
        }
        .task(id: offeredSlotsKey) { loadOfferedSlots() }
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

    /// What a change of the slots Rust gives comes with: a lock row was
    /// written, an identity was added or removed, a wallet was loaded, or the
    /// resume form opened or closed.
    private struct OfferedSlotsKey: Equatable {
        let lockUpdates: [Date]
        let identityIds: [Data]
        let loadedWalletIds: Set<Data>
        let isResuming: Bool
    }

    private var offeredSlotsKey: OfferedSlotsKey {
        OfferedSlotsKey(
            lockUpdates: allAssetLocks.map(\.updatedAt),
            identityIds: identities.map(\.identityId),
            loadedWalletIds: Set(walletManager.wallets.keys),
            isResuming: resumingAssetLock != nil
        )
    }

    /// A wallet whose read fails is left out, so its rows keep the slot they
    /// recorded; the resume form reads the slot again and reports a failure.
    private func loadOfferedSlots() {
        offeredSlots = walletManager.wallets.keys.reduce(into: [:]) { slots, walletId in
            guard let read = try? walletManager.assetLockIdentitySlots(for: walletId) else { return }
            slots.merge(read) { _, new in new }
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

    /// "Resumable Registrations" row group. Surfaces orphan
    /// `PersistentAssetLock` rows — those at status >= `Broadcast`
    /// (`statusRaw >= 1`) with no `PersistentIdentity` at the same
    /// `(walletId, identityIndex)` slot — that the in-memory
    /// `RegistrationCoordinator` can't know about because its map
    /// is wiped on app restart. Without this section, an app kill
    /// mid-registration leaves the user with no surface signal
    /// that there's an in-flight lock: the lock still lives in
    /// SwiftData, but the "Pending Registrations" section above
    /// only reflects the in-memory coordinator state.
    ///
    /// Every row now renders a Resume button (see PR #4010): tapping
    /// opens `CreateIdentityView` pre-configured for the
    /// `.unusedAssetLock` funding path with this lock pinned.
    /// - `1` Broadcast: no proof yet — `resume_asset_lock` re-broadcasts
    ///   the tx and re-enters the finality wait (indefinite ChainLock
    ///   wait). Without a Resume path a broadcast-but-interrupted lock
    ///   (app killed mid-wait, or an aged lock whose IS quorum has
    ///   rotated) would sit forever with no in-app recovery.
    /// - `2` / `3` InstantSendLocked / ChainLocked: the lock is
    ///   fund-ready; Resume submits IdentityCreate directly.
    ///
    /// Empty when there are no orphan locks; collapses to nothing
    /// in that case so the rest of the screen isn't pushed down by
    /// an empty header.
    /// Wraps the Resumable Registrations section in a dedicated view
    /// that observes `RegistrationCoordinator` directly. Necessary
    /// because the section's filter needs to consult **both** the
    /// SwiftData @Query results AND the coordinator's in-memory
    /// controller map: an in-flight registration owns its slot
    /// transiently between `asset-lock-broadcast` and `PersistentIdentity-
    /// written`, and during that window the orphan-lock anti-join
    /// alone would let the same slot surface as both "Pending" and
    /// "Resumable" → user could tap Resume and race a duplicate
    /// FFI against the original.
    @ViewBuilder
    private var resumableRegistrationsSection: some View {
        ResumableRegistrationsList(
            coordinator: walletManager.registrationCoordinator,
            network: network,
            allAssetLocks: allAssetLocks,
            allWallets: allWallets,
            allIdentities: identities,
            offeredSlots: offeredSlots,
            resumingAssetLock: $resumingAssetLock
        )
    }

    /// Pure anti-join across all wallets. A lock is *visible* on the
    /// Resumable Registrations surface iff
    /// - `fundingTypeRaw` is in `0...2` (generic identity-resume variants:
    ///   IdentityRegistration / IdentityTopUp / IdentityTopUpNotBound), AND
    /// - `statusRaw` is in `1...3` (Broadcast through ChainLocked), AND
    /// - its `(walletId, slot)` is not in `usedSlots`.
    ///
    /// `slot` is the identity slot a resume registers the lock at. The
    /// section passes the one Rust gives, which differs from the recorded
    /// one on a registration lock rebuilt from the chain; by default it is
    /// the recorded one.
    ///
    /// `usedSlots` is the **union** of two sources of slot
    /// occupancy (the caller assembles it):
    /// 1. Persisted `PersistentIdentity` rows — registrations that
    ///    have completed and written an identity to SwiftData.
    /// 2. In-memory `RegistrationCoordinator` controllers in
    ///    `.preparingKeys` or `.inFlight` — registrations whose
    ///    asset lock has been broadcast but whose identity row
    ///    hasn't landed yet. Including these prevents a transient
    ///    window where the same lock would surface here *and* in
    ///    the in-memory Pending Registrations list, letting the
    ///    user race a duplicate Resume tap against the original.
    ///
    /// The funding-type whitelist keeps every incompatible asset lock
    /// off this surface. IdentityInvitation (3) is a bearer voucher whose
    /// key is shared in the invitation link. Generic Resume must not
    /// consume it into an unrelated local identity and invalidate the
    /// invitee's claim; only the Invitations reclaim flow may authorize
    /// that consumption with `consumeInvitationVoucher: true`, and the
    /// Rust funding resolver enforces the same restriction.
    /// AssetLockAddressTopUp (4) and
    /// AssetLockShieldedAddressTopUp (5) target the platform-address and
    /// shielded-address flows and are tracked by their own surfaces.
    /// Explicitly whitelisting 0...2 also rejects negative and unknown
    /// future discriminators fail-closed.
    ///
    /// The status floor (`>= 1`, Broadcast) is intentionally low:
    /// a lock at Broadcast (1) is in mid-handoff — SPV will
    /// deliver the InstantSendLock shortly and the persister will
    /// flip it to (2). Hiding (1) entirely would create a UX
    /// asymmetry where the just-broadcast lock vanishes from the UI
    /// then reappears seconds later at (2). Since PR #4010 the
    /// trailing affordance is a Resume button for every row —
    /// tapping Broadcast re-enters the finality wait via
    /// `resume_asset_lock`.
    ///
    /// `statusRaw == 0` (Built but never broadcast) is filtered
    /// out: a tight crash window between TX build and broadcast
    /// with no useful UX action to take.
    ///
    /// `statusRaw == 4` (Consumed) is excluded — the terminal state
    /// set when a lock has already funded an identity. In the happy
    /// path the anti-join against `PersistentIdentity` would hide a
    /// Consumed lock anyway (every successful registration writes
    /// both rows at the same slot), but the local-only
    /// delete-identity action removes the identity row WITHOUT the
    /// asset-lock row, which frees the slot in the anti-join.
    /// Without excluding it, a Consumed lock would re-surface as a
    /// Resume row that can't advance — `resume_asset_lock` rejects
    /// Consumed entries with "already Consumed — nothing to resume".
    ///
    /// `statusRaw == 5` (RecoveredFromChain) IS admitted. It is not a
    /// state beyond Consumed despite the higher discriminant: it is
    /// what the restore scan / chainlock-promotion path writes for a
    /// lock with proven Core finality and unknown Platform-side
    /// consumption, and a user-driven Resume is precisely the surface
    /// allowed to try consuming one. Expressing the predicate as the
    /// contiguous range `1...3` hid every recovered lock, so an
    /// identity funded before a restore had no resume row at all.
    ///
    /// Generic over `AssetLockResumeRow` so the pure filter is
    /// unit-testable without a SwiftData container.
    nonisolated static func crossWalletResumableLocks<R: AssetLockResumeRow>(
        in locks: [R],
        usedSlots: Set<UsedSlot>,
        slot: (R) -> UInt32 = { UInt32(bitPattern: $0.identityIndexRaw) }
    ) -> [R] {
        locks.filter { lock in
            guard lock.fundingTypeRaw >= 0 && lock.fundingTypeRaw <= 2 else { return false }
            guard lock.isVisibleAsResumable else { return false }
            return !usedSlots.contains(
                UsedSlot(walletId: lock.walletId, slot: slot(lock))
            )
        }
    }

    /// Composite key for the per-`(walletId, identityIndex)`
    /// anti-join. Public visibility so unit tests in the same
    /// module can build the set directly.
    struct UsedSlot: Hashable {
        let walletId: Data
        let slot: UInt32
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

/// Section view backing the Identities tab's "Resumable Registrations"
/// surface. Observes `RegistrationCoordinator` (`@ObservedObject`) so
/// the in-memory controller map is part of the filter input, not just
/// the SwiftData-backed identity rows: a controller in `.preparingKeys`
/// or `.inFlight` owns its slot transiently before a `PersistentIdentity`
/// row exists for it, and during that window the orphan-lock anti-join
/// would otherwise surface the same slot as both "Pending" and
/// "Resumable" → a duplicate Resume tap could race a second FFI for
/// the same outpoint.
///
/// Phase-change reactivity within an existing controller is best-
/// effort. The coordinator's `@Published controllers` dict re-emits
/// on add/remove but not on phase transitions inside an existing
/// entry. The two transitions that need re-render are
/// `.inFlight → .completed` (handled — the persister writes a
/// `PersistentIdentity` row, the @Query re-fires) and
/// `.inFlight → .failed` (not handled directly; the row re-surfaces
/// once the user dismisses the failed Pending entry, which mutates
/// the dict). The latter delay is acceptable given the explicit
/// dismiss UX on `.failed` rows.
private struct ResumableRegistrationsList: View {
    @ObservedObject var coordinator: RegistrationCoordinator
    /// Active network. Scopes `allAssetLocks` to wallets on this
    /// network before the anti-join so locks from another network
    /// don't leak into the list after a network switch.
    let network: Network
    let allAssetLocks: [PersistentAssetLock]
    let allWallets: [PersistentWallet]
    let allIdentities: [PersistentIdentity]
    /// The identity slot Rust gives each tracked lock, by outpoint.
    let offeredSlots: [String: UInt32]
    @Binding var resumingAssetLock: PersistentAssetLock?

    var body: some View {
        let locks = resumableLocks
        if !locks.isEmpty {
            Section("Resumable Registrations (\(locks.count))") {
                ForEach(locks) { lock in
                    ResumableRegistrationRow(
                        lock: lock,
                        slot: slot(of: lock),
                        walletLabel: walletDisplayLabel(for: lock.walletId),
                        onResume: {
                            resumingAssetLock = lock
                        }
                    )
                }
            }
        }
    }

    /// Filter is `anti-join(identity-claimed slots ∪ in-flight slots)`
    /// over `crossWalletResumableLocks`. The union is the key
    /// fix: identity rows alone leave a window where the asset
    /// lock is already broadcast but the registration hasn't
    /// persisted an identity yet, and during that window the
    /// row would double-count in both Pending and Resumable.
    private var resumableLocks: [PersistentAssetLock] {
        let identitySlots: Set<IdentitiesContentView.UsedSlot> = Set(
            allIdentities.compactMap { identity in
                guard let walletId = identity.wallet?.walletId else {
                    return nil
                }
                return IdentitiesContentView.UsedSlot(
                    walletId: walletId,
                    slot: identity.identityIndex
                )
            }
        )
        let activeSlots: Set<IdentitiesContentView.UsedSlot> = Set(
            coordinator.controllers
                .filter { _, controller in controller.phase.isActive }
                .map { (key, _) in
                    IdentitiesContentView.UsedSlot(
                        walletId: key.walletId,
                        slot: key.identityIndex
                    )
                }
        )
        return IdentitiesContentView.crossWalletResumableLocks(
            in: networkScopedAssetLocks,
            usedSlots: identitySlots.union(activeSlots),
            slot: slot(of:)
        )
    }

    /// The slot Rust gives `lock`, or the recorded one while the wallet does
    /// not list the lock (not loaded, or the lock is newer than the read).
    private func slot(of lock: PersistentAssetLock) -> UInt32 {
        offeredSlots[lock.outPointHex] ?? UInt32(bitPattern: lock.identityIndexRaw)
    }

    /// `allAssetLocks` restricted to wallets on the active network.
    /// `PersistentAssetLock` carries no `networkRaw` column itself;
    /// the canonical join is through `walletId` to the parent
    /// `PersistentWallet.networkRaw` — same pivot `CoreContentView`
    /// uses. Without this, locks from another network would surface
    /// as resumable rows after a network switch.
    private var networkScopedAssetLocks: [PersistentAssetLock] {
        let raw = network.rawValue
        let walletIdsOnNetwork = Set(
            allWallets.lazy
                .filter { $0.networkRaw == raw }
                .map(\.walletId)
        )
        return allAssetLocks.filter { walletIdsOnNetwork.contains($0.walletId) }
    }

    private func walletDisplayLabel(for walletId: Data) -> String {
        if let wallet = allWallets.first(where: { $0.walletId == walletId }) {
            return wallet.label
        }
        let hex = walletId.prefix(4)
            .map { String(format: "%02x", $0) }
            .joined()
        return hex.isEmpty ? "Wallet" : "Wallet \(hex)…"
    }
}

/// Single row in the "Resumable Registrations" section. Renders the
/// lock summary (txid prefix, amount, status, owning wallet, slot)
/// plus a compact Resume button that fires the caller-supplied
/// `onResume` closure. Visually matches the row density of
/// `IdentityRow` and the storage-explorer's `AssetLockStorageListView`
/// row at `StorageModelListViews.swift:1636`.
private struct ResumableRegistrationRow: View {
    let lock: PersistentAssetLock
    /// The identity slot a resume registers at.
    let slot: UInt32
    let walletLabel: String
    let onResume: () -> Void

    var body: some View {
        HStack(alignment: .top) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Asset Lock \(lock.shortOutPointDisplay)")
                    .font(.body)
                    .lineLimit(1)
                HStack(spacing: 6) {
                    Text(formatDuffs(lock.amountDuffs))
                        .font(.caption)
                        .foregroundColor(.secondary)
                    Text("·")
                        .font(.caption)
                        .foregroundColor(.secondary)
                    Text(lock.statusLabel)
                        .font(.caption)
                        .foregroundColor(.secondary)
                    Text("·")
                        .font(.caption)
                        .foregroundColor(.secondary)
                    Text(PersistentAssetLock.identitySlotLabel(slot))
                        .font(.caption)
                        .foregroundColor(.secondary)
                        .monospacedDigit()
                }
                Text(walletLabel)
                    .font(.caption2)
                    .foregroundColor(.secondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 8)
            trailingAffordance
        }
        .padding(.vertical, 2)
    }

    /// Trailing Resume button. Every lock reaching this row is
    /// `statusRaw` 1...3 (per `crossWalletResumableLocks`) AND — by the
    /// list's `(walletId, identityIndex)` slot anti-join, which unions
    /// active-controller slots — is NOT owned by an in-flight
    /// registration. So every row is a genuinely-orphaned lock with no
    /// driver, and offering Resume is always safe:
    /// - InstantSendLocked / ChainLocked (`canFundIdentity`) submits the
    ///   IdentityCreate as soon as it's tapped.
    /// - Broadcast (statusRaw 1) has no proof yet; resuming re-enters the
    ///   finality wait via `resume_asset_lock` (which re-broadcasts the
    ///   tx, then waits for the ChainLock — guaranteed finality, however
    ///   long it takes). This previously rendered a permanent spinner,
    ///   stranding a broadcast-but-interrupted registration lock (app
    ///   killed mid-wait, or an aged lock whose IS quorum rotated) with
    ///   no in-app recovery path.
    ///
    /// Unlike the address-funding sibling, no `hasActiveFunding` gate is
    /// needed here: identity locks carry their `identityIndex`, so the
    /// anti-join excludes the in-flight lock precisely, where the
    /// address flow (whose lock doesn't know its recipient) cannot.
    ///
    /// SwiftData `@Query` re-renders this row as the persister advances
    /// the lock's status.
    private var trailingAffordance: some View {
        Button(action: onResume) {
            Label("Resume", systemImage: "arrow.clockwise")
                .labelStyle(.titleAndIcon)
                .font(.callout)
        }
        .buttonStyle(.borderedProminent)
        .controlSize(.small)
    }

    private func formatDuffs(_ amountDuffs: Int64) -> String {
        let dash = Double(amountDuffs) / 1e8
        return String(format: "%g DASH", dash)
    }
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
