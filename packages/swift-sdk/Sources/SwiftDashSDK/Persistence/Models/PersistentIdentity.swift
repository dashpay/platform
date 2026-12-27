import Foundation
import SwiftData

/// SwiftData model for persisting Identity data
@Model
public final class PersistentIdentity {
    /// Index `networkRaw` so per-network scans (`#Predicate { $0.networkRaw == raw }`)
    /// don't degrade to a table scan. Every UI surface that lists
    /// identities filters by the active network.
    #Index<PersistentIdentity>([\.networkRaw])

    // MARK: - Core Properties
    @Attribute(.unique) public var identityId: Data
    public var balance: Int64
    public var revision: Int64
    /// `true` iff this identity is YOURS or deliberately tracked on
    /// this device, two ways in:
    /// - wallet-derived: identities of a wallet on this device are
    ///   ALWAYS local — the persister promotes the flag when it
    ///   attaches the `wallet` relationship, and the startup heal
    ///   repairs rows persisted before that rule existed;
    /// - manually added: the user loaded/watched the identity via a
    ///   UI flow (LoadIdentityView by id/name), which marks its own
    ///   row (the initializer default `true` matches — a directly
    ///   constructed row is a manual add).
    ///
    /// `false` only for incidental rows — observed foreign
    /// identities materialized by sync that nobody asked to track.
    /// The flag is PROMOTE-ONLY: no sync path ever writes `false`
    /// over a `true` (a manual mark must survive Platform data
    /// flowing over the row, and losing a wallet link doesn't
    /// un-track an identity).
    ///
    /// It makes no claim about signing capability — compute that
    /// live where needed; wallet-owned filtering has
    /// `walletOwnedIdentitiesPredicate`.
    public var isLocal: Bool
    public var alias: String?
    /// User's chosen primary display label (the one rendered on
    /// list rows and avatars). Populated only when the user selects a
    /// main name from `mainDpnsName` selection or as the fallback set
    /// during initial registration. The full label collection lives on
    /// the `dpnsNames` relationship below; this scalar is just the
    /// "show this one in the cell" hint.
    public var dpnsName: String?
    public var mainDpnsName: String?
    public var identityType: String

    // MARK: - Special Key Storage (stored in keychain)
    public var votingPrivateKeyIdentifier: String?
    public var ownerPrivateKeyIdentifier: String?
    public var payoutPrivateKeyIdentifier: String?

    // MARK: - Masternode voting key check
    /// What Platform proved, when last asked, about the voting key stored
    /// for this masternode or evonode identity
    /// (``SDK/checkMasternodeVotingKey(proTxHash:votingAddress:)``): `"valid"`,
    /// `"invalid"` or `"undetermined"`. `nil` when the key was never checked:
    /// the identity has no voting key, or it was stored before keys were
    /// checked. Read and write it through ``votingKeyCheck``.
    public var votingKeyCheckRaw: String? = nil
    /// The reason that came with an `"invalid"` or `"undetermined"` check,
    /// worded in Rust; `nil` otherwise.
    public var votingKeyCheckMessage: String? = nil
    /// The 20-byte voting address of the key the check was made of. The
    /// Keychain key and this row are written separately, so a check can
    /// outlive its key; the address ties it to the key it describes. `nil`
    /// for a check recorded without it, which the voting key rules read as
    /// nothing recorded. Written through ``recordedVotingKey``.
    public var votingKeyCheckAddress: Data? = nil

    // MARK: - Masternode pro_tx_hash
    /// The 32-byte pro_tx_hash of the masternode or evonode this row votes
    /// for, in the wire order the vote functions take, recorded when the row
    /// is loaded for voting (``SDK/loadMasternodeForVoting(proTxHash:votingAddress:)``).
    /// Kept apart from ``identityId``: a masternode without an owner identity
    /// (a shared masternode) is stored under its voter identity, whose id is
    /// not the pro_tx_hash. `nil` when no load recorded it: an identity that
    /// is not a masternode's, or a masternode row stored before it was
    /// recorded, which is not known to be the masternode's owner identity
    /// until Rust's rule says so again.
    public var masternodeProTxHash: Data? = nil
    /// Which of the masternode's identities this row is, as Rust returned it
    /// when the row was loaded for voting
    /// (``MasternodeVotingLoadedIdentity/Role``): `"owner"` or `"voter"`.
    /// `nil` when no load recorded it. Read it through ``masternodeRole``.
    public var masternodeRoleRaw: String? = nil

    // MARK: - Public Keys
    @Relationship(deleteRule: .cascade) public var publicKeys: [PersistentPublicKey]

    // MARK: - Timestamps
    public var createdAt: Date
    public var lastUpdated: Date
    public var lastSyncedAt: Date?

    // MARK: - Network
    /// Stored as the `Network.rawValue` `UInt32` so SwiftData
    /// `#Predicate` expressions can evaluate it directly. Foundation's
    /// predicate engine rejects captured non-primitive types — even
    /// Codable raw-value enums crash at evaluation with
    /// "Unsupported Predicate: Captured/constant values of type
    /// 'Network' are not supported". The `network` computed
    /// accessor below keeps the public API type-safe; only predicates
    /// that need to filter by network reach for `networkRaw`.
    public var networkRaw: UInt32

    /// Type-safe accessor over `networkRaw`. Reads fall back to
    /// `.testnet` if the stored raw value ever drifts out of the
    /// `Network` range (shouldn't happen — writers only go through
    /// this setter which uses `Network.rawValue`).
    public var network: Network {
        get { Network(rawValue: networkRaw) ?? .testnet }
        set { networkRaw = newValue.rawValue }
    }

    // MARK: - Wallet Association
    //
    // Cardinality: an identity belongs to 0 or 1 wallet. A wallet
    // holds N identities (see `PersistentWallet.identities`). When
    // the wallet is deleted, `wallet` nulls out (deleteRule:
    // `.nullify`) and the identity row survives orphaned.
    //
    // The `wallet` reference is the single source of truth — there
    // is no denormalized scalar `walletId`. Callers that want the
    // 32-byte wallet id read `identity.wallet?.walletId`;
    // predicates filter with `$0.wallet?.walletId == target`.
    // `@Relationship` is declared on the `PersistentWallet` side
    // (`identities`, with `inverse: \PersistentIdentity.wallet`),
    // so this is a plain stored property.
    public var wallet: PersistentWallet?
    /// DIP-9 identity index within the owning wallet. Mirrors the
    /// `identity_index` carried on `IdentityEntryFFI` from Rust.
    /// Only meaningful when `wallet != nil`; defaults to 0
    /// otherwise. Used to stable-sort identities within a wallet
    /// (e.g. when grouping public keys by identity).
    public var identityIndex: UInt32 = 0
    /// Whether Rust's snapshot of this identity carried an identity index, which with the
    /// wallet link is what makes it one of the user's own. `identityIndex` cannot say: it
    /// is `0` without one. `nil` when unrecorded, which the incoming credit reader counts as
    /// owned: a row no snapshot wrote, one stored before this was recorded, one only
    /// observed (snapshots without a wallet or an index), and one whose wallet link a
    /// snapshot removed. Rust sets the wallet and the index together, so `false` is only
    /// defensive. Deleting the wallet row removes the link and leaves the value, which
    /// nothing reads without a link.
    public var identityIndexPresent: Bool? = nil

    // MARK: - Relationships
    @Relationship(deleteRule: .cascade, inverse: \PersistentDocument.ownerIdentity) public var documents: [PersistentDocument]
    @Relationship(deleteRule: .nullify) public var tokenBalances: [PersistentTokenBalance]

    /// Confirmed DPNS labels observed for this identity. Cascade-deleted from
    /// the parent — losing the identity row drops the label cache and retained
    /// marketplace history too. A name that leaves this identity remains here
    /// for history with `PersistentDPNSName.isOwned == false`; an identity on
    /// this device that receives it has a row of its own. Owned-name surfaces use
    /// `PersistentDPNSName.predicate(identityId:network:)`.
    @Relationship(deleteRule: .cascade, inverse: \PersistentDPNSName.identity)
    public var dpnsNames: [PersistentDPNSName] = []

    /// DashPay profile cache for this identity — at most one row per
    /// (network, identity) per the contract's per-`ownerId`
    /// uniqueness on the `profile` document. Cascade-deleted from the
    /// parent. Optional because not every identity has published a
    /// profile (and the FFI changeset's `dashpay_profile: None`
    /// semantics mean "no update", not "delete" — the persister never
    /// nils this out from a flush). Inserted / refreshed by
    /// `PlatformWalletPersistenceHandler.upsertDashpayProfile(...)`.
    @Relationship(deleteRule: .cascade, inverse: \PersistentDashpayProfile.identity)
    public var dashpayProfile: PersistentDashpayProfile?

    /// DashPay contact-request rows owned by this identity (both
    /// outgoing and incoming). Cascade-deleted from the parent. Same
    /// query-by-denormalized-id pattern as `dpnsNames`: filters use
    /// `PersistentDashpayContactRequest.predicate(ownerIdentityId:)`
    /// rather than walking this collection from a SwiftUI view.
    /// Append / overwrite / delete on the write path: the persister
    /// callback applies upserts (per `(owner, contact, isOutgoing)`)
    /// and tombstones (`removed_sent` / `removed_incoming`) directly.
    @Relationship(deleteRule: .cascade, inverse: \PersistentDashpayContactRequest.owner)
    public var contactRequests: [PersistentDashpayContactRequest] = []

    /// DashPay payment-history rows owned by this identity.
    /// Cascade-deleted from the parent. Same
    /// query-by-denormalized-id pattern as `contactRequests`: filters
    /// use `PersistentDashpayPayment.predicate(ownerIdentityId:)`
    /// rather than walking this collection from a SwiftUI view.
    /// Populated by `PlatformWalletManager.refreshDashPayPayments`
    /// (FFI getter → upsert), not by the persister callback.
    @Relationship(deleteRule: .cascade, inverse: \PersistentDashpayPayment.owner)
    public var dashpayPayments: [PersistentDashpayPayment] = []

    /// DashPay ignored senders (per-sender mute, = block, reversible,
    /// local-only) owned by this identity. Cascade-deleted from the parent.
    /// Persisted from the `ignored` changeset array by `persistContacts`
    /// and read back at load to rebuild the Rust `ignored_senders` set —
    /// without them an ignored sender resurfaces on relaunch. Filters use
    /// `PersistentDashpayIgnoredSender.predicate(ownerIdentityId:)`.
    @Relationship(deleteRule: .cascade, inverse: \PersistentDashpayIgnoredSender.owner)
    public var dashpayIgnoredSenders: [PersistentDashpayIgnoredSender] = []

    /// Cached DashPay **contact** profiles owned by this identity (one
    /// per contact whose public profile has been fetched). Cascade-deleted
    /// from the parent. Same query-by-denormalized-id pattern as
    /// `contactRequests`: filters use
    /// `PersistentDashpayContactProfile.predicate(ownerIdentityId:)` rather
    /// than walking this collection from a SwiftUI view. Populated by the
    /// persister callback (`IdentityEntryFFI.contact_profiles` rows) and
    /// read back at load to rebuild the Rust `contact_profiles` map.
    /// Distinct from the owner's own `dashpayProfile`.
    @Relationship(deleteRule: .cascade, inverse: \PersistentDashpayContactProfile.owner)
    public var contactProfiles: [PersistentDashpayContactProfile] = []

    // Contracts in the local store that name this identity as their
    // owner. `.nullify` so deleting the identity leaves the contract
    // rows alive (with `ownerIdentity` nulled) — matches the user's
    // intent that contracts persist independently of whether the owner
    // identity happens to be loaded.
    // The `@Relationship` macro is declared on the contract side
    // (`PersistentDataContract.ownerIdentity`) so this is a plain
    // stored property — see `wallet` above for the same pattern.
    public var ownedDataContracts: [PersistentDataContract]

    // MARK: - Initialization
    public init(
        identityId: Data,
        balance: Int64 = 0,
        revision: Int64 = 0,
        isLocal: Bool = true,
        alias: String? = nil,
        dpnsName: String? = nil,
        mainDpnsName: String? = nil,
        identityType: IdentityType = .user,
        votingPrivateKeyIdentifier: String? = nil,
        ownerPrivateKeyIdentifier: String? = nil,
        payoutPrivateKeyIdentifier: String? = nil,
        network: Network,
        identityIndex: UInt32 = 0
    ) {
        self.identityId = identityId
        self.balance = balance
        self.revision = revision
        self.isLocal = isLocal
        self.alias = alias
        self.dpnsName = dpnsName
        self.mainDpnsName = mainDpnsName
        self.identityType = identityType.rawValue
        self.votingPrivateKeyIdentifier = votingPrivateKeyIdentifier
        self.ownerPrivateKeyIdentifier = ownerPrivateKeyIdentifier
        self.payoutPrivateKeyIdentifier = payoutPrivateKeyIdentifier
        self.networkRaw = network.rawValue
        self.identityIndex = identityIndex
        self.publicKeys = []
        self.documents = []
        self.tokenBalances = []
        self.dpnsNames = []
        self.dashpayProfile = nil
        self.contactRequests = []
        self.dashpayPayments = []
        self.dashpayIgnoredSenders = []
        self.contactProfiles = []
        self.ownedDataContracts = []
        self.createdAt = Date()
        self.lastUpdated = Date()
        self.lastSyncedAt = nil
    }

    // MARK: - Computed Properties
    public var identityIdString: String {
        identityId.toHexString()
    }

    public var identityIdBase58: String {
        identityId.toBase58String()
    }

    public var formattedBalance: String {
        let dashAmount = Double(balance) / 100_000_000_000
        return String(format: "%.8f DASH", dashAmount)
    }

    /// Projected DPP `IdentityPublicKey` view of `publicKeys`.
    /// Views that deal in DPP types (key signing, state
    /// transitions, crypto helpers) get their input here without
    /// having to thread `PersistentPublicKey` → DPP conversions
    /// themselves. Recomputed on each access — cheap.
    public var identityPublicKeys: [IdentityPublicKey] {
        publicKeys.compactMap { $0.toIdentityPublicKey() }
    }

    /// User-facing short name. Priority: `alias` → `ownedMainDpnsName`
    /// (the user's pick while it is still owned) → `dpnsName` → truncated
    /// hex id.
    public var displayName: String {
        if let alias = alias, !alias.isEmpty {
            return alias
        }
        if let mainDpnsName = ownedMainDpnsName {
            return mainDpnsName
        }
        if let dpnsName = dpnsName, !dpnsName.isEmpty {
            return dpnsName
        }
        return String(identityIdString.prefix(12)) + "..."
    }

    /// The user's `mainDpnsName` pick while the identity still owns it — the
    /// value every display surface should use. `mainDpnsName` itself is the
    /// stored selection, kept as written: a sold or transferred name stays
    /// there, and is skipped here once its label row is no longer owned (the
    /// persister keeps the picked name's row for exactly this check). With
    /// no label rows at all, the identity has not been hydrated yet and the
    /// pick is trusted, unless another identity on this device owns the
    /// name. A name another identity only sold or transferred away is no
    /// evidence against the pick. If that lookup fails, the pick is not
    /// shown.
    public var ownedMainDpnsName: String? {
        guard let mainDpnsName, !mainDpnsName.isEmpty else { return nil }
        let normalized = PersistentDPNSName.normalize(mainDpnsName)
        // The relationship also holds the names another network stored for a
        // shared identity.
        let names = dpnsNames.filter { $0.networkRaw == self.networkRaw }
        guard names.isEmpty else {
            return names.contains { $0.isOwned && $0.normalizedLabel == normalized } ? mainDpnsName : nil
        }
        guard let context = modelContext else { return mainDpnsName }
        let networkRaw = networkRaw
        let parent = PersistentDPNSName.normalize("dash")
        var descriptor = FetchDescriptor<PersistentDPNSName>(
            predicate: #Predicate {
                $0.networkRaw == networkRaw
                    && $0.normalizedParentDomainName == parent
                    && $0.normalizedLabel == normalized
                    && $0.isOwned == true
            }
        )
        descriptor.fetchLimit = 1
        // This identity has no rows, so a match is another identity's. A
        // failed lookup proves nothing about ownership, so it is not read as
        // "no other owner".
        guard let otherOwners = try? context.fetch(descriptor), otherOwners.isEmpty else {
            return nil
        }
        return mainDpnsName
    }

    public var identityTypeEnum: IdentityType {
        IdentityType(rawValue: identityType) ?? .user
    }

    /// The last check of the stored voting key, over ``votingKeyCheckRaw``
    /// and ``votingKeyCheckMessage``, for display; `nil` when it was never
    /// checked (or the stored value is not one this build knows). Setting it
    /// clears ``votingKeyCheckAddress``, so a check set without its key's
    /// address is read by the rules as nothing recorded; setting `nil` clears
    /// all three, for a voting key that was removed. Record a check with
    /// ``recordedVotingKey``.
    public var votingKeyCheck: MasternodeVotingKeyCheck? {
        get {
            switch votingKeyCheckRaw {
            case "valid":
                return .valid
            case "invalid":
                return .invalid(message: votingKeyCheckMessage ?? "")
            case "undetermined":
                return .undetermined(message: votingKeyCheckMessage ?? "")
            default:
                return nil
            }
        }
        set {
            switch newValue {
            case .valid:
                votingKeyCheckRaw = "valid"
                votingKeyCheckMessage = nil
            case .invalid(let message):
                votingKeyCheckRaw = "invalid"
                votingKeyCheckMessage = message
            case .undetermined(let message):
                votingKeyCheckRaw = "undetermined"
                votingKeyCheckMessage = message
            case nil:
                votingKeyCheckRaw = nil
                votingKeyCheckMessage = nil
            }
            votingKeyCheckAddress = nil
        }
    }

    /// Which of the masternode's identities this row is, as recorded when it
    /// was loaded for voting; `nil` when none was recorded (or the stored
    /// value is not one this build knows).
    public var masternodeRole: MasternodeVotingLoadedIdentity.Role? {
        get { masternodeRoleRaw.flatMap(MasternodeVotingLoadedIdentity.Role.init(rawValue:)) }
        set { masternodeRoleRaw = newValue?.rawValue }
    }

    /// Whether this row is a masternode's voter identity, which holds only a
    /// voting key: credits or tokens sent to it could not be spent, so it is
    /// never offered as a recipient.
    public var isVotingOnlyIdentity: Bool {
        masternodeRole == .voter
    }

    /// The recorded check with the address of the key it was made of, as the
    /// voting key rules take and return it; `nil` when nothing is recorded or
    /// the check was recorded without a whole address. Setting a record
    /// writes the check, its message and its address together; setting `nil`
    /// clears all three.
    public var recordedVotingKey: MasternodeRecordedVotingKey? {
        get {
            guard let check = votingKeyCheck,
                  let data = votingKeyCheckAddress,
                  let address = MasternodeVotingKeyAddress(data) else {
                return nil
            }
            return MasternodeRecordedVotingKey(check: check, votingAddress: address)
        }
        set {
            votingKeyCheck = newValue?.check
            votingKeyCheckAddress = newValue?.votingAddress.data
        }
    }

    // MARK: - Methods
    public func updateBalance(_ newBalance: Int64) {
        self.balance = newBalance
        self.lastUpdated = Date()
    }

    public func updateRevision(_ newRevision: Int64) {
        self.revision = newRevision
        self.lastUpdated = Date()
    }

    public func markAsSynced() {
        self.lastSyncedAt = Date()
    }

    public func updateDPNSName(_ name: String?) {
        self.dpnsName = name
        self.lastUpdated = Date()
    }

    public func addPublicKey(_ key: PersistentPublicKey) {
        publicKeys.append(key)
        lastUpdated = Date()
    }

    public func removePublicKey(withId keyId: Int32) {
        publicKeys.removeAll { $0.keyId == keyId }
        lastUpdated = Date()
    }
}


// MARK: - Queries

extension PersistentIdentity {
    public static func predicate(identityId: Data) -> Predicate<PersistentIdentity> {
        #Predicate<PersistentIdentity> { identity in
            identity.identityId == identityId
        }
    }

    /// Identities owned by *some* wallet on this device — i.e. ones
    /// the persister attached to a `PersistentWallet` via the
    /// `wallet` relationship. Use this for views that should only
    /// surface identities the user can act as / sign for.
    ///
    /// Distinct from the `isLocal` flag: wallet-owned identities are
    /// a subset of local ones (`wallet != nil` ⟹ `isLocal`, and
    /// manual adds are local without any wallet). Use this predicate
    /// when the operation needs the wallet itself (signing, DIP-9
    /// reload); use `isLocal` for "show as mine/tracked" UI.
    public static var walletOwnedIdentitiesPredicate: Predicate<PersistentIdentity> {
        #Predicate<PersistentIdentity> { identity in
            identity.wallet != nil
        }
    }

    public static func predicate(type: IdentityType) -> Predicate<PersistentIdentity> {
        let typeString = type.rawValue
        return #Predicate<PersistentIdentity> { identity in
            identity.identityType == typeString
        }
    }

    public static func needsSyncPredicate(olderThan date: Date) -> Predicate<PersistentIdentity> {
        #Predicate<PersistentIdentity> { identity in
            identity.lastSyncedAt == nil || identity.lastSyncedAt! < date
        }
    }

    public static func predicate(network: Network) -> Predicate<PersistentIdentity> {
        // Compare against the UInt32-backed `networkRaw` because Foundation's
        // predicate evaluator can't capture non-primitive types like
        // `Network` (the computed `network` accessor is invisible to
        // SwiftData — it can't see through `\.network.rawValue` either).
        let target = network.rawValue
        return #Predicate<PersistentIdentity> { identity in
            identity.networkRaw == target
        }
    }

    /// Network-scoped variant of [`walletOwnedIdentitiesPredicate`].
    /// Used by the recipient pickers, the "Acting as" picker, and any
    /// view that needs to restrict to identities the user controls on
    /// a specific network.
    public static func walletOwnedIdentitiesPredicate(network: Network) -> Predicate<PersistentIdentity> {
        let target = network.rawValue
        return #Predicate<PersistentIdentity> { identity in
            identity.wallet != nil && identity.networkRaw == target
        }
    }

    /// Fetch a single `PersistentIdentity` by its raw 32-byte id.
    /// Returns `nil` if the row doesn't exist or the fetch throws.
    public static func fetch(
        in context: ModelContext,
        identityId: Data
    ) -> PersistentIdentity? {
        try? fetchThrowing(in: context, identityId: identityId)
    }

    /// A failed read must stay distinct from a missing row when authorizing a vote.
    static func fetchThrowing(
        in context: ModelContext, identityId: Data, using fetcher: any ModelFetching = LiveModelFetcher()
    ) throws -> PersistentIdentity? {
        let target = identityId
        let descriptor = FetchDescriptor<PersistentIdentity>(
            predicate: #Predicate { $0.identityId == target }
        )
        return try fetcher.fetch(descriptor, in: context).first
    }
}

// MARK: - Mutation helpers
//
// Deliberately small surface: only the fields views actually
// mutate from inside SwiftUI. Every helper fetches by identityId,
// applies the change, bumps `lastUpdated`, and leaves `save()` to
// the caller (or to the atomic-round bracket on the persister
// handler). `@discardableResult` on all of them because most
// call sites don't care whether the row existed.

extension PersistentIdentity {
    @discardableResult
    public static func updateBalance(
        in context: ModelContext,
        identityId: Data,
        balance: UInt64
    ) -> Bool {
        guard let row = fetch(in: context, identityId: identityId) else { return false }
        row.balance = Int64(bitPattern: balance)
        row.lastUpdated = Date()
        return true
    }

    @discardableResult
    public static func updateDpnsName(
        in context: ModelContext,
        identityId: Data,
        dpnsName: String?
    ) -> Bool {
        guard let row = fetch(in: context, identityId: identityId) else { return false }
        row.dpnsName = dpnsName
        row.lastUpdated = Date()
        return true
    }

    @discardableResult
    public static func updateMainDpnsName(
        in context: ModelContext,
        identityId: Data,
        mainDpnsName: String?
    ) -> Bool {
        guard let row = fetch(in: context, identityId: identityId) else { return false }
        row.mainDpnsName = mainDpnsName
        row.lastUpdated = Date()
        return true
    }

    /// Marks the identity and the payment-address rows it owns for deletion.
    /// Does not save. Throws, deleting nothing, when the owner's
    /// payment-address rows cannot be read: they reference their owner by id
    /// only, so no relationship cascade reaches them, and deleting the
    /// identity without them would strand rows a later re-add of the same id
    /// could read back.
    @discardableResult
    public static func remove(
        in context: ModelContext,
        identityId: Data
    ) throws -> Bool {
        guard let row = fetch(in: context, identityId: identityId) else { return false }
        try PersistentDashpayPaymentAddresses.removeOwned(
            in: context, networkRaw: row.networkRaw, ownerIdentityId: identityId)
        context.delete(row)
        return true
    }
}

// `PersistentIdentity` used to round-trip through the legacy
// `IdentityModel` value-type via `from(_:network:)` /
// `toIdentityModel()`. Both sides of that bridge are gone now —
// views read and mutate `PersistentIdentity` rows directly, and the
// DPP projection for key crypto lives under `identityPublicKeys`
// above.

// MARK: - Deletion

extension PersistentIdentity {
    /// Marks for deletion every child row whose inverse to this identity is
    /// non-optional: DPNS names, the DashPay profile, DashPay contact
    /// profiles, contact requests, payments and ignored senders. Does not
    /// save.
    ///
    /// SwiftData fatals in `save()` when it has to null a non-optional
    /// inverse, and marking the children for delete in the same save as the
    /// identity does not avoid it. So these rows go in a save of their own
    /// before the identity is deleted. The other relationships (public keys,
    /// documents, token balances, owned contracts, the owning wallet) have
    /// optional inverses and need no pre-deletion.
    ///
    /// The identity's DashPay payment-address rows
    /// (`PersistentDashpayPaymentAddresses`) are not children: they are keyed
    /// by owner identity id, no cascade reaches them, and this method leaves
    /// them alone. A caller that deletes the identity removes them with
    /// `PersistentDashpayPaymentAddresses.removeOwned`, as
    /// `deleteChildrenFirst(_:in:)` and the persistence handler do.
    public func deleteChildrenWithRequiredInverse(in context: ModelContext) {
        for name in Array(dpnsNames) {
            context.delete(name)
        }
        if let profile = dashpayProfile {
            context.delete(profile)
        }
        for contactProfile in Array(contactProfiles) {
            context.delete(contactProfile)
        }
        for request in Array(contactRequests) {
            context.delete(request)
        }
        for payment in Array(dashpayPayments) {
            context.delete(payment)
        }
        for ignored in Array(dashpayIgnoredSenders) {
            context.delete(ignored)
        }
    }

    /// Deletes `identity` from `context` without hitting the SwiftData fatal
    /// described on `deleteChildrenWithRequiredInverse(in:)`: the children
    /// with a non-optional inverse, and the payment-address rows the identity
    /// owns (keyed by owner id, so no cascade reaches them), are deleted and
    /// saved first; then the identity, whose cascade takes its public keys
    /// and documents, is deleted and saved.
    ///
    /// On a failed read or save the context is rolled back, which drops every
    /// unsaved change in it, and the error is rethrown. A failure in the
    /// second save leaves the identity row but not the children and
    /// payment-address rows the first save already removed.
    public static func deleteChildrenFirst(
        _ identity: PersistentIdentity,
        in context: ModelContext
    ) throws {
        do {
            identity.deleteChildrenWithRequiredInverse(in: context)
            try PersistentDashpayPaymentAddresses.removeOwned(
                in: context, networkRaw: identity.networkRaw, ownerIdentityId: identity.identityId)
            try context.save()
            context.delete(identity)
            try context.save()
        } catch {
            context.rollback()
            throw error
        }
    }

    /// Deletes the identity `identityId` from `context`, children first as
    /// `deleteChildrenFirst(_:in:)` does, when the store has a row for it.
    /// Returns whether there was one.
    ///
    /// A failed read throws, so it is never taken as "no row": a caller that
    /// deletes the identity's Keychain items once its row is gone must not go
    /// on when the row could not be looked up.
    @discardableResult
    public static func deleteChildrenFirst(
        identityId: Data,
        in context: ModelContext
    ) throws -> Bool {
        let target = identityId
        let descriptor = FetchDescriptor<PersistentIdentity>(
            predicate: #Predicate { $0.identityId == target }
        )
        guard let row = try context.fetch(descriptor).first else { return false }
        try deleteChildrenFirst(row, in: context)
        return true
    }
}

// Kept out of the model's class body: the schema freezer reads only stored
// declarations there.
extension PersistentIdentity {
    /// Why a send to a known voting-only identity is refused.
    public static let votingOnlyRecipientMessage =
        "The recipient is a masternode's voter identity, which holds only a voting key, so credits or tokens sent to it could not be spent."

    /// Whether this device stores `identityId` on `network` as a masternode's
    /// voter identity (``isVotingOnlyIdentity``). An identity the device does
    /// not know is not one; a failed read throws, so it is never taken as
    /// "not known".
    public static func isKnownVotingOnlyIdentity(
        _ identityId: Data,
        on network: Network,
        in context: ModelContext
    ) throws -> Bool {
        let target = identityId
        return try context.fetch(
            FetchDescriptor<PersistentIdentity>(predicate: #Predicate { $0.identityId == target })
        ).contains { $0.network == network && $0.isVotingOnlyIdentity }
    }
}
